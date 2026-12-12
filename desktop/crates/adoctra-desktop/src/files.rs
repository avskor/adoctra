//! Single-document file state. The saved source is also the undo-aware
//! baseline for the modified indicator and the external-change check.
use crate::{App, Message};
use encoding_rs::{UTF_16BE, UTF_16LE, WINDOWS_1251};
use iced::{
    Element, Task, keyboard,
    widget::{button, center, column, container, row, space, text},
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const HEIGHT: f32 = 40.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    New,
    Open,
    Save,
    SaveAs,
    SaveUtf8,
    Close,
    Discard,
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
                "Невозможно прочитать текст без потерь",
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
                        "В тексте есть символы вне Windows-1251. Выберите «Сохранить в UTF-8».",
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

#[derive(Default)]
pub struct File {
    path: Option<PathBuf>,
    encoding: Encoding,
    endings: Endings,
    pub saved: String,
    pub dirty: bool,
    pub pending: Option<Command>,
    error: Option<String>,
}

impl File {
    pub fn open_error(error: io::Error) -> Self {
        Self {
            error: Some(format!("Не удалось открыть файл. {error}")),
            ..Self::default()
        }
    }
    pub fn read(path: PathBuf) -> io::Result<Self> {
        let (encoding, mut saved) = Encoding::decode(&fs::read(&path)?)?;
        let endings = Endings::detect(&saved);
        match endings {
            Endings::CrLf => saved = saved.replace("\r\n", "\n"),
            Endings::Cr => saved = saved.replace('\r', "\n"),
            _ => {}
        }
        Ok(Self {
            path: Some(path),
            encoding,
            endings,
            saved,
            ..Self::default()
        })
    }

    pub fn untitled(text: &str) -> Self {
        Self {
            saved: text.to_owned(),
            ..Self::default()
        }
    }
    fn name(&self) -> String {
        self.path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Без имени".into())
    }

    fn dialog(&self) -> rfd::FileDialog {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("AsciiDoc", &["adoc", "asciidoc", "asc"])
            .add_filter("Все файлы", &["*"]);
        if let Some(dir) = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .and_then(|p| p.canonicalize().ok())
        {
            dialog = dialog.set_directory(dir);
        }
        dialog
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
            return Err(io::Error::other(
                "Файл изменился на диске. Сохраните свою версию под другим именем.",
            ));
        }
        // Replace the target of an existing symlink, not the link itself.
        let target = match fs::symlink_metadata(&path) {
            Ok(_) => path.canonicalize()?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => path.clone(),
            Err(e) => return Err(e),
        };
        let dir = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&bytes)?;
        if let Ok(meta) = target.metadata() {
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(io::Error::other("Запись в этот файл запрещена"));
            }
            tmp.as_file().set_permissions(meta.permissions())?;
        }
        tmp.as_file().sync_all()?;
        tmp.persist(&target).map_err(|e| e.error)?;
        self.path = Some(path);
        self.encoding = encoding;
        text.clone_into(&mut self.saved);
        self.dirty = false;
        self.error = None;
        Ok(())
    }

    fn save(&mut self, text: &str, as_new: bool, utf8: bool) -> io::Result<bool> {
        let choose = as_new || self.path.is_none();
        let path = if choose {
            let name = if self.path.is_some() {
                self.name()
            } else {
                "document.adoc".into()
            };
            self.dialog()
                .set_title("Сохранить как")
                .set_file_name(name)
                .save_file()
        } else {
            self.path.clone()
        };
        let Some(path) = path else { return Ok(false) };
        self.write(
            path,
            text,
            choose,
            if utf8 { Encoding::Utf8 } else { self.encoding },
        )?;
        Ok(true)
    }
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
    pub fn title(&self) -> String {
        format!(
            "{}{} — Adoctra",
            if self.file.dirty { "● " } else { "" },
            self.file.name()
        )
    }

    pub fn file_command(&mut self, cmd: Command) -> Task<Message> {
        use Command::*;
        let f = &mut self.file;
        if cmd == Cancel {
            f.pending = None;
            f.error = None;
            return Task::none();
        }
        if f.pending.is_some() && matches!(cmd, New | Open | Close) {
            return Task::none();
        }
        let next = match cmd {
            Save | SaveAs | SaveUtf8 => match f.save(&self.text, cmd != Save, cmd == SaveUtf8) {
                Ok(true) => {
                    if let Some(doc) = &mut self.document {
                        doc.finish_typing();
                    }
                    f.pending.take()
                }
                Ok(false) => None,
                Err(e) => {
                    f.error = Some(format!("Не удалось сохранить файл. {e}"));
                    None
                }
            },
            Discard => f.pending.take(),
            _ if f.dirty => {
                f.pending = Some(cmd);
                f.error = None;
                None
            }
            _ => Some(cmd),
        };
        match next {
            Some(New) => self.load_file(File::default()),
            Some(Open) => {
                let Some(path) = self.file.dialog().set_title("Открыть документ").pick_file()
                else {
                    return Task::none();
                };
                match File::read(path) {
                    Ok(file) => self.load_file(file),
                    Err(e) => {
                        self.file.error = Some(format!("Не удалось открыть файл. {e}"));
                        Task::none()
                    }
                }
            }
            Some(Close) => iced::exit(),
            _ => Task::none(),
        }
    }

    pub fn toolbar(&self) -> Element<'_, Message> {
        use Command::*;
        let f = &self.file;
        let action = |label, cmd| {
            button(text(label).size(14))
                .style(button::text)
                .on_press(Message::File(cmd))
        };
        let mut bar = row![
            action("Создать", New),
            action("Открыть", Open),
            action("Сохранить", Save),
            action("Сохранить как…", SaveAs)
        ];
        if f.encoding == Encoding::Cyrillic {
            bar = bar.push(action("Сохранить в UTF-8", SaveUtf8));
        }
        let info = format!("{}   ·   {}", f.encoding.name(), f.endings.name());
        container(
            bar.push(space::horizontal())
                .push(text(info).size(13))
                .align_y(iced::Alignment::Center),
        )
        .padding([0, 12])
        .height(HEIGHT)
        .center_y(HEIGHT)
        .style(container::rounded_box)
        .into()
    }

    pub fn prompt(&self) -> Element<'_, Message> {
        use Command::*;
        let mut box_content = column![].spacing(18);
        if self.file.pending.is_some() {
            box_content = box_content
                .push(text(format!("Сохранить изменения в «{}»?", self.file.name())).size(21));
        }
        if let Some(error) = &self.file.error {
            box_content = box_content.push(text(error.clone()));
        }
        if self.file.pending.is_some() {
            box_content = box_content.push(
                row![
                    button("Сохранить").on_press(Message::File(Save)),
                    button("Не сохранять")
                        .style(button::secondary)
                        .on_press(Message::File(Discard)),
                    button("Отмена")
                        .style(button::text)
                        .on_press(Message::File(Cancel))
                ]
                .spacing(10),
            );
        } else {
            box_content =
                box_content.push(button("Вернуться в редактор").on_press(Message::File(Cancel)));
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
        self.file.pending.is_some() || self.file.error.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Input;
    use Command::*;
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
                assert!(file.save(&edited, false, false).unwrap());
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
        assert!(file.save("Привет 😊", false, false).is_err());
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
        let (mut app, _) = App::with_mode("текст".into(), true);
        type_in(&mut app, "А");
        assert!(app.file.dirty);
        for cmd in [New, Open, Close] {
            let _ = app.file_command(cmd);
            assert_eq!(app.file.pending, Some(cmd));
            let _ = app.file_command(Cancel);
            assert!(!app.prompting());
            assert_eq!(app.text, "Атекст");
        }
        let _ = app.update(Message::Document(Input::Undo(false)));
        assert!(!app.file.dirty);
        type_in(&mut app, "Б");
        let _ = app.file_command(New);
        let _ = app.file_command(Discard);
        assert!(app.text.is_empty() && !app.file.dirty);
        let _ = app.update(Message::Document(Input::Undo(false)));
        assert!(app.text.is_empty());
    }

    #[test]
    fn an_external_change_stops_a_pending_close_and_keeps_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.adoc");
        fs::write(&path, "source").unwrap();
        let (mut app, _) = App::with_mode(String::new(), true);
        let _ = app.load_file(File::read(path.clone()).unwrap());
        type_in(&mut app, "X");
        fs::write(&path, "external").unwrap();
        let _ = app.file_command(Close);
        let _ = app.file_command(Save);
        assert_eq!(app.file.pending, Some(Close));
        assert!(app.file.error.is_some() && app.file.dirty);
        assert_eq!(app.text, "Xsource");
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        let _ = app.file_command(Cancel);
        assert_eq!(app.text, "Xsource");
    }

    #[test]
    fn undo_can_return_to_a_save_in_the_middle_of_typing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("save.adoc");
        fs::write(&path, "").unwrap();
        let (mut app, _) = App::with_mode(String::new(), true);
        let _ = app.load_file(File::read(path.clone()).unwrap());
        type_in(&mut app, "а");
        let _ = app.file_command(Save);
        type_in(&mut app, "б");
        assert!(app.file.dirty);
        let _ = app.update(Message::Document(Input::Undo(false)));
        assert_eq!(app.text, "а");
        assert!(!app.file.dirty);
        assert_eq!(fs::read_to_string(path).unwrap(), app.text);
    }

    #[test]
    fn save_before_new_writes_the_old_document_then_resets_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.adoc");
        fs::write(&path, "source").unwrap();
        let (mut app, _) = App::with_mode(String::new(), true);
        let _ = app.load_file(File::read(path.clone()).unwrap());
        type_in(&mut app, "X");
        let _ = app.file_command(New);
        let _ = app.file_command(Save);
        assert_eq!(fs::read_to_string(&path).unwrap(), "Xsource");
        assert!(app.file.path.is_none() && !app.file.dirty && app.text.is_empty());
    }
}
