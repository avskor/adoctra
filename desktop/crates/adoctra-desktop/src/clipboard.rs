//! Clipboard images are read and encoded off the UI thread. Only write a file
//! after the workspace has checked that the original edit is still applicable.
use crate::{
    App, Message,
    document::{Input, Resource},
    i18n::tr,
};
use iced::Task;
use std::{
    io::{self, Write},
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Debug)]
pub struct Paste {
    revision: u64,
    selection: Range<usize>,
    document: Option<PathBuf>,
    png: Result<Vec<u8>, String>,
}

fn encode(image: arboard::ImageData<'_>) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, image.width as u32, image.height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&image.bytes)?;
    writer.finish()?;
    Ok(bytes)
}

fn clipboard_png(empty: &str) -> Result<Vec<u8>, String> {
    arboard::Clipboard::new()
        .and_then(|mut c| c.get_image())
        .map_err(|e| match e {
            arboard::Error::ContentNotAvailable => empty.to_owned(),
            _ => e.to_string(),
        })
        .and_then(|image| encode(image).map_err(|e| e.to_string()))
}

// Never let a document attribute redirect an automatic write outside its
// directory. For external folders the user picks a destination explicitly.
fn local_directory(document: &Path, dir: &str) -> io::Result<Option<PathBuf>> {
    let Some(parent) = document.parent() else {
        return Ok(None);
    };
    let folder = Path::new(if dir.is_empty() { "images" } else { dir });
    if folder
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Ok(None);
    }
    let mut current = std::path::absolute(parent)?;
    for part in folder.components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(name) => current.push(name),
            _ => return Ok(None),
        }
        match std::fs::create_dir(&current) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !current.symlink_metadata()?.is_dir() {
                    return Ok(None);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(Some(current))
}

fn save_png(document: Option<&Path>, dir: &str, bytes: &[u8]) -> io::Result<Option<PathBuf>> {
    let folder = document
        .map(|doc| local_directory(doc, dir))
        .transpose()?
        .flatten();
    let Some(folder) = folder else {
        let Some(mut path) = rfd::FileDialog::new()
            .set_title(tr(
                "Сохранить изображение из буфера",
                "Save clipboard image",
            ))
            .add_filter("PNG", &["png"])
            .set_file_name("clipboard.png")
            .save_file()
        else {
            return Ok(None);
        };
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("png"))
        {
            path.set_extension("png");
        }
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(bytes)?;
        file.persist_noclobber(&path).map_err(|e| e.error)?;
        return Ok(Some(path));
    };
    let mut file = tempfile::NamedTempFile::new_in(&folder)?;
    file.write_all(bytes)?;
    for index in 1_u64.. {
        let path = folder.join(format!("clipboard-{index}.png"));
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(Some(path)),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => file = e.file,
            Err(e) => return Err(e.error),
        }
    }
    unreachable!()
}

impl App {
    pub fn can_insert_image(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|doc| doc.accepts_resource(&self.text, &self.analysis))
    }

    pub fn read_clipboard_image(&self) -> Task<Message> {
        if !self.can_insert_image() {
            return Task::none();
        }
        let revision = self.revision;
        let selection = self.document.as_ref().unwrap().range();
        let document = self.file.path.clone();
        let empty = tr(
            "В буфере обмена нет изображения.",
            "No image on the clipboard.",
        );
        Task::perform(
            blocking::unblock(move || {
                let png = clipboard_png(empty);
                Arc::new(Paste {
                    revision,
                    selection,
                    document,
                    png,
                })
            }),
            Message::ClipboardImage,
        )
    }

    pub fn insert_clipboard_image(&mut self, paste: &Paste) -> Task<Message> {
        if paste.revision != self.revision
            || paste.document != self.file.path
            || !self.can_insert_image()
            || self.document.as_ref().unwrap().range() != paste.selection
        {
            return Task::none();
        }
        let bytes = match &paste.png {
            Ok(bytes) => bytes,
            Err(error) => {
                self.file.error = Some(error.clone());
                return Task::none();
            }
        };
        let dir = self.analysis.images_dir.as_deref();
        if dir.is_some_and(|d| d.contains("://") || d.starts_with("//") || d.starts_with(r"\\")) {
            self.file.error = Some(
                tr(
                    "Для вставки изображения нужен локальный imagesdir.",
                    "Pasting an image requires a local imagesdir.",
                )
                .into(),
            );
            return Task::none();
        }
        let path = match save_png(self.file.path.as_deref(), dir.unwrap_or_default(), bytes) {
            Ok(Some(path)) => path,
            Ok(None) => return Task::none(),
            Err(error) => {
                self.file.error = Some(ui_format!(
                    "Не удалось сохранить изображение. {error}",
                    "Could not save the image. {error}"
                ));
                return Task::none();
            }
        };
        let Some(name) = self
            .file
            .resource_path(Resource::Image, dir, Some(path.clone()))
        else {
            let _ = std::fs::remove_file(path);
            return Task::none();
        };
        self.update(Message::Document(Input::Resource(
            Resource::Image,
            Some(name),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis,
        files::File,
        tabs::{Event, Workspace},
    };

    fn image() -> arboard::ImageData<'static> {
        arboard::ImageData {
            width: 1,
            height: 1,
            bytes: vec![30, 60, 90, 128].into(),
        }
    }

    fn request(tab: &App) -> Arc<Paste> {
        Arc::new(Paste {
            revision: tab.revision,
            document: tab.file.path.clone(),
            selection: tab.document.as_ref().unwrap().range(),
            png: Ok(encode(image()).unwrap()),
        })
    }

    #[test]
    fn png_is_embedded_and_undo_keeps_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("книга.adoc");
        let text = "= Book\n:imagesdir: снимки/figures\n\n";
        std::fs::write(&path, text).unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::read(path.clone()).unwrap());
        let tab = &mut w.tabs[0];
        tab.show(tab.revision, analysis::analyze(text).into());
        let _ = tab.update(Message::Document(Input::GoTo(3, 0)));
        let id = tab.id;
        let paste = request(tab);
        let _ = w.update(Event::Tab(id, Message::ClipboardImage(paste)));
        let tab = &w.tabs[0];
        assert!(
            tab.text.contains("image::clipboard-1.png[]"),
            "{}",
            tab.text
        );
        let first = temp.path().join("снимки/figures/clipboard-1.png");
        assert_eq!(std::fs::read(&first).unwrap(), encode(image()).unwrap());
        let result = analysis::analyze_file(&tab.text, Some(&path), Default::default());
        assert!(
            result.body.contains("data:image/png;base64,"),
            "{}",
            result.body
        );
        let _ = w.update(Event::Tab(id, Message::Document(Input::Undo(false))));
        assert_eq!(w.tabs[0].text, text);
        assert!(first.is_file());
    }

    #[test]
    fn automatic_paths_do_not_replace_existing_files_or_escape() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("book.adoc");
        let first = save_png(Some(&path), "", b"first").unwrap().unwrap();
        let second = save_png(Some(&path), "", b"second").unwrap().unwrap();
        assert_eq!(first, temp.path().join("images/clipboard-1.png"));
        assert_eq!(second, temp.path().join("images/clipboard-2.png"));
        assert_eq!(std::fs::read(&first).unwrap(), b"first");
        assert!(
            local_directory(&path, "other/../../outside")
                .unwrap()
                .is_none()
        );
        assert!(!temp.path().join("other").exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(temp.path(), temp.path().join("link")).unwrap();
            assert!(local_directory(&path, "link/subdir").unwrap().is_none());
            assert!(!temp.path().join("subdir").exists());
        }
    }

    #[test]
    fn late_clipboard_results_cannot_modify_a_different_tab_or_revision() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("a.adoc");
        std::fs::write(&path, "").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::read(path).unwrap());
        let id = w.tabs[0].id;
        let paste = Event::Tab(id, Message::ClipboardImage(request(&w.tabs[0])));
        let _ = w.add(File::default());
        let _ = w.update(paste.clone());
        assert!(w.tabs.iter().all(|t| t.text.is_empty()));
        let _ = w.update(Event::Select(0));
        let _ = w.update(Event::Tab(id, Message::Document(Input::Type("abc".into()))));
        let _ = w.update(paste);
        assert_eq!(w.tabs[0].text, "abc");
        assert!(!temp.path().join("images").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a disposable Xvfb clipboard"]
    fn isolated_clipboard_roundtrip() {
        assert!(std::env::var_os("ADOCTRA_TEST_CLIPBOARD").is_some());
        let mut owner = arboard::Clipboard::new().unwrap();
        owner.set_image(image()).unwrap();
        assert_eq!(clipboard_png("empty").unwrap(), encode(image()).unwrap());
    }
}
