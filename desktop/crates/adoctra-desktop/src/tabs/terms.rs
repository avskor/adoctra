//! One UTF-8 word per line. Only explicit user actions write either list.
use super::{Event, Workspace, route};
use crate::{
    files,
    i18n::tr,
    spelling::{Scope, Words},
};
use iced::Task;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) const PROJECT: &str = ".adoctra.dic";
pub(super) const PERSONAL: &str = "personal.dic";

fn read(path: &Path) -> io::Result<String> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
        Ok(m) if !m.is_file() || m.len() > 4 * 1024 * 1024 => Err(io::Error::other(tr(
            "Ожидается обычный файл до 4 МиБ",
            "Expected a regular file up to 4 MiB",
        ))),
        Ok(_) => fs::read_to_string(path),
    }
}
fn parse(s: &str) -> Words {
    Arc::new(
        s.trim_start_matches('\u{feff}')
            .lines()
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}
fn add(path: &Path, word: &str) -> io::Result<Words> {
    let mut raw = read(path)?;
    if !parse(&raw).contains(word) {
        if !raw.is_empty() && !raw.ends_with('\n') {
            raw.push('\n');
        }
        raw.push_str(word);
        raw.push('\n');
        if raw.len() > 4 * 1024 * 1024 {
            return Err(io::Error::other(tr(
                "Словарь заполнен",
                "Dictionary is full",
            )));
        }
        files::write_atomic(path, raw.as_bytes())?;
    }
    Ok(parse(&raw))
}

#[derive(Default)]
pub(super) struct Lists {
    pub(super) root: Option<PathBuf>,
    pub(super) personal: Words,
    pub(super) project: Words,
}

impl Lists {
    pub(super) fn for_file(&self, path: Option<&Path>) -> Option<Words> {
        self.root
            .as_ref()
            .filter(|root| path.is_some_and(|p| p.starts_with(root)))
            .map(|_| self.project.clone())
    }
}
impl Workspace {
    pub(super) fn reload_terms(&mut self) {
        self.lists.root = self.project.root.clone();
        let load = |path: Option<PathBuf>| {
            path.and_then(|p| read(&p).ok())
                .map(|s| parse(&s))
                .unwrap_or_default()
        };
        self.lists.personal = load(self.state_path.as_ref().map(|p| p.with_file_name(PERSONAL)));
        self.lists.project = load(self.project.root.as_ref().map(|p| p.join(PROJECT)));
    }

    pub(super) fn sync_terms(&mut self) -> Task<Event> {
        if self.lists.root != self.project.root {
            self.reload_terms();
        }
        let tab = &mut self.tabs[self.active];
        let terms = &mut tab.spelling.terms;
        let project = self.lists.for_file(tab.file.path.as_deref());
        if Arc::ptr_eq(&terms.personal, &self.lists.personal)
            && match (&terms.project, &project) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
        {
            return Task::none();
        }
        terms.personal = self.lists.personal.clone();
        terms.project = project;
        if tab.spelling.enabled() {
            route(tab.id, tab.refresh_preview(true))
        } else {
            Task::none()
        }
    }

    pub(super) fn accept_word(&mut self, id: u64, request: Arc<()>, scope: Scope) -> Task<Event> {
        let tab = &mut self.tabs[self.active];
        if tab.id != id || tab.parsing || tab.prompting() {
            return Task::none();
        }
        let Some(word) = tab
            .document
            .as_mut()
            .and_then(|d| d.take_word(&request, &tab.text))
        else {
            return Task::none();
        };
        if scope == Scope::Ignore {
            Arc::make_mut(&mut tab.spelling.terms.ignored).insert(word);
            return route(id, tab.refresh_preview(true));
        }
        let path = if scope == Scope::Project {
            self.project
                .root
                .as_ref()
                .filter(|p| tab.file.path.as_ref().is_some_and(|f| f.starts_with(p)))
                .map(|p| p.join(PROJECT))
        } else {
            self.state_path.as_ref().map(|p| p.with_file_name(PERSONAL))
        };
        let result = (|| -> io::Result<Words> {
            let path = path.ok_or_else(|| {
                io::Error::other(tr(
                    "Папка словаря недоступна",
                    "Dictionary folder unavailable",
                ))
            })?;
            check_drafts(&self.tabs, &path)?;
            if scope == Scope::Personal
                && let Some(parent) = path.parent()
            {
                fs::create_dir_all(parent)?;
            }
            add(&path, &word)
        })();
        match result {
            Ok(words) if scope == Scope::Project => self.lists.project = words,
            Ok(words) => self.lists.personal = words,
            Err(e) => {
                self.tabs[self.active].file.error = Some(ui_format!(
                    "Не удалось добавить слово. {e}",
                    "Could not add word. {e}"
                ))
            }
        }
        Task::none()
    }
}

pub(super) struct Editor {
    path: PathBuf,
    original: String,
    project: bool,
    pub content: iced::widget::text_editor::Content,
    pub error: Option<String>,
}
impl Editor {
    pub fn open(path: PathBuf, project: bool) -> io::Result<Self> {
        let original = read(&path)?;
        let content =
            iced::widget::text_editor::Content::with_text(original.trim_start_matches('\u{feff}'));
        Ok(Self {
            path,
            original,
            project,
            content,
            error: None,
        })
    }
    pub fn save(&self, tabs: &[crate::App]) -> io::Result<()> {
        let value = self.content.text();
        let mut unique = std::collections::BTreeSet::new();
        let mut output = String::new();
        for (i, line) in value.lines().enumerate() {
            let word = line.trim();
            if word.is_empty() {
                continue;
            }
            if word.chars().any(|c| c.is_control() || c.is_whitespace()) {
                let n = i + 1;
                return Err(io::Error::other(ui_format!(
                    "Строка {n} должна содержать одно слово",
                    "Line {n} must contain one word"
                )));
            }
            if unique.insert(word) {
                output.push_str(word);
                output.push('\n');
            }
        }
        if output.len() > 4 * 1024 * 1024 {
            return Err(io::Error::other(tr(
                "Словарь заполнен",
                "Dictionary is full",
            )));
        }
        if read(&self.path)? != self.original {
            return Err(io::Error::other(tr(
                "Словарь изменён на диске. Откройте его заново.",
                "Dictionary changed on disk. Reopen it before saving.",
            )));
        }
        if output == self.original {
            return Ok(());
        }
        check_drafts(tabs, &self.path)?;
        if !self.project
            && let Some(parent) = self.path.parent()
        {
            fs::create_dir_all(parent)?;
        }
        files::write_atomic(&self.path, output.as_bytes())
    }
    pub fn view(&self) -> iced::Element<'_, Event> {
        use super::session::Action;
        use iced::{
            Length,
            widget::{button, center, column, container, row, text, text_editor},
        };
        let mut form = column![
            text(if self.project {
                tr("Словарь проекта", "Project dictionary")
            } else {
                tr("Личный словарь", "Personal dictionary")
            })
            .size(22),
            text(self.path.display().to_string()).size(13),
            text(tr(
                "Одно слово в строке. Регистр учитывается. При сохранении повторы удаляются.",
                "One word per line. Case matters. Saving removes duplicates."
            ))
            .size(14),
            text_editor(&self.content)
                .height(Length::Fill)
                .on_action(|a| Event::Preferences(Action::EditTerms(a))),
        ]
        .spacing(12);
        if let Some(e) = &self.error {
            form = form.push(text(e).size(14));
        }
        form = form.push(
            row![
                button(tr("Сохранить словарь", "Save dictionary"))
                    .on_press(Event::Preferences(Action::SaveTerms)),
                button(tr("Отмена", "Cancel"))
                    .style(button::secondary)
                    .on_press(Event::Preferences(Action::CloseTerms))
            ]
            .spacing(10),
        );
        center(
            container(form)
                .max_width(660)
                .max_height(620)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(24)
                .style(container::rounded_box),
        )
        .into()
    }
}
fn check_drafts(tabs: &[crate::App], path: &Path) -> io::Result<()> {
    if tabs.iter().any(|t| {
        t.file.dirty
            && t.file
                .path
                .as_ref()
                .is_some_and(|p| files::same_file(p, path))
    }) {
        return Err(io::Error::other(tr(
            "Сначала сохраните правки словаря",
            "Save the dictionary edits first",
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn term_editor_only_writes_on_save_and_preserves_external_changes() {
        use iced::widget::text_editor::Content;
        let dir = tempfile::tempdir().unwrap();
        for project in [false, true] {
            let path = dir.path().join(if project { PROJECT } else { PERSONAL });
            let mut editor = Editor::open(path.clone(), project).unwrap();
            assert!(!path.exists());
            editor.content = Content::with_text("two words");
            assert!(editor.save(&[]).is_err());
            assert!(!path.exists());
            editor.content = Content::with_text("Adoctra\n\nТермин\nAdoctra");
            editor.save(&[]).unwrap();
            assert_eq!(read(&path).unwrap(), "Adoctra\nТермин\n");
            let mut editor = Editor::open(path.clone(), project).unwrap();
            editor.content = Content::with_text("Термин");
            editor.save(&[]).unwrap();
            assert_eq!(read(&path).unwrap(), "Термин\n");
            fs::write(&path, "Other").unwrap();
            assert!(editor.save(&[]).is_err());
            assert_eq!(read(&path).unwrap(), "Other");
        }
    }

    #[test]
    fn explicit_add_preserves_existing_terms_and_project_scope() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("book");
        fs::create_dir(&root).unwrap();
        let mut w = Workspace::empty(true, false);
        w.state_path = Some(dir.path().join("session.json"));
        w.project.root = Some(root.clone());
        w.reload_terms();
        let project = root.join(PROJECT);
        assert!(!project.exists());
        fs::write(&project, "Термин").unwrap();
        add(&project, "Projectword").unwrap();
        add(&project, "Термин").unwrap();
        assert_eq!(read(&project).unwrap(), "Термин\nProjectword\n");
        add(&dir.path().join(PERSONAL), "Personalword").unwrap();
        w.reload_terms();
        assert!(w.lists.personal.contains("Personalword"));
        assert!(!w.lists.personal.contains("Projectword"));
        assert!(
            w.lists
                .for_file(Some(&root.join("chapter.adoc")))
                .unwrap()
                .contains("Projectword")
        );
        assert!(
            w.lists
                .for_file(Some(&dir.path().join("other.adoc")))
                .is_none()
        );
        assert!(w.lists.for_file(None).is_none());
    }
}
