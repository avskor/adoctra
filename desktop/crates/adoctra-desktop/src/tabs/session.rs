//! Persist file locations and view settings, never editor buffers, grants or
//! tool commands. A restored document goes through the normal file reader.
use super::{Event, Workspace};
use crate::{
    App,
    document::Input,
    files::{self, File},
};
use iced::{
    Element, Length, Task,
    widget::{button, center, checkbox, column, container, row, scrollable, text},
};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

pub(super) fn location() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::home_dir().map(|p| p.join("Library/Application Support"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".config")));
    Some(base?.join("adoctra").join("session.json"))
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct View {
    numbers: bool,
    zoom: i8,
}

impl View {
    pub(super) fn of(tab: &App) -> Self {
        tab.document
            .as_ref()
            .map(|doc| Self {
                numbers: doc.numbers,
                zoom: doc.zoom(),
            })
            .unwrap_or_default()
    }

    pub(super) fn apply(self, tab: &mut App) {
        if let Some(doc) = &mut tab.document {
            doc.set_view(self.numbers, self.zoom);
            tab.render_document();
            tab.send_viewport();
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    pub restore: bool,
    pub backups: bool,
    pub english_templates: bool,
    pub view: View,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            restore: true,
            backups: true,
            english_templates: false,
            view: View::default(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Tab {
    path: PathBuf,
    line: usize,
    column: usize,
    view: View,
}

#[derive(Serialize, Deserialize)]
struct Session {
    tabs: Vec<Tab>,
    active: Option<PathBuf>,
    project: Option<PathBuf>,
    #[serde(default)]
    expanded: std::collections::BTreeSet<PathBuf>,
    sidebar: bool,
    files_visible: bool,
}

#[derive(Serialize, Deserialize)]
struct State {
    settings: Settings,
    session: Option<Session>,
}

impl Workspace {
    pub(super) fn load_session(&mut self, restore: bool) -> Vec<Task<Event>> {
        let mut tasks = Vec::new();
        let Some(path) = self.state_path.as_ref() else {
            return tasks;
        };
        let Ok(bytes) = fs::read(path) else {
            return tasks;
        };
        let Ok(state) = serde_json::from_slice::<State>(&bytes) else {
            eprintln!("Не удалось прочитать настройки {}", path.display());
            return tasks;
        };
        self.settings = state.settings;
        self.settings.view.zoom = self.settings.view.zoom.clamp(-4, 16);
        let Some(session) = state.session.filter(|_| restore && self.settings.restore) else {
            return tasks;
        };
        if let Some(root) = session.project.filter(|p| p.is_absolute() && p.is_dir()) {
            tasks.push(self.set_folder(Some(root.clone())));
            self.project.expanded = session
                .expanded
                .into_iter()
                .filter(|p| p.starts_with(&root))
                .collect();
        }
        self.sidebar = session.sidebar;
        self.files_visible = session.files_visible && self.project.root.is_some();
        for saved in session.tabs {
            if !saved.path.is_absolute()
                || !saved.path.is_file()
                || self.index_of_path(&saved.path).is_some()
            {
                continue;
            }
            let Ok(file) = File::read(saved.path) else {
                continue;
            };
            tasks.push(self.add(file));
            let tab = &mut self.tabs[self.active];
            if let Some(doc) = &mut tab.document {
                doc.set_view(saved.view.numbers, saved.view.zoom);
                let last = doc.last_line();
                doc.update(
                    Input::GoTo(saved.line.min(last), saved.column),
                    &tab.text,
                    &tab.analysis,
                );
                tab.follow_cursor();
                tab.render_document();
            }
        }
        self.active = session
            .active
            .as_deref()
            .and_then(|path| self.index_of_path(path))
            .unwrap_or(0);
        tasks
    }

    pub(super) fn save_session(&self, active: u64) -> io::Result<()> {
        let Some(path) = &self.state_path else {
            return Ok(());
        };
        let session = self.settings.restore.then(|| Session {
            active: self
                .tabs
                .iter()
                .find(|t| t.id == active)
                .and_then(|t| t.file.path.clone())
                .filter(|p| p.to_str().is_some()),
            tabs: self
                .tabs
                .iter()
                .filter_map(|tab| {
                    let path = tab.file.path.clone()?;
                    path.to_str()?;
                    let (line, column) = tab.document.as_ref()?.char_position();
                    Some(Tab {
                        path,
                        line,
                        column,
                        view: View::of(tab),
                    })
                })
                .collect(),
            expanded: self
                .project
                .expanded
                .iter()
                .filter(|p| p.to_str().is_some())
                .cloned()
                .collect(),
            project: self.project.root.clone().filter(|p| p.to_str().is_some()),
            sidebar: self.sidebar,
            files_visible: self.files_visible,
        });
        let bytes = serde_json::to_vec_pretty(&State {
            settings: self.settings,
            session,
        })?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        files::write_atomic(path, &bytes)
    }

    pub(super) fn preferences(&mut self, action: Action) {
        let Some(dialog) = self.preferences.as_mut() else {
            return;
        };
        match action {
            Action::EnglishTemplates(value) => dialog.settings.english_templates = value,
            Action::Backups(value) => dialog.settings.backups = value,
            Action::Restore(value) => dialog.settings.restore = value,
            Action::Numbers(value) => dialog.settings.view.numbers = value,
            Action::Zoom(delta) => {
                dialog.settings.view.zoom = if delta == 0 {
                    0
                } else {
                    (dialog.settings.view.zoom + delta).clamp(-4, 16)
                }
            }
            Action::Cancel => self.preferences = None,
            Action::Apply => {
                let settings = dialog.settings;
                let old = self.settings;
                self.settings = settings;
                for tab in &mut self.tabs {
                    if !settings.backups {
                        tab.backup.clear();
                    }
                    let mut view = View::of(tab);
                    if old.view.zoom != settings.view.zoom {
                        view.zoom = settings.view.zoom;
                    }
                    if old.view.numbers != settings.view.numbers {
                        view.numbers = settings.view.numbers;
                    }
                    if let Some(doc) = &mut tab.document {
                        doc.set_template_language(settings.english_templates);
                    }
                    view.apply(tab);
                }
                self.preferences = None;
                if let Err(e) = self.save_session(self.current().id) {
                    self.tabs[self.active].file.error =
                        Some(format!("Не удалось сохранить настройки. {e}"));
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    Restore(bool),
    Backups(bool),
    EnglishTemplates(bool),
    Numbers(bool),
    Zoom(i8),
    Apply,
    Cancel,
}

pub(super) struct Dialog {
    pub settings: Settings,
}

impl Dialog {
    pub fn view(&self) -> Element<'_, Event> {
        use Action::*;
        let s = self.settings;
        let zoom = |delta| Event::Preferences(Zoom(delta));
        let form = column![
            text("Настройки редактора").size(23),
            checkbox(s.restore)
                .label("Восстанавливать вкладки и папку проекта при запуске")
                .on_toggle(|v| Event::Preferences(Restore(v))),
            text("При запуске без аргументов откроются файлы последней сессии. Несохранённые правки в сессию не записываются.").size(14),
            checkbox(s.backups).label("Создавать аварийные копии каждые 2 секунды")
                .on_toggle(|v| Event::Preferences(Backups(v))),
            text("Копии хранятся локально до сохранения или отказа от правок. Отключение удалит копии открытых вкладок.").size(14),
            text("Вид по умолчанию").size(18),
            checkbox(s.english_templates)
                .label("Подсказки, команды «/» и шаблоны на английском")
                .on_toggle(|v| Event::Preferences(EnglishTemplates(v))),
            checkbox(s.view.numbers)
                .label("Показывать номера строк")
                .on_toggle(|v| Event::Preferences(Numbers(v))),
            row![
                text("Масштаб текста"),
                button("−").style(button::secondary).on_press(zoom(-1)),
                text(format!("{} %", crate::document::Document::zoom_percent(s.view.zoom))),
                button("+").style(button::secondary).on_press(zoom(1)),
                button("Сбросить").style(button::text).on_press(zoom(0))
            ]
            .align_y(iced::Alignment::Center)
            .spacing(12),
            text("Изменения применяются к открытым и новым вкладкам. Для отдельной вкладки используйте меню «Вид».").size(14),
            row![
                button("Применить").on_press(Event::Preferences(Apply)),
                button("Отмена").style(button::secondary).on_press(Event::Preferences(Cancel))
            ]
            .spacing(10)
        ]
        .spacing(16);
        center(
            scrollable(
                container(
                    container(form)
                        .width(Length::Fill)
                        .max_width(640)
                        .padding(26)
                        .style(container::rounded_box),
                )
                .center_x(Length::Fill),
            )
            .height(Length::Fixed(520.)),
        )
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, files::Command, menu};

    fn workspace(dir: &tempfile::TempDir) -> Workspace {
        let mut w = Workspace::empty(true, false);
        w.state_path = Some(dir.path().join("config/session.json"));
        w
    }

    fn open(w: &mut Workspace, dir: &tempfile::TempDir, name: &str) {
        let path = dir.path().join(name);
        fs::write(&path, "Первая\nПривет 🌎!\nПоследняя").unwrap();
        let _ = w.open(path);
    }

    fn edit(w: &mut Workspace, input: Input) {
        let _ = w.update(Event::Tab(w.current().id, Message::Document(input)));
    }

    #[test]
    fn restores_project_order_carets_and_active_tab_without_grants() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let _ = w.set_folder(Some(dir.path().to_owned()));
        let folder = dir.path().join("Главы");
        fs::create_dir(&folder).unwrap();
        let _ = w
            .project
            .update(crate::project::Command::Toggle(folder.clone()));
        open(&mut w, &dir, "один.adoc");
        edit(&mut w, Input::GoTo(1, 8));
        edit(&mut w, Input::Numbers);
        edit(&mut w, Input::Zoom(2));
        w.tabs[0].diagrams = Some(Default::default());
        open(&mut w, &dir, "two.adoc");
        let _ = w.add(File::default());
        let _ = w.update(Event::Select(0));
        let _ = w.update(Event::Quit);
        let mut restored = workspace(&dir);
        let _ = restored.load_session(true);
        assert!(restored.sidebar && restored.files_visible);
        assert!(restored.project.expanded.contains(&folder));
        assert_eq!(restored.project.root.as_deref(), Some(dir.path()));
        assert_eq!(restored.tabs.len(), 2);
        assert_eq!(restored.active, 0);
        assert_eq!(restored.current().file.name(), "один.adoc");
        assert_eq!(restored.tabs[1].file.name(), "two.adoc");
        assert!(restored.current().diagrams.is_none());
        let doc = restored.current().document.as_ref().unwrap();
        assert_eq!(doc.char_position(), (1, 8));
        assert!(doc.numbers);
        assert_eq!(doc.zoom(), 2);
        assert!(!restored.current().file.dirty);
    }

    #[test]
    fn cancelled_exit_does_not_replace_state_and_discard_does_not_leak_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "a.adoc");
        edit(&mut w, Input::Insert("secret".into()));
        open(&mut w, &dir, "b.adoc");
        let _ = w.update(Event::Quit);
        let _ = w.file_command(Command::Cancel);
        assert!(!w.state_path.as_ref().unwrap().exists());
        let _ = w.update(Event::Select(1));
        let _ = w.update(Event::Quit);
        assert_eq!(w.active, 0);
        let _ = w.file_command(Command::Discard);
        let json = fs::read_to_string(w.state_path.unwrap()).unwrap();
        assert!(!json.contains("secret"));
        let mut restored = workspace(&dir);
        let _ = restored.load_session(true);
        assert_eq!(restored.active, 1);
        assert!(!restored.tabs[0].text.contains("secret"));
    }

    #[test]
    fn missing_files_and_shorter_lines_are_safe() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "gone.adoc");
        open(&mut w, &dir, "changed.adoc");
        edit(&mut w, Input::GoTo(2, 7));
        let _ = w.update(Event::Quit);
        fs::remove_file(dir.path().join("gone.adoc")).unwrap();
        fs::write(dir.path().join("changed.adoc"), "ёж").unwrap();
        let mut restored = workspace(&dir);
        let _ = restored.load_session(true);
        assert_eq!(restored.tabs.len(), 1);
        assert_eq!(
            restored
                .current()
                .document
                .as_ref()
                .unwrap()
                .char_position(),
            (0, 2)
        );
        fs::write(restored.state_path.unwrap(), b"invalid").unwrap();
        let mut empty = workspace(&dir);
        assert!(empty.load_session(true).is_empty());
    }

    #[test]
    fn preferences_apply_to_new_documents_and_can_forget_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "one.adoc");
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        for action in [
            Action::Numbers(true),
            Action::EnglishTemplates(true),
            Action::Zoom(1),
            Action::Apply,
        ] {
            let _ = w.update(Event::Preferences(action));
        }
        assert!(w.current().document.as_ref().unwrap().english_templates);
        let mut explicit = workspace(&dir);
        assert!(explicit.load_session(false).is_empty());
        let _ = explicit.add(File::default());
        assert!(explicit.current().document.as_ref().unwrap().numbers);
        assert!(
            explicit
                .current()
                .document
                .as_ref()
                .unwrap()
                .english_templates
        );
        assert_eq!(explicit.current().document.as_ref().unwrap().zoom(), 1);
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let _ = w.update(Event::Preferences(Action::Restore(false)));
        let _ = w.update(Event::Preferences(Action::Apply));
        let _ = w.update(Event::Quit);
        assert!(
            !fs::read_to_string(w.state_path.unwrap())
                .unwrap()
                .contains("one.adoc")
        );
        let mut restored = workspace(&dir);
        assert!(restored.load_session(true).is_empty());
        assert!(!restored.settings.restore);
    }
}
