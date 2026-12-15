//! Single-document file state. The saved source is also the undo-aware
//! baseline for the modified indicator and the external-change check.
use crate::appearance;
use crate::i18n::{Label, tr};
use crate::{App, Message, document::Resource};
use encoding_rs::{UTF_16BE, UTF_16LE, WINDOWS_1251};
use iced::{
    Element, keyboard,
    widget::{button, center, column, container, row, text},
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    New,
    Open,
    Save,
    SaveAs,
    SaveUtf8,
    Close,
    Discard,
    Compare,
    Reload,
    Keep,
    Cancel,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    #[default]
    Utf8,
    Bom,
    Le,
    Be,
    Cyrillic,
}

impl Encoding {
    fn decode(bytes: &[u8]) -> io::Result<(Self, String)> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Невозможно прочитать текст без потерь",
                    "Cannot decode the text without data loss",
                ),
            )
        };
        let (codec, s) = if let Some(b) = bytes.strip_prefix(b"\xef\xbb\xbf") {
            (
                Self::Bom,
                std::str::from_utf8(b).map_err(|_| invalid())?.to_owned(),
            )
        } else if bytes.starts_with(b"\xff\xfe") || bytes.starts_with(b"\xfe\xff") {
            let (codec, encoding) = if bytes[0] == 0xff {
                (Self::Le, UTF_16LE)
            } else {
                (Self::Be, UTF_16BE)
            };
            (
                codec,
                encoding
                    .decode_without_bom_handling_and_without_replacement(&bytes[2..])
                    .ok_or_else(invalid)?
                    .into_owned(),
            )
        } else if let Ok(s) = std::str::from_utf8(bytes) {
            (Self::Utf8, s.to_owned())
        } else {
            // The only legacy fallback. Reject non-round-trippable input.
            let s = WINDOWS_1251
                .decode_without_bom_handling_and_without_replacement(bytes)
                .ok_or_else(invalid)?;
            if Self::Cyrillic.encode(&s)? != bytes {
                return Err(invalid());
            }
            (Self::Cyrillic, s.into_owned())
        };
        if s.contains('\0') {
            return Err(invalid());
        }
        Ok((codec, s))
    }

    fn encode(self, s: &str) -> io::Result<Vec<u8>> {
        Ok(match self {
            Self::Utf8 => s.as_bytes().to_vec(),
            Self::Bom => [b"\xef\xbb\xbf".as_slice(), s.as_bytes()].concat(),
            Self::Le | Self::Be => {
                let mut out = Vec::with_capacity(s.len() + 2);
                for unit in std::iter::once(0xfeff).chain(s.encode_utf16()) {
                    let bytes = if self == Self::Le {
                        unit.to_le_bytes()
                    } else {
                        unit.to_be_bytes()
                    };
                    out.extend(bytes);
                }
                out
            }
            Self::Cyrillic => {
                let (bytes, _, loss) = WINDOWS_1251.encode(s);
                if loss {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        tr(
                            "В тексте есть символы вне Windows-1251. Выберите «Сохранить в UTF-8».",
                            "The text contains characters outside Windows-1251. Choose “Save as UTF-8”.",
                        ),
                    ));
                }
                bytes.into_owned()
            }
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Bom => "UTF-8 BOM",
            Self::Le => "UTF-16 LE",
            Self::Be => "UTF-16 BE",
            Self::Cyrillic => "Windows-1251",
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
enum Endings {
    #[default]
    Lf,
    CrLf,
    Cr,
    Mixed,
}

impl Endings {
    fn detect(s: &str) -> Self {
        let cr = s.matches('\r').count();
        let lf = s.matches('\n').count();
        if cr == 0 {
            Self::Lf
        } else if lf == 0 {
            Self::Cr
        } else if cr == lf && s.matches("\r\n").count() == cr {
            Self::CrLf
        } else {
            Self::Mixed
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
            Self::Cr => "CR",
            Self::Mixed => "LF/CRLF",
        }
    }
    fn disk(self, s: &str) -> String {
        match self {
            Self::CrLf => s.replace('\n', "\r\n"),
            Self::Cr => s.replace('\n', "\r"),
            _ => s.to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stamp {
    #[default]
    Missing,
    Unreadable,
    Present(u64, Option<std::time::SystemTime>),
}

impl Stamp {
    pub fn read(path: &Path) -> Self {
        match fs::metadata(path) {
            Ok(m) if m.is_file() => Self::Present(m.len(), m.modified().ok()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::Missing,
            _ => Self::Unreadable,
        }
    }

    pub fn bytes(self, path: &Path) -> Option<Vec<u8>> {
        if matches!(self, Self::Present(..)) {
            fs::read(path).ok()
        } else {
            None
        }
    }
}

#[derive(Default)]
pub struct File {
    pub stamp: Stamp,
    pub external: Option<Label>,
    pub kept: bool,
    pub recovered: Option<String>,
    pub path: Option<PathBuf>,
    pub images: crate::resources::Images,
    encoding: Encoding,
    endings: Endings,
    pub saved: String,
    pub dirty: bool,
    pub pending: Option<Command>,
    pub error: Option<String>,
}

impl File {
    pub fn open_error(error: io::Error) -> Self {
        Self {
            error: Some(ui_format!(
                "Не удалось открыть файл. {error}",
                "Could not open the file. {error}"
            )),
            ..Self::default()
        }
    }
    pub fn recovered(name: String, text: String) -> Self {
        Self {
            recovered: Some(name),
            saved: text,
            ..Self::default()
        }
    }

    pub fn observe(&mut self, stamp: Stamp, bytes: Option<&[u8]>) {
        self.stamp = stamp;
        self.external = match bytes {
            Some(data)
                if self
                    .encoding
                    .encode(&self.endings.disk(&self.saved))
                    .is_ok_and(|b| b == data) =>
            {
                None
            }
            Some(_) => Some(Label("Файл изменён на диске", "File changed on disk")),
            None if stamp == Stamp::Missing => {
                Some(Label("Файл удалён или перемещён", "File deleted or moved"))
            }
            None => Some(Label("Файл недоступен", "File unavailable")),
        };
    }

    pub fn version_text(bytes: &[u8]) -> io::Result<String> {
        let (_, mut text) = Encoding::decode(bytes)?;
        match Endings::detect(&text) {
            Endings::CrLf => text = text.replace("\r\n", "\n"),
            Endings::Cr => text = text.replace('\r', "\n"),
            _ => {}
        }
        Ok(text)
    }
    pub fn read(path: PathBuf) -> io::Result<Self> {
        let stamp = Stamp::read(&path);
        let (encoding, mut saved) = Encoding::decode(&fs::read(&path)?)?;
        let endings = Endings::detect(&saved);
        match endings {
            Endings::CrLf => saved = saved.replace("\r\n", "\n"),
            Endings::Cr => saved = saved.replace('\r', "\n"),
            _ => {}
        }
        Ok(Self {
            stamp,
            path: Some(path),
            encoding,
            endings,
            saved,
            ..Self::default()
        })
    }

    #[cfg(test)]
    pub fn untitled(text: &str) -> Self {
        Self {
            saved: text.to_owned(),
            ..Self::default()
        }
    }
    pub fn format(&self) -> String {
        format!("{}   ·   {}", self.encoding.name(), self.endings.name())
    }

    pub fn name(&self) -> String {
        self.path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| tr("Без имени", "Untitled").into())
    }

    pub fn dialog(&self) -> rfd::AsyncFileDialog {
        let mut dialog = rfd::AsyncFileDialog::new()
            .add_filter("AsciiDoc", &["adoc", "asciidoc", "asc"])
            .add_filter(tr("Все файлы", "All files"), &["*"]);
        if let Some(dir) = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .and_then(|p| std::path::absolute(p).ok())
        {
            dialog = dialog.set_directory(dir);
        }
        dialog
    }

    pub fn check_encoding(&self, text: &str) -> io::Result<()> {
        self.encoding.encode(text).map(|_| ())
    }

    fn write(
        &mut self,
        path: PathBuf,
        text: &str,
        save_as: bool,
        encoding: Encoding,
    ) -> io::Result<()> {
        let bytes = encoding.encode(&self.endings.disk(text))?;
        if !save_as && fs::read(&path)? != self.encoding.encode(&self.endings.disk(&self.saved))? {
            return Err(io::Error::other(tr(
                "Файл изменился на диске. Сохраните свою версию под другим именем.",
                "The file has changed on disk. Save your version under another name.",
            )));
        }
        write_atomic(&path, &bytes)?;
        self.stamp = Stamp::read(&path);
        self.external = None;
        self.kept = false;
        self.recovered = None;
        self.path = Some(path);
        self.encoding = encoding;
        text.clone_into(&mut self.saved);
        self.dirty = false;
        self.error = None;
        Ok(())
    }

    pub fn save_dialog(&self, as_new: bool) -> Option<rfd::AsyncFileDialog> {
        let choose = as_new || self.path.is_none() || self.kept || self.external.is_some();
        choose.then(|| {
            let name = if self.path.is_some() {
                self.name()
            } else {
                "document.adoc".into()
            };
            self.dialog()
                .set_title(tr("Сохранить как", "Save as"))
                .set_file_name(name)
        })
    }

    pub fn save(
        &mut self,
        text: &str,
        target: Option<PathBuf>,
        utf8: bool,
        others: &[PathBuf],
    ) -> io::Result<bool> {
        let choose = target.is_some();
        let path = target.or_else(|| self.path.clone());
        let Some(path) = path else { return Ok(false) };
        if choose && others.iter().any(|other| same_file(other, &path)) {
            return Err(io::Error::other(tr(
                "Этот файл уже открыт в другой вкладке. Выберите другое имя.",
                "This file is already open in another tab. Choose a different name.",
            )));
        }
        self.write(
            path,
            text,
            choose,
            if utf8 { Encoding::Utf8 } else { self.encoding },
        )?;
        Ok(true)
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // Replace the target of an existing symlink, not the link itself.
    let target = match fs::symlink_metadata(path) {
        Ok(_) => path.canonicalize()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_owned(),
        Err(e) => return Err(e),
    };
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    if let Ok(meta) = target.metadata() {
        if !meta.is_file() || meta.permissions().readonly() {
            return Err(io::Error::other(tr(
                "Запись в этот файл запрещена",
                "Cannot write to this file",
            )));
        }
        tmp.as_file().set_permissions(meta.permissions())?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(&target).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn reference_path(base: Option<&Path>, path: &Path) -> Option<String> {
    let relative = base.and_then(|base| {
        let common = base
            .ancestors()
            .find(|ancestor| path.starts_with(ancestor))?;
        let mut result = PathBuf::new();
        for _ in base.strip_prefix(common).ok()?.components() {
            result.push("..");
        }
        result.push(path.strip_prefix(common).ok()?);
        Some(result)
    });
    let name = relative
        .as_deref()
        .unwrap_or(path)
        .to_str()?
        .replace(std::path::MAIN_SEPARATOR, "/");
    (!name.contains(['\n', '\r', '[', ']', '{', '}']) && name.trim() == name).then_some(name)
}

pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "svg", "webp", "gif", "bmp", "avif"];

pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| IMAGE_EXTENSIONS.iter().any(|e| s.eq_ignore_ascii_case(e)))
}

impl File {
    fn resource_base(
        &mut self,
        kind: Resource,
        images_dir: Option<&str>,
    ) -> Option<Option<PathBuf>> {
        let mut base = self
            .path
            .as_deref()
            .and_then(|p| std::path::absolute(p).ok())
            .and_then(|p| p.parent().map(Path::to_owned));
        if kind == Resource::Image
            && let Some(dir) = images_dir
            && !dir.is_empty()
        {
            if dir.contains("://") {
                self.error = Some(
                    tr(
                        "Для сетевого imagesdir используйте шаблон /image и укажите адрес вручную.",
                        "For a remote imagesdir, use /image and enter the URL manually.",
                    )
                    .into(),
                );
                return None;
            }
            if let Some(parent) = &base {
                base = Some(parent.join(dir));
            }
        }
        Some(base)
    }

    pub fn resource_dialog(
        &mut self,
        kind: Resource,
        images_dir: Option<&str>,
    ) -> Option<rfd::AsyncFileDialog> {
        let base = self.resource_base(kind, images_dir)?;
        let mut dialog = match kind {
            Resource::Image => rfd::AsyncFileDialog::new()
                .set_title(tr("Вставить изображение", "Insert image"))
                .add_filter(tr("Изображения", "Images"), IMAGE_EXTENSIONS)
                .add_filter(tr("Все файлы", "All files"), &["*"]),
            Resource::Include => self.dialog().set_title(tr("Включить файл", "Include file")),
        };
        if let Some(dir) = &base {
            dialog = dialog.set_directory(dir);
        }
        Some(dialog)
    }

    pub fn resource_path(
        &mut self,
        kind: Resource,
        images_dir: Option<&str>,
        path: PathBuf,
    ) -> Option<String> {
        let base = self.resource_base(kind, images_dir)?;
        if kind == Resource::Include && self.path.as_deref().is_some_and(|p| same_file(p, &path)) {
            self.error = Some(
                tr(
                    "Документ нельзя включить в самого себя.",
                    "A document cannot include itself.",
                )
                .into(),
            );
            return None;
        }
        if let (Some(catalog), Some(doc)) = (&self.images.antora, &self.path)
            && let Some(id) = catalog.reference(
                doc,
                &path,
                if kind == Resource::Image {
                    "image"
                } else {
                    "include"
                },
            )
        {
            return Some(id);
        }
        // A temporary directory can have two spellings (macOS /var or a
        // Windows short name). Resolve both directories or neither, keeping
        // the selected filename even when it is itself a symlink.
        let name = if kind == Resource::Image
            && let (Some(base), Some(parent), Some(file)) =
                (base.as_deref(), path.parent(), path.file_name())
            && let (Ok(base), Ok(parent)) = (
                adoctra_host::canonicalize(base),
                adoctra_host::canonicalize(parent),
            ) {
            reference_path(Some(&base), &parent.join(file))
        } else {
            reference_path(base.as_deref(), &path)
        };
        if kind == Resource::Image
            && let Some(target) = &name
            && let Err(error) =
                self.images
                    .remember(self.path.as_deref(), images_dir, target, &path)
        {
            self.error = Some(ui_format!(
                "Не удалось открыть изображение. {error}",
                "Could not open the image. {error}"
            ));
            return None;
        }
        if name.is_none() {
            self.error = Some(
                tr(
                    "Путь нельзя вставить в AsciiDoc без изменения имени файла.",
                    "Rename the file before inserting its path into AsciiDoc.",
                )
                .into(),
            );
        }
        name
    }
}

pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(),b.canonicalize()),(Ok(x),Ok(y)) if x==y)
}

pub fn shortcut(
    event: iced::Event,
    _: iced::event::Status,
    _: iced::window::Id,
) -> Option<Message> {
    let iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modifiers,
        repeat: false,
        ..
    }) = event
    else {
        return None;
    };
    if key == keyboard::Key::Named(keyboard::key::Named::Escape) {
        return Some(Message::File(Command::Cancel));
    }
    if !modifiers.command() || modifiers.alt() {
        return None;
    }
    let keyboard::Key::Character(c) = key.as_ref() else {
        return None;
    };
    Some(Message::File(match c {
        "n" | "т" => Command::New,
        "o" | "щ" => Command::Open,
        "s" | "ы" if modifiers.shift() => Command::SaveAs,
        "s" | "ы" => Command::Save,
        _ => return None,
    }))
}

impl App {
    pub fn display_name(&self) -> String {
        if let Some(name) = &self.file.recovered {
            ui_format!("Копия · {name}", "Copy · {name}")
        } else if self.file.path.is_none() {
            ui_format!("Без имени {}", "Untitled {}", self.id)
        } else {
            self.file.name()
        }
    }

    pub fn title(&self) -> String {
        format!(
            "{}{} — Adoctra",
            if self.file.dirty { "● " } else { "" },
            self.display_name()
        )
    }

    pub fn notice_height(&self) -> f32 {
        if self.file.external.is_some()
            || self.backup.error.is_some()
            || self.file.recovered.is_some()
        {
            36.
        } else {
            0.
        }
    }

    pub fn notice(&self) -> Element<'_, Message> {
        let mut bar = row![].spacing(10).align_y(iced::Alignment::Center);
        if let Some(reason) = self.file.external {
            bar = bar.push(text(reason.get()).size(14));
            if matches!(self.file.stamp, Stamp::Present(..)) {
                bar = bar
                    .push(
                        button(tr("Сравнить", "Compare")).on_press(Message::File(Command::Compare)),
                    )
                    .push(
                        button(tr("Загрузить с диска", "Reload from disk"))
                            .on_press(Message::File(Command::Reload)),
                    );
            }
            bar = bar
                .push(
                    button(tr("Сохранить как…", "Save as…"))
                        .on_press(Message::File(Command::SaveAs)),
                )
                .push(
                    button(tr("Оставить свою версию", "Keep my version"))
                        .style(button::secondary)
                        .on_press(Message::File(Command::Keep)),
                );
        } else if let Some(error) = &self.backup.error {
            bar = bar.push(
                text(ui_format!(
                    "Не удалось создать аварийную копию. {error}",
                    "Could not create a recovery copy. {error}"
                ))
                .size(14),
            );
        } else {
            bar = bar
                .push(
                    text(tr(
                        "Восстановлено после сбоя. Исходный файл не изменён.",
                        "Recovered after a crash. The original file is unchanged.",
                    ))
                    .size(14),
                )
                .push(
                    button(tr("Сохранить как…", "Save as…"))
                        .on_press(Message::File(Command::SaveAs)),
                );
        }
        container(bar)
            .padding([2, 10])
            .width(iced::Length::Fill)
            .height(self.notice_height())
            .style(|_| {
                container::background(appearance::choose(
                    iced::Color::from_rgb8(255, 244, 208),
                    iced::color!(0x51402c),
                ))
            })
            .into()
    }

    pub fn prompt(&self) -> Element<'_, Message> {
        use Command::*;
        let mut box_content = column![].spacing(18);
        if self.file.pending.is_some() {
            box_content = box_content.push(
                text(ui_format!(
                    "Сохранить изменения в «{}»?",
                    "Save changes to “{}”?",
                    self.display_name()
                ))
                .size(21),
            );
        }
        if let Some(error) = &self.file.error {
            box_content = box_content.push(text(error.clone()));
        }
        if self.file.pending.is_some() {
            box_content = box_content.push(
                row![
                    button(tr("Сохранить", "Save")).on_press(Message::File(Save)),
                    button(tr("Не сохранять", "Don’t save"))
                        .style(button::secondary)
                        .on_press(Message::File(Discard)),
                    button(tr("Отмена", "Cancel"))
                        .style(button::text)
                        .on_press(Message::File(Cancel))
                ]
                .spacing(10),
            );
        } else {
            box_content = box_content.push(
                button(tr("Вернуться в редактор", "Return to editor"))
                    .on_press(Message::File(Cancel)),
            );
        }
        center(
            container(box_content)
                .max_width(620)
                .padding(28)
                .style(container::rounded_box),
        )
        .into()
    }

    pub fn prompting(&self) -> bool {
        self.diagram_draft.is_some() || self.file.pending.is_some() || self.file.error.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Input;
    use Command::*;
    #[test]
    fn resource_paths_are_relative_when_the_document_has_a_directory() {
        let base = Path::new("book/chapters");
        for (path, expected) in [
            ("book/chapters/вводная.adoc", "вводная.adoc"),
            ("book/images/fig 1.png", "../images/fig 1.png"),
            ("book/chapters/sub/one.adoc", "sub/one.adoc"),
        ] {
            assert_eq!(
                reference_path(Some(base), Path::new(path)).as_deref(),
                Some(expected)
            );
        }
        assert!(reference_path(None, Path::new("a[b].png")).is_none());
        assert_eq!(
            reference_path(None, Path::new("images/a.png")).as_deref(),
            Some("images/a.png")
        );
    }

    #[test]
    fn image_reference_uses_the_same_directory_identity_for_both_paths() {
        let temp = tempfile::tempdir().unwrap();
        let book = temp.path().join("book");
        fs::create_dir_all(book.join("снимки/figures")).unwrap();
        let alias = temp.path().join("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&book, &alias).unwrap();
        #[cfg(not(unix))]
        let alias = {
            fs::create_dir(&alias).unwrap();
            alias.join("../book")
        };
        let doc = book.join("book.adoc");
        fs::write(&doc, "").unwrap();
        let mut file = File::read(doc).unwrap();
        for dir in [Some("снимки/figures"), None] {
            let image = alias.join(dir.unwrap_or_default()).join("clipboard-1.png");
            fs::write(&image, b"png").unwrap();
            assert_eq!(
                file.resource_path(Resource::Image, dir, image).as_deref(),
                Some("clipboard-1.png")
            );
        }
    }

    fn type_in(app: &mut App, s: &str) {
        let _ = app.update(Message::Document(Input::Type(s.into())));
    }

    #[test]
    fn save_preserves_encoding_endings_and_final_newline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("тест.adoc");
        for encoding in [
            Encoding::Utf8,
            Encoding::Bom,
            Encoding::Le,
            Encoding::Be,
            Encoding::Cyrillic,
        ] {
            for src in [
                "Привет\nМир",
                "Привет\r\nМир\r\n",
                "Привет\rМир\r",
                "Привет\nМир\r\n",
            ] {
                let bytes = encoding.encode(src).unwrap();
                fs::write(&path, &bytes).unwrap();
                let mut file = File::read(path.clone()).unwrap();
                assert_eq!(file.encoding, encoding);
                let edited = file.saved.replace("Мир", "Документ");
                assert!(file.save(&edited, None, false, &[]).unwrap());
                assert_eq!(
                    fs::read(&path).unwrap(),
                    encoding.encode(&src.replace("Мир", "Документ")).unwrap()
                );
                assert!(!file.dirty);
            }
        }
        assert!(Encoding::decode(b"\xff\xfe\xff").is_err());
        assert!(Encoding::decode(b"\x00\x01").is_err());
    }

    #[test]
    fn conversion_failure_and_save_as_leave_original_intact() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("one.adoc");
        let target = dir.path().join("two.adoc");
        let bytes = Encoding::Cyrillic.encode("Привет").unwrap();
        fs::write(&source, &bytes).unwrap();
        let mut file = File::read(source.clone()).unwrap();
        file.dirty = true;
        assert!(file.save("Привет 😊", None, false, &[]).is_err());
        assert!(file.dirty);
        assert_eq!(file.saved, "Привет");
        file.write(target.clone(), "Привет 😊", true, Encoding::Utf8)
            .unwrap();
        assert_eq!(file.path.as_ref(), Some(&target));
        assert_eq!(fs::read_to_string(&target).unwrap(), "Привет 😊");
        assert_eq!(fs::read(&source).unwrap(), bytes);
        assert!(!file.dirty);
    }

    #[test]
    fn confirm_cancel_discard_and_undo_return_to_the_expected_document() {
        let mut w = crate::Workspace::empty(true, false);
        let _ = w.add(File::untitled("текст"));
        type_in(&mut w.tabs[0], "А");
        assert!(w.tabs[0].file.dirty);
        let _ = w.file_command(Close);
        assert_eq!(w.tabs[0].file.pending, Some(Close));
        let _ = w.file_command(Cancel);
        assert!(!w.tabs[0].prompting());
        assert_eq!(w.tabs[0].text, "Атекст");
        let _ = w.tabs[0].update(Message::Document(Input::Undo(false)));
        assert!(!w.tabs[0].file.dirty);
        type_in(&mut w.tabs[0], "Б");
        let _ = w.file_command(Close);
        let _ = w.file_command(Discard);
        assert!(w.tabs[0].text.is_empty() && !w.tabs[0].file.dirty);
        let _ = w.tabs[0].update(Message::Document(Input::Undo(false)));
        assert!(w.tabs[0].text.is_empty());
    }

    #[test]
    fn an_external_change_stops_a_pending_close_and_keeps_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.adoc");
        fs::write(&path, "source").unwrap();
        let mut w = crate::Workspace::empty(true, false);
        let _ = w.add(File::read(path.clone()).unwrap());
        type_in(&mut w.tabs[0], "X");
        fs::write(&path, "external").unwrap();
        let _ = w.file_command(Close);
        let _ = w.file_command(Save);
        assert_eq!(w.tabs[0].file.pending, Some(Close));
        assert!(w.tabs[0].file.error.is_some() && w.tabs[0].file.dirty);
        assert_eq!(w.tabs[0].text, "Xsource");
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        let _ = w.file_command(Cancel);
        assert_eq!(w.tabs[0].text, "Xsource");
    }

    #[test]
    fn undo_can_return_to_a_save_in_the_middle_of_typing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("save.adoc");
        fs::write(&path, "").unwrap();
        let mut w = crate::Workspace::empty(true, false);
        let _ = w.add(File::read(path.clone()).unwrap());
        type_in(&mut w.tabs[0], "а");
        let _ = w.file_command(Save);
        type_in(&mut w.tabs[0], "б");
        assert!(w.tabs[0].file.dirty);
        let _ = w.tabs[0].update(Message::Document(Input::Undo(false)));
        assert_eq!(w.tabs[0].text, "а");
        assert!(!w.tabs[0].file.dirty);
        assert_eq!(fs::read_to_string(path).unwrap(), w.tabs[0].text);
    }

    #[test]
    fn save_before_close_writes_the_document_then_resets_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.adoc");
        fs::write(&path, "source").unwrap();
        let mut w = crate::Workspace::empty(true, false);
        let _ = w.add(File::read(path.clone()).unwrap());
        type_in(&mut w.tabs[0], "X");
        let _ = w.file_command(Close);
        let _ = w.file_command(Save);
        assert_eq!(fs::read_to_string(&path).unwrap(), "Xsource");
        assert!(
            w.tabs[0].file.path.is_none() && !w.tabs[0].file.dirty && w.tabs[0].text.is_empty()
        );
    }
}
