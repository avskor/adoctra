//! Persist file locations and view settings, never editor buffers, tab grants or
//! tool commands. A restored document goes through the normal file reader.
use super::{
    Event, Workspace,
    dictionaries::{self, Package},
};
use crate::i18n::{self, Language, tr};
use crate::typography::{Face, TextStyle};
use crate::{
    App,
    document::Input,
    files::{self, File},
};
use iced::{
    Element, Length, Task,
    widget::{button, center, checkbox, column, container, row, scrollable, text, text_input},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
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
    whitespace: bool,
    zoom: i8,
}

impl View {
    pub(super) fn of(tab: &App) -> Self {
        tab.document
            .as_ref()
            .map(|doc| Self {
                numbers: doc.numbers,
                whitespace: doc.whitespace,
                zoom: doc.zoom(),
            })
            .unwrap_or_default()
    }

    pub(super) fn apply(self, tab: &mut App) {
        if let Some(doc) = &mut tab.document {
            doc.whitespace = self.whitespace;
            doc.set_view(self.numbers, self.zoom);
            tab.render_document();
            tab.send_viewport();
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    pub preview: super::windows::Preferences,
    pub restore: bool,
    pub history: bool,
    pub backups: bool,
    pub dark: bool,
    pub source_style: TextStyle,
    pub preview_style: TextStyle,
    pub language: Language,
    // Preserve the explicit choice made in earlier versions. None follows the UI.
    pub english_templates: Option<bool>,
    pub view: View,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            preview: Default::default(),
            restore: true,
            history: true,
            backups: true,
            dark: false,
            source_style: TextStyle::SOURCE,
            preview_style: TextStyle::PREVIEW,
            language: Language::System,
            english_templates: None,
            view: View::default(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Tab {
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    bookmarks: std::collections::BTreeSet<usize>,
    path: PathBuf,
    line: usize,
    column: usize,
    view: View,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Session {
    tabs: Vec<Tab>,
    active: Option<PathBuf>,
    project: Option<PathBuf>,
    #[serde(default)]
    main: Option<PathBuf>,
    #[serde(default)]
    expanded: std::collections::BTreeSet<PathBuf>,
    sidebar: bool,
    files_visible: bool,
    #[serde(default)]
    antora_visible: bool,
}

#[derive(Serialize, Deserialize)]
struct State {
    #[serde(default)]
    diagrams: super::diagram::Preferences,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    snippets: Vec<(String, String)>,
    #[serde(default)]
    spelling: crate::spelling::Config,
    #[serde(default)]
    exports: crate::export::Preferences,
    settings: Settings,
    session: Option<Session>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    projects: Vec<Session>,
}

impl Workspace {
    pub(super) fn load_session(&mut self, restore: bool) -> Vec<Task<Event>> {
        let tasks = Vec::new();
        let Some(path) = self.state_path.as_ref() else {
            return tasks;
        };
        self.history = super::History::load(path);
        let Ok(bytes) = fs::read(path) else {
            return tasks;
        };
        let Ok(state) = serde_json::from_slice::<State>(&bytes) else {
            eprintln!(
                "{}",
                ui_format!(
                    "Не удалось прочитать настройки {}",
                    "Could not read settings from {}",
                    path.display()
                )
            );
            return tasks;
        };
        self.spelling = crate::spelling::Checker::new(state.spelling);
        self.export_preferences = state.exports;
        self.snippets = Arc::new(state.snippets);
        self.diagram_preferences = state.diagrams.validated();
        self.settings = state.settings;
        self.settings.source_style = self.settings.source_style.normalized();
        self.settings.preview_style = self.settings.preview_style.normalized();
        if !self.settings.history {
            self.history = Default::default();
        }
        self.settings.language.apply();
        crate::appearance::apply(self.settings.dark);
        self.settings.view.zoom = self.settings.view.zoom.clamp(-4, 16);
        if !self.settings.restore {
            return tasks;
        }
        self.project_sessions = state.projects;
        let Some(session) = state.session else {
            return tasks;
        };
        if !restore {
            self.archive(session);
            return tasks;
        }
        self.restore_session(session)
    }

    fn archive(&mut self, mut session: Session) {
        let Some(root) = &session.project else { return };
        session.tabs.retain(|t| t.path.starts_with(root));
        if !session.active.as_ref().is_some_and(|p| p.starts_with(root)) {
            session.active = session.tabs.first().map(|t| t.path.clone());
        }
        self.project_sessions
            .retain(|s| s.project != session.project);
        self.project_sessions.push(session);
    }

    pub(super) fn switch_project(&mut self, root: Option<PathBuf>) -> Task<Event> {
        let mut tasks = Vec::new();
        let had_tabs = !self.tabs.is_empty();
        let switching = self.project.root != root;
        if switching {
            self.book_tree = false;
            self.antora.visible = false;
        }
        if switching
            && self.settings.restore
            && !self.tabs.is_empty()
            && let Some(previous) = self.project.root.clone()
        {
            self.archive(self.snapshot(self.current().id));
            // Keep unsaved work, external files and unrelated tabs alive.
            if root.is_some() {
                for i in (0..self.tabs.len()).rev() {
                    let f = &self.tabs[i].file;
                    if !f.dirty
                        && f.external.is_none()
                        && f.path.as_ref().is_some_and(|p| p.starts_with(&previous))
                    {
                        self.tab_history.forget(self.tabs[i].id);
                        self.tabs.remove(i).backup.clear();
                        if i < self.active {
                            self.active -= 1;
                        }
                    }
                }
                self.active = self.active.min(self.tabs.len().saturating_sub(1));
            }
        }
        if switching
            && self.settings.restore
            && let Some(folder) = root.as_ref()
            && let Some(i) = self.project_sessions.iter().position(|s| s.project == root)
        {
            let mut session = self.project_sessions.remove(i);

            session
                .tabs
                .retain(|t| super::manage::check_entry(folder, &t.path, false).is_ok());
            tasks.extend(self.restore_session(session));
        } else {
            self.files_visible = root.is_some();
            self.sidebar |= self.files_visible;
            tasks.push(self.project.set_root(root));
            self.read_config();
        }
        if switching {
            tasks.push(self.sync_diagrams());
        }
        if self.tabs.is_empty() && had_tabs {
            tasks.push(self.add(File::default()));
        }
        if !self.tabs.is_empty() {
            self.resize_current();
        }
        Task::batch(tasks)
    }

    fn restore_session(&mut self, session: Session) -> Vec<Task<Event>> {
        let mut tasks = Vec::new();
        if let Some(root) = session.project.filter(|p| p.is_absolute() && p.is_dir()) {
            let expanded = session
                .expanded
                .into_iter()
                .filter(|p| p.starts_with(&root))
                .collect();
            let main = session.main.filter(|p| {
                super::project_search::document(p)
                    && super::manage::check_entry(&root, p, false).is_ok()
            });
            tasks.push(self.project.restore(Some(root.clone()), expanded));
            self.read_config();
            if !self.config.configured(&root) {
                self.project.main = main;
            }
        }
        self.sidebar = session.sidebar;
        self.files_visible = session.files_visible && self.project.root.is_some();
        self.antora.visible = self.files_visible && session.antora_visible;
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
                doc.whitespace = saved.view.whitespace;
                doc.set_view(saved.view.numbers, saved.view.zoom);
                let last = doc.last_line();
                doc.bookmarks = saved.bookmarks.into_iter().filter(|&n| n <= last).collect();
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
            .unwrap_or(self.active);
        tasks
    }

    fn snapshot(&self, active: u64) -> Session {
        Session {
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
                        bookmarks: tab.document.as_ref()?.bookmarks.clone(),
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
            main: self.project.main.clone().filter(|p| {
                self.project
                    .root
                    .as_ref()
                    .is_some_and(|r| !self.config.configured(r))
                    && p.to_str().is_some()
            }),
            sidebar: self.sidebar,
            files_visible: self.files_visible,
            antora_visible: self.antora.visible,
        }
    }

    pub(super) fn save_session(&self, active: u64) -> io::Result<()> {
        let Some(path) = &self.state_path else {
            return Ok(());
        };
        let session = self.settings.restore.then(|| self.snapshot(active));
        let bytes = serde_json::to_vec_pretty(&State {
            diagrams: self.diagram_preferences.clone(),
            snippets: self.snippets.as_ref().clone(),
            spelling: self.spelling.config.clone(),
            exports: self.export_preferences.clone(),
            settings: self.settings,
            projects: self.project_sessions.clone(),
            session,
        })?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        files::write_atomic(path, &bytes)
    }

    pub(super) fn preferences(&mut self, action: Action) -> Task<Event> {
        let Some(dialog) = self.preferences.as_mut() else {
            return Task::none();
        };
        match action {
            Action::AddSnippet => dialog
                .snippets
                .push((String::new(), iced::widget::text_editor::Content::new())),
            Action::DeleteSnippet(i) => {
                if i < dialog.snippets.len() {
                    dialog.snippets.remove(i);
                }
            }
            Action::SnippetName(i, name) => {
                if let Some(row) = dialog.snippets.get_mut(i) {
                    row.0 = name;
                }
            }
            Action::SnippetBody(i, edit) => {
                if let Some(row) = dialog.snippets.get_mut(i) {
                    row.1.perform(edit);
                }
            }
            Action::OpenTerms(project) => {
                let path = if project {
                    self.project
                        .root
                        .as_ref()
                        .map(|p| p.join(super::terms::PROJECT))
                } else {
                    self.state_path
                        .as_ref()
                        .map(|p| p.with_file_name(super::terms::PERSONAL))
                };
                let Some(path) = path else {
                    return Task::none();
                };
                match super::terms::Editor::open(path, project) {
                    Ok(editor) => {
                        dialog.spell_error = None;
                        dialog.terms = Some(editor);
                    }
                    Err(e) => dialog.spell_error = Some(e.to_string()),
                }
            }
            Action::EditTerms(action) => {
                if let Some(editor) = &mut dialog.terms {
                    editor.content.perform(action);
                    editor.error = None;
                }
            }
            Action::CloseTerms => dialog.terms = None,
            Action::SaveTerms => {
                if let Some(editor) = &mut dialog.terms {
                    match editor.save(&self.tabs) {
                        Ok(()) => {
                            dialog.terms = None;
                            self.reload_terms();
                        }
                        Err(e) => editor.error = Some(e.to_string()),
                    }
                }
            }
            Action::Catalog => {
                dialog.catalog = !dialog.catalog;
                if dialog.catalog && dialog.browser.packages.is_empty() {
                    dialog.browser.scan();
                    dialog.browser.packages =
                        Arc::new(dictionaries::load(dialog.browser.dir.as_deref()));
                }
            }
            Action::ToggleDelete(path) => {
                if !dialog.spelling.0.iter().any(|e| e.path == path)
                    && let Some(v) = dialog.browser.versions.iter_mut().find(|v| v.path == path)
                {
                    v.delete = !v.delete;
                }
            }
            Action::Search(query) => {
                dialog.browser.query = query;
                dialog.browser.page = 0;
            }
            Action::Page(page) => dialog.browser.page = page,
            Action::Refresh => {
                if dialog.installing.is_some() {
                    return Task::none();
                }
                let Some(dir) = dialog.browser.dir.clone() else {
                    dialog.spell_error =
                        Some(tr("Профиль недоступен", "Profile unavailable").into());
                    return Task::none();
                };
                let request = Arc::new(());
                dialog.installing = Some(request.clone());
                dialog.browser.refreshing = true;
                dialog.browser.updated = false;
                dialog.spell_error = None;
                return Task::perform(
                    async move {
                        blocking::unblock(move || dictionaries::refresh(&dir).map(Arc::new)).await
                    },
                    move |result| Event::Preferences(Action::Refreshed(request.clone(), result)),
                );
            }
            Action::Refreshed(request, result) => {
                if dialog
                    .installing
                    .as_ref()
                    .is_some_and(|id| Arc::ptr_eq(id, &request))
                {
                    dialog.installing = None;
                    dialog.browser.refreshing = false;
                    match result {
                        Ok(items) => {
                            dialog.browser.packages = items;
                            dialog.browser.scan();
                            dialog.browser.page = 0;
                            dialog.browser.updated = true;
                        }
                        Err(e) => {
                            dialog.spell_error = Some(ui_format!(
                                "Не удалось обновить каталог. {e}",
                                "Catalog update failed. {e}"
                            ))
                        }
                    }
                }
            }
            Action::MoveDictionary(i, j) => {
                if i < dialog.spelling.0.len() && j < dialog.spelling.0.len() {
                    dialog.spelling.0.swap(i, j);
                }
            }
            Action::Install(i) => {
                let Some(pkg) = dialog.browser.packages.get(i).cloned() else {
                    return Task::none();
                };
                if dialog.installing.is_some() {
                    return Task::none();
                }
                let Some(state) = &self.state_path else {
                    dialog.spell_error =
                        Some(tr("Профиль недоступен", "Profile unavailable").into());
                    return Task::none();
                };
                let dir = state.with_file_name("dictionaries");
                let request = Arc::new(());
                dialog.installing = Some(request.clone());
                dialog.spell_error = None;
                return Task::perform(
                    blocking::unblock(move || pkg.install(&dir)),
                    move |result| Event::Preferences(Action::Installed(request.clone(), result)),
                );
            }
            Action::Installed(request, result) => {
                if dialog
                    .installing
                    .as_ref()
                    .is_some_and(|id| Arc::ptr_eq(id, &request))
                {
                    dialog.installing = None;
                    dialog.spell_error = result
                        .and_then(|path| dialog.browser.connect(path, &mut dialog.spelling))
                        .err();
                }
            }
            Action::Apply if dialog.installing.is_some() => return Task::none(),
            Action::AddDictionary => {
                let picker = rfd::AsyncFileDialog::new()
                    .set_title(tr("Словари Hunspell", "Hunspell dictionaries"))
                    .add_filter("Hunspell", &["dic"]);
                return self.native(
                    move |win| Task::future(picker.set_parent(win).pick_files()),
                    |files| {
                        Event::Preferences(Action::Dictionaries(
                            files.into_iter().map(|f| f.path().to_owned()).collect(),
                        ))
                    },
                );
            }
            Action::Dictionaries(paths) => {
                dialog.spell_error = None;
                for path in paths {
                    if let Err(e) = dialog.spelling.add(path) {
                        dialog.spell_error = Some(e);
                    }
                }
            }
            Action::Dictionary(i, enabled) => {
                if let Some(entry) = dialog.spelling.0.get_mut(i) {
                    entry.enabled = enabled;
                }
            }
            Action::RemoveDictionary(i) => {
                if i < dialog.spelling.0.len() {
                    dialog.spelling.0.remove(i);
                }
            }
            Action::SourceStyle(style) => dialog.settings.source_style = style.normalized(),
            Action::PreviewStyle(style) => dialog.settings.preview_style = style.normalized(),
            Action::ResetFonts => {
                dialog.settings.source_style = TextStyle::SOURCE;
                dialog.settings.preview_style = TextStyle::PREVIEW;
            }
            Action::InterfaceLanguage(language) => dialog.settings.language = language,
            Action::EnglishTemplates(value) => dialog.settings.english_templates = value,
            Action::Dark(value) => dialog.settings.dark = value,
            Action::Backups(value) => dialog.settings.backups = value,
            Action::History(value) => dialog.settings.history = value,
            Action::Restore(value) => dialog.settings.restore = value,
            Action::Whitespace(value) => dialog.settings.view.whitespace = value,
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
                if !dialog.valid_snippets() {
                    return Task::none();
                }
                self.snippets = Arc::new(
                    dialog
                        .snippets
                        .iter()
                        .map(|(name, body)| (name.clone(), body.text().replace("\r\n", "\n")))
                        .collect(),
                );
                let removals = dialog
                    .browser
                    .versions
                    .iter()
                    .filter(|v| v.delete && !dialog.spelling.0.iter().any(|e| e.path == v.path))
                    .cloned()
                    .collect::<Vec<_>>();
                let reload = dialog.spelling != self.spelling.config || self.spelling.failed();
                if reload {
                    self.spelling = crate::spelling::Checker::new(dialog.spelling.clone());
                }
                let settings = dialog.settings;
                let old = self.settings;
                self.settings = settings;
                if !settings.restore {
                    self.project_sessions.clear();
                }
                if old.history && !settings.history {
                    self.history.clear(super::Kind::Document);
                    self.history.clear(super::Kind::Project);
                }
                settings.language.apply();
                crate::appearance::apply(settings.dark);
                for tab in &mut self.tabs {
                    if !settings.backups {
                        tab.backup.clear();
                    }
                    tab.preview_style = settings.preview_style;
                    let mut view = View::of(tab);
                    if old.view.zoom != settings.view.zoom {
                        view.zoom = settings.view.zoom;
                    }
                    if old.view.whitespace != settings.view.whitespace {
                        view.whitespace = settings.view.whitespace;
                    }
                    if old.view.numbers != settings.view.numbers {
                        view.numbers = settings.view.numbers;
                    }
                    if let Some(doc) = &mut tab.document {
                        doc.set_source_style(settings.source_style);
                        doc.set_snippets(self.snippets.clone());
                        doc.set_template_language(
                            settings.english_templates.unwrap_or_else(i18n::english),
                        );
                    }
                    view.apply(tab);
                }
                self.preferences = None;
                if let Err(e) = self.save_session(self.current().id) {
                    self.tabs[self.active].file.error = Some(ui_format!(
                        "Не удалось сохранить настройки. {e}",
                        "Could not save settings. {e}"
                    ));
                } else {
                    for version in removals {
                        if let Err(e) = version.uninstall() {
                            let name = version.code;
                            self.tabs[self.active].file.error = Some(ui_format!(
                                "Не удалось удалить словарь {name}. {e}",
                                "Could not remove dictionary {name}. {e}"
                            ));
                        }
                    }
                }
                if reload || settings.language != old.language && self.spelling.enabled() {
                    return Task::batch(self.tabs.iter_mut().map(|tab| {
                        let terms = std::mem::take(&mut tab.spelling.terms);
                        tab.spelling = self.spelling.clone();
                        tab.spelling.terms = terms;
                        super::route(tab.id, tab.refresh_preview(true))
                    }));
                }
            }
        }
        Task::none()
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    AddSnippet,
    DeleteSnippet(usize),
    SnippetName(usize, String),
    SnippetBody(usize, iced::widget::text_editor::Action),
    OpenTerms(bool),
    EditTerms(iced::widget::text_editor::Action),
    CloseTerms,
    SaveTerms,
    Catalog,
    Search(String),
    ToggleDelete(PathBuf),
    Page(usize),
    Refresh,
    Refreshed(Arc<()>, Result<Arc<Vec<Package>>, String>),
    Install(usize),
    Installed(Arc<()>, Result<PathBuf, String>),
    MoveDictionary(usize, usize),
    AddDictionary,
    Dictionaries(Vec<PathBuf>),
    Dictionary(usize, bool),
    RemoveDictionary(usize),
    Restore(bool),
    History(bool),
    Backups(bool),
    Dark(bool),
    SourceStyle(TextStyle),
    PreviewStyle(TextStyle),
    ResetFonts,
    InterfaceLanguage(Language),
    EnglishTemplates(Option<bool>),
    Numbers(bool),
    Whitespace(bool),
    Zoom(i8),
    Apply,
    Cancel,
}

pub(super) struct Dialog {
    pub snippets: Vec<(String, iced::widget::text_editor::Content)>,
    pub settings: Settings,
    pub spelling: crate::spelling::Config,
    pub terms: Option<super::terms::Editor>,
    pub project: bool,
    pub catalog: bool,
    pub browser: Browser,
    pub installing: Option<Arc<()>>,
    pub spell_error: Option<String>,
}

#[derive(Default)]
pub(super) struct Browser {
    dir: Option<PathBuf>,
    packages: Arc<Vec<Package>>,
    versions: Vec<dictionaries::Version>,
    query: String,
    page: usize,
    refreshing: bool,
    updated: bool,
}
impl Browser {
    pub fn new(state: Option<&std::path::Path>) -> Self {
        Self {
            dir: state.map(|p| p.with_file_name("dictionaries")),
            ..Default::default()
        }
    }
    fn scan(&mut self) {
        if let Some(dir) = &self.dir {
            let mut list = dictionaries::versions(dir);
            for version in &mut list {
                version.delete = self
                    .versions
                    .iter()
                    .any(|v| v.delete && v.path == version.path);
            }
            self.versions = list;
        }
    }
    fn previous(&self, code: &str, config: &crate::spelling::Config) -> Option<usize> {
        config.0.iter().position(|e| {
            self.versions
                .iter()
                .any(|v| v.code == code && v.path == e.path)
        })
    }
    fn connect(
        &mut self,
        path: PathBuf,
        config: &mut crate::spelling::Config,
    ) -> Result<(), String> {
        if let Some(dir) = &self.dir
            && let Some(pkg) = Arc::make_mut(&mut self.packages)
                .iter_mut()
                .find(|p| p.path(dir) == path)
        {
            pkg.cached = true;
            let code = pkg.code.clone();
            if let Some(i) = self.previous(&code, config)
                && config.0[i].path != path
                && !config.0.iter().any(|e| e.path == path)
            {
                config.0[i].path = path.clone();
            } else {
                config.add(path.clone())?;
            }
            self.scan();
            if let Some(v) = self.versions.iter_mut().find(|v| v.path == path) {
                v.delete = false;
            }
            return Ok(());
        }
        config.add(path)
    }
    fn configured(&self, p: &Package, config: &crate::spelling::Config) -> bool {
        self.dir.as_ref().is_some_and(|d| {
            let path = p.path(d);
            config.0.iter().any(|e| e.path == path)
        })
    }
}
impl Dialog {
    fn valid_snippets(&self) -> bool {
        let mut names = std::collections::HashSet::new();
        self.snippets.iter().all(|(name, body)| {
            !name.is_empty()
                && !name.contains('/')
                && !name.contains(char::is_whitespace)
                && names.insert(name.to_lowercase().replace('ё', "е"))
                && body.lines().any(|line| !line.text.trim().is_empty())
        })
    }

    fn snippet_form(&self) -> Element<'_, Event> {
        use Action::*;
        let mut form = column![
            row![
                text(tr("Пользовательские сниппеты", "Custom snippets")).width(Length::Fill),
                button(tr("Добавить", "Add")).on_press(Event::Preferences(AddSnippet))
            ]
            .align_y(iced::Alignment::Center)
        ]
        .spacing(8);
        if !self.snippets.is_empty() {
            form = form.push(text(tr("Введите /имя в документе и нажмите Enter. Поля вида ${текст} заполняются по Tab.", "Type /name in a document and press Enter. Use Tab to move through ${text} fields.")).size(14));
        }
        for (i, (name, body)) in self.snippets.iter().enumerate() {
            form = form
                .push(
                    row![
                        text("/"),
                        text_input(tr("Имя", "Name"), name)
                            .on_input(move |s| Event::Preferences(SnippetName(i, s))),
                        button(tr("Удалить", "Remove"))
                            .style(button::secondary)
                            .on_press(Event::Preferences(DeleteSnippet(i)))
                    ]
                    .spacing(6)
                    .align_y(iced::Alignment::Center),
                )
                .push(
                    iced::widget::text_editor(body)
                        .height(105)
                        .placeholder(tr("Пример: NOTE: ${текст}", "Example: NOTE: ${text}"))
                        .on_action(move |a| Event::Preferences(SnippetBody(i, a))),
                );
        }
        if !self.valid_snippets() {
            form = form.push(
                text(tr(
                    "Укажите текст и уникальное имя без пробелов и / для каждого сниппета.",
                    "Each snippet needs text and a unique name without spaces or /.",
                ))
                .size(14),
            );
        }
        form.into()
    }

    fn font_row(
        label: &'static str,
        style: TextStyle,
        action: fn(TextStyle) -> Action,
    ) -> Element<'static, Event> {
        use iced::widget::pick_list;
        row![
            text(label).width(Length::Fill),
            pick_list(Face::ALL, Some(style.face), move |face| Event::Preferences(
                action(TextStyle { face, ..style })
            ))
            .text_size(14)
            .width(190),
            pick_list(
                (11..=32).collect::<Vec<_>>(),
                Some(style.size),
                move |size| Event::Preferences(action(TextStyle { size, ..style }))
            )
            .text_size(14)
            .width(64),
            text("px").size(14),
            pick_list(
                (120..=200).step_by(5).collect::<Vec<_>>(),
                Some(style.spacing),
                move |spacing| Event::Preferences(action(TextStyle { spacing, ..style }))
            )
            .text_size(14)
            .width(76),
            text("%").size(14)
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center)
        .into()
    }
    pub fn view(&self) -> Element<'_, Event> {
        use Action::*;
        if let Some(editor) = &self.terms {
            return editor.view();
        }
        let s = self.settings;
        let zoom = |delta| Event::Preferences(Zoom(delta));
        let option = |title: &'static str, selected: bool, action| {
            button(text(title).size(14))
                .style(if selected {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Event::Preferences(action))
        };
        let mut dictionaries=column![
            row![
                text(tr("Проверка орфографии","Spell check")).size(18).width(Length::Fill),
                option(tr("Каталог…","Catalog…"),self.catalog,Catalog),
                button(tr("Из файла…","From file…")).on_press(Event::Preferences(AddDictionary))
            ].spacing(6).align_y(iced::Alignment::Center),
            text(tr("Выберите файлы Hunspell .dic с одноимёнными .aff. Кодировка берётся из SET. Слово проверяется по всем отмеченным словарям.","Select Hunspell .dic files with matching .aff files. SET specifies the encoding. Words are checked against all enabled dictionaries.")).size(14),
        ].spacing(8);
        let idle = self.installing.is_none();
        dictionaries = dictionaries.push(
            row![
                button(tr("Личный словарь…", "Personal dictionary…"))
                    .style(button::secondary)
                    .on_press_maybe(
                        (idle && self.browser.dir.is_some())
                            .then_some(Event::Preferences(OpenTerms(false)))
                    ),
                button(tr("Словарь проекта…", "Project dictionary…"))
                    .style(button::secondary)
                    .on_press_maybe(
                        (idle && self.project).then_some(Event::Preferences(OpenTerms(true)))
                    )
            ]
            .spacing(8),
        );
        if !idle {
            dictionaries = dictionaries.push(text(if self.browser.refreshing {
                tr("Обновление каталога…", "Updating catalog…")
            } else {
                tr("Установка словаря…", "Installing dictionary…")
            }));
        }
        if let Some(e) = &self.spell_error {
            dictionaries = dictionaries.push(text(e).size(14));
        }
        let browser = &self.browser;
        if self.catalog {
            dictionaries = dictionaries.push(
                row![
                    text_input(tr("Язык или код…", "Language or code…"), &browser.query)
                        .on_input(|s| Event::Preferences(Search(s))),
                    button(tr("Обновить каталог", "Update catalog"))
                        .style(button::secondary)
                        .on_press_maybe(idle.then_some(Event::Preferences(Refresh)))
                ]
                .spacing(8),
            );
            if browser.updated {
                dictionaries =
                    dictionaries.push(text(tr("Каталог обновлён", "Catalog updated")).size(14));
            }
            dictionaries=dictionaries.push(text(tr("Каталог обновляется с GitHub (Adoctra). Словари загружаются из LibreOffice. Размер указан после распаковки.","Catalog updates come from GitHub (Adoctra). Dictionaries come from LibreOffice. Sizes are shown unpacked.")).size(13));
        }
        let visible = |p: &Package| p.matches(&browser.query);
        let mut installed = false;
        for (i, entry) in self.spelling.0.iter().enumerate() {
            let mut description = entry.path.display().to_string();
            if self.catalog {
                let pkg = browser.packages.iter().find(|p| {
                    browser
                        .dir
                        .as_ref()
                        .is_some_and(|d| p.path(d) == entry.path)
                });
                if !pkg.is_some_and(visible)
                    && !entry
                        .path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&browser.query.trim().to_lowercase())
                {
                    continue;
                }
                if let Some(pkg) = pkg {
                    description = format!("{} · {}", pkg.label(), pkg.size_text());
                }
                if !installed {
                    dictionaries = dictionaries.push(text(tr("Подключены", "Configured")).size(16));
                    installed = true;
                }
            }
            dictionaries = dictionaries.push(
                row![
                    checkbox(entry.enabled)
                        .label(
                            entry
                                .path
                                .file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string()
                        )
                        .on_toggle(move |value| Event::Preferences(Dictionary(i, value))),
                    text(description).size(12).width(Length::Fill),
                    button("↑").style(button::secondary).on_press_maybe(
                        i.checked_sub(1)
                            .map(|j| Event::Preferences(MoveDictionary(i, j)))
                    ),
                    button("↓").style(button::secondary).on_press_maybe(
                        (i + 1 < self.spelling.0.len())
                            .then_some(Event::Preferences(MoveDictionary(i, i + 1)))
                    ),
                    button(tr("Убрать", "Remove"))
                        .style(button::text)
                        .on_press(Event::Preferences(RemoveDictionary(i)))
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center),
            );
        }
        if self.catalog {
            let (cached, available): (Vec<_>, Vec<_>) = browser
                .packages
                .iter()
                .enumerate()
                .filter(|(_, p)| visible(p) && !(p.cached && browser.configured(p, &self.spelling)))
                .partition(|(_, p)| p.cached);
            let item = |i: usize, p: &Package| {
                let action = if browser.previous(&p.code, &self.spelling).is_some() {
                    tr("Обновить", "Update")
                } else if p.cached {
                    tr("Подключить", "Enable")
                } else if p.offline() {
                    tr("Установить", "Install")
                } else {
                    tr("Скачать", "Download")
                };
                let status = if p.offline() && !p.cached {
                    tr(" · без сети", " · offline")
                } else {
                    ""
                };
                row![
                    text(format!("{} · {}{}", p.label(), p.code, status))
                        .size(14)
                        .width(Length::Fill),
                    text(p.size_text()).size(13),
                    button(action)
                        .style(button::secondary)
                        .on_press_maybe(idle.then_some(Event::Preferences(Install(i))))
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
            };
            let mut disk = false;
            for v in &browser.versions {
                if self.spelling.0.iter().any(|e| e.path == v.path) {
                    continue;
                }
                let pkg = browser.packages.iter().find(|p| p.code == v.code);
                if !pkg.is_some_and(visible)
                    && !v
                        .code
                        .to_lowercase()
                        .contains(&browser.query.trim().to_lowercase())
                {
                    continue;
                }
                if !disk {
                    disk = true;
                    dictionaries = dictionaries
                        .push(text(tr("Установлены на диске", "Installed on disk")))
                        .push(
                            text(tr(
                                "После «Применить» отмеченные версии переместятся в корзину.",
                                "Marked versions move to the trash when you click Apply.",
                            ))
                            .size(13),
                        );
                }
                let current = cached.iter().find(|(_, p)| p.code == v.code);
                let label = if v.delete {
                    tr("Отменить удаление", "Undo removal")
                } else {
                    tr("Удалить", "Delete")
                };
                let delete = button(label).style(button::text).on_press_maybe(
                    idle.then_some(Event::Preferences(ToggleDelete(v.path.clone()))),
                );
                let mut line = row![].spacing(6).align_y(iced::Alignment::Center);
                if let Some((i, p)) = current.filter(|_| !v.delete) {
                    line = line.push(item(*i, p).width(Length::Fill));
                } else {
                    let status = if v.delete {
                        tr("В корзину", "Move to trash")
                    } else {
                        tr("Старая версия", "Older version")
                    };
                    line = line.push(
                        text(format!("{} · {} · {}", v.code, status, v.hash))
                            .size(14)
                            .width(Length::Fill),
                    );
                }
                dictionaries = dictionaries.push(line.push(delete));
            }
            if !disk && available.is_empty() && !installed {
                dictionaries =
                    dictionaries.push(text(tr("Словари не найдены", "No dictionaries found")));
            }
            if !available.is_empty() {
                const PAGE: usize = 8;
                let pages = available.len().div_ceil(PAGE);
                let current = browser.page.min(pages - 1);
                dictionaries = dictionaries.push(
                    row![
                        text(format!(
                            "{} ({})",
                            tr("Доступны", "Available"),
                            available.len()
                        ))
                        .width(Length::Fill),
                        button("‹").on_press_maybe(
                            current.checked_sub(1).map(|p| Event::Preferences(Page(p)))
                        ),
                        text(format!("{} / {}", current + 1, pages)),
                        button("›").on_press_maybe(
                            (current + 1 < pages).then_some(Event::Preferences(Page(current + 1)))
                        )
                    ]
                    .spacing(8)
                    .align_y(iced::Alignment::Center),
                );
                for (i, p) in available.into_iter().skip(current * PAGE).take(PAGE) {
                    dictionaries = dictionaries.push(item(i, p));
                }
            }
        }
        let form = column![
            text(tr("Настройки редактора", "Editor settings")).size(23),
            row![
                text(tr("Язык интерфейса", "Interface language")).width(Length::Fill),
                option(tr("Системный", "System"), s.language == Language::System, InterfaceLanguage(Language::System)),
                option("Русский", s.language == Language::Russian, InterfaceLanguage(Language::Russian)),
                option("English", s.language == Language::English, InterfaceLanguage(Language::English))
            ].spacing(6).align_y(iced::Alignment::Center),
            row![
                text(tr("Подсказки и шаблоны", "Suggestions and templates")).width(Length::Fill),
                option(tr("Как интерфейс", "Match interface"), s.english_templates.is_none(), EnglishTemplates(None)),
                option("Русский", s.english_templates == Some(false), EnglishTemplates(Some(false))),
                option("English", s.english_templates == Some(true), EnglishTemplates(Some(true)))
            ].spacing(6).align_y(iced::Alignment::Center),
            row![text(tr("Шрифты","Fonts")).size(18).width(Length::Fill),
                button(text(tr("Сбросить шрифты","Reset fonts")).size(14)).style(button::text).on_press(Event::Preferences(ResetFonts))
            ].align_y(iced::Alignment::Center),
            text(tr("Гарнитура, размер и межстрочный интервал","Font family, size and line spacing")).size(14),
            Self::font_row(tr("Исходный текст","Source"),s.source_style,SourceStyle),
            Self::font_row(tr("Предпросмотр","Preview"),s.preview_style,PreviewStyle),
            self.snippet_form(),
            dictionaries,
            checkbox(s.restore)
                .label(tr("Восстанавливать вкладки и папку проекта при запуске", "Restore tabs and project folder on startup"))
                .on_toggle(|v| Event::Preferences(Restore(v))),
            text(tr("При запуске без аргументов откроются файлы последней сессии. Несохранённые правки в сессию не записываются.", "Starting without arguments opens the files from the last session. Unsaved changes are excluded from the session.")).size(14),
            checkbox(s.history)
                .label(tr("Запоминать недавние документы и проекты", "Remember recent documents and projects"))
                .on_toggle(|v| Event::Preferences(History(v))),
            text(tr("При отключении оба списка будут очищены.", "Turning this off clears both lists.")).size(14),
            checkbox(s.backups).label(tr("Создавать аварийные копии каждые 2 секунды", "Create recovery copies every two seconds"))
                .on_toggle(|v| Event::Preferences(Backups(v))),
            text(tr("Копии хранятся локально до сохранения или отказа от правок. Отключение удалит копии открытых вкладок.", "Copies are stored locally until you save or discard changes. Turning this off deletes recovery copies for open tabs.")).size(14),
            text(tr("Вид по умолчанию", "Default view")).size(18),
            checkbox(s.dark).label(tr("Тёмная тема", "Dark theme")).on_toggle(|v| Event::Preferences(Dark(v))),
            checkbox(s.view.whitespace)
                .label(tr("Показывать непечатаемые символы", "Show whitespace"))
                .on_toggle(|v| Event::Preferences(Whitespace(v))),
            checkbox(s.view.numbers)
                .label(tr("Показывать номера строк", "Show line numbers"))
                .on_toggle(|v| Event::Preferences(Numbers(v))),
            row![
                text(tr("Масштаб текста", "Text zoom")),
                button("−").style(button::secondary).on_press(zoom(-1)),
                text(format!("{} %", s.source_style.zoom_percent(s.view.zoom))),
                button("+").style(button::secondary).on_press(zoom(1)),
                button(tr("Сбросить", "Reset")).style(button::text).on_press(zoom(0))
            ]
            .align_y(iced::Alignment::Center)
            .spacing(12),
            text(tr("Изменения применяются к открытым и новым вкладкам. Для отдельной вкладки используйте меню «Вид».", "Changes apply to open and new tabs. Use the View menu to adjust a single tab.")).size(14),
        ].spacing(12);
        // Keep Apply visible even on short screens or when labels wrap.
        let actions = row![
            button(tr("Применить", "Apply")).on_press_maybe(
                (idle && self.valid_snippets()).then_some(Event::Preferences(Apply))
            ),
            button(tr("Отмена", "Cancel"))
                .style(button::secondary)
                .on_press(Event::Preferences(Cancel))
        ]
        .spacing(10);
        center(
            container(
                column![
                    scrollable(container(form).padding(iced::Padding::default().right(14)))
                        .height(Length::Fill),
                    actions
                ]
                .spacing(16),
            )
            .width(Length::Fill)
            .max_width(660)
            .height(Length::Fill)
            .max_height(620)
            .padding(24)
            .style(container::rounded_box),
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
    fn updating_managed_dictionary_preserves_order_status_and_external_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut browser = Browser::new(Some(&dir.path().join("session.json")));
        let root = browser.dir.clone().unwrap();
        browser.packages = Arc::new(dictionaries::load(Some(&root)));
        let pkg = &browser.packages[1];
        let path = pkg.install(&root).unwrap();
        let old = root.join("en_US-123456789abc");
        fs::rename(path.parent().unwrap(), &old).unwrap();
        let old_dic = old.join("en_US.dic");
        let external = dir.path().join("en_US.dic");
        fs::write(&external, "1\nhello\n").unwrap();
        fs::write(external.with_extension("aff"), "SET UTF-8\n").unwrap();
        let mut config = crate::spelling::Config::default();
        config.add(external.clone()).unwrap();
        config.add(old_dic.clone()).unwrap();
        config.0[1].enabled = false;
        browser.scan();
        assert_eq!(browser.previous("en_US", &config), Some(1));
        let path = browser.packages[1].install(&root).unwrap();
        browser.connect(path.clone(), &mut config).unwrap();
        assert_eq!(config.0.len(), 2);
        assert_eq!(config.0[0].path, external);
        assert_eq!(config.0[1].path, path);
        assert!(!config.0[1].enabled);
        assert!(old_dic.exists());
    }
    #[test]
    fn catalog_rejects_late_updates_and_reuses_installed_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "a.adoc");
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let _ = w.preferences(Action::Catalog);
        let _ = w.preferences(Action::Refresh);
        let stale = w.preferences.as_ref().unwrap().installing.clone().unwrap();
        let _ = w.preferences(Action::Cancel);
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let _ = w.preferences(Action::Catalog);
        let _ = w.preferences(Action::Refreshed(stale, Err("stale".into())));
        assert!(w.preferences.as_ref().unwrap().spell_error.is_none());
        let _ = w.preferences(Action::Search("рус".into()));
        use iced::futures::{StreamExt, executor::block_on};
        use iced_test::runtime::{Action::Output, task::into_stream};
        let mut install = into_stream(w.preferences(Action::Install(0))).unwrap();
        let Some(Output(Event::Preferences(Action::Installed(id, result)))) =
            block_on(install.next())
        else {
            panic!("expected dictionary installation result");
        };
        let _ = w.preferences(Action::Installed(id, result));
        let dialog = w.preferences.as_ref().unwrap();
        assert!(dialog.installing.is_none());
        assert_eq!(dialog.spell_error, None);
        let p = &dialog.browser.packages[0];
        assert!(p.cached && dialog.browser.configured(p, &dialog.spelling));
        let _ = w.preferences(Action::RemoveDictionary(0));
        let dialog = w.preferences.as_ref().unwrap();
        assert!(dialog.browser.packages[0].cached && dialog.spelling.0.is_empty());
    }
    #[test]
    fn dictionaries_survive_restart_independently_of_the_ui_and_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("es_ES.dic");
        fs::write(&path, "1\nespañol\n").unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "a.adoc");
        w.settings.restore = false;
        w.settings.language = Language::English;
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let config = &mut w.preferences.as_mut().unwrap().spelling;
        assert!(config.add(path.clone()).is_err());
        fs::write(path.with_extension("aff"), "SET UTF-8\n").unwrap();
        config.add(path.clone()).unwrap();
        config.add(path.clone()).unwrap();
        assert_eq!(config.0.len(), 1);
        let _ = w.update(Event::Preferences(Action::Apply));
        assert!(w.current().spelling.enabled());
        let mut restored = workspace(&dir);
        assert!(restored.load_session(true).is_empty());
        assert_eq!(restored.settings.language, Language::English);
        open(&mut restored, &dir, "b.adoc");
        let text = "español españoll";
        let mut a = crate::analysis::analyze(text);
        restored.current().spelling.check(text, &mut a);
        assert_eq!(a.marks.len(), 1);
        assert_eq!(&text[a.marks[0].bytes.clone()], "españoll");
        let _ = restored.update(Event::Menu(menu::Action::Preferences));
        let _ = restored.update(Event::Preferences(Action::Dictionary(0, false)));
        let _ = restored.update(Event::Preferences(Action::Apply));
        assert!(!restored.current().spelling.enabled());
        let _ = restored.update(Event::Menu(menu::Action::Preferences));
        let _ = restored.update(Event::Preferences(Action::RemoveDictionary(0)));
        let _ = restored.update(Event::Preferences(Action::Apply));
        assert!(restored.spelling.config.0.is_empty() && path.exists());
    }

    #[test]
    fn export_settings_persist_only_after_success_even_without_tab_restore() {
        use crate::export::{Action as Export, Format};
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        w.settings.restore = false;
        open(&mut w, &dir, "a.adoc");
        let _ = w.update(Event::Menu(menu::Action::Export));
        let _ = w.update(Event::Export(Export::Select(Format::Docx)));
        w.export.as_mut().unwrap().busy = true;
        let _ = w.update(Event::Export(Export::Done(Err("failed".into()))));
        assert!(!w.state_path.as_ref().unwrap().exists());
        w.export.as_mut().unwrap().busy = true;
        let _ = w.update(Event::Export(Export::Done(Ok("saved".into()))));
        let mut next = workspace(&dir);
        assert!(next.load_session(true).is_empty());
        let preferences = serde_json::to_value(&next.export_preferences).unwrap();
        assert_eq!(preferences["standalone"]["format"], "Docx");
        assert!(!dir.path().join(".adoctra.toml").exists());
    }

    #[test]
    fn recent_items_survive_restart_and_reuse_edited_tabs() {
        use crate::recent::Kind::{Document, Project};
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "один.adoc");
        let _ = w.update(Event::DropPath(dir.path().to_owned()));
        let mut next = workspace(&dir);
        let _ = next.load_session(false);
        let _ = next.add(File::default());
        let doc = next.history.items(Document)[0].1.clone().unwrap();
        let folder = next.history.items(Project)[0].1.clone().unwrap();
        let _ = next.update(folder);
        assert_eq!(next.project.root.as_deref(), Some(dir.path()));
        let _ = next.update(doc.clone());
        edit(&mut next, Input::Insert("secret".into()));
        let id = next.current().id;
        let _ = next.update(Event::Select(0));
        let _ = next.update(doc);
        assert_eq!(next.tabs.len(), 2);
        assert_eq!(next.current().id, id);
        assert!(next.current().file.dirty);
        let _ = next.update(Event::Menu(menu::Action::ClearRecent(Document)));
        let mut check = workspace(&dir);
        let _ = check.load_session(false);
        assert!(check.history.items(Document)[0].1.is_none());
        assert!(check.history.items(Project)[0].1.is_some());
    }

    #[test]
    fn missing_items_and_disabling_history_do_not_affect_session_restore() {
        use crate::recent::Kind::{Document, Project};
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "gone.adoc");
        let _ = w.update(Event::DropPath(dir.path().to_owned()));
        let mut next = workspace(&dir);
        let _ = next.load_session(false);
        let _ = next.add(File::default());
        fs::remove_file(dir.path().join("gone.adoc")).unwrap();
        let _ = next.update(next.history.items(Document)[0].1.clone().unwrap());
        assert!(next.current().file.error.is_some());
        assert!(next.history.items(Document)[0].1.is_none());
        open(&mut next, &dir, "keep.adoc");
        let _ = next.update(Event::Menu(menu::Action::Preferences));
        let _ = next.update(Event::Preferences(Action::History(false)));
        let _ = next.update(Event::Preferences(Action::Apply));
        let _ = next.update(Event::DropPath(dir.path().to_owned()));
        let _ = next.update(Event::Quit);
        let mut restored = workspace(&dir);
        let _ = restored.load_session(true);
        assert!(!restored.settings.history);
        assert_eq!(restored.current().file.name(), "keep.adoc");
        assert_eq!(restored.project.root.as_deref(), Some(dir.path()));
        let saved = crate::recent::History::load(restored.state_path.as_ref().unwrap());
        for kind in [Document, Project] {
            assert!(saved.items(kind)[0].1.is_none());
            assert!(restored.history.items(kind)[0].1.is_none());
        }
    }

    #[test]
    fn book_preview_session_restores_only_existing_main_inside_project() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let _ = w.set_folder(Some(dir.path().into()));
        open(&mut w, &dir, "chapter.adoc");
        let main = dir.path().join("book.adoc");
        fs::write(&main, "include::chapter.adoc[]").unwrap();
        w.project.main = Some(main.clone());
        w.save_session(w.current().id).unwrap();
        let mut restored = workspace(&dir);
        let _ = restored.load_session(true);
        assert_eq!(restored.project.main, Some(main.clone()));
        fs::remove_file(main).unwrap();
        let mut restored = workspace(&dir);
        let _ = restored.load_session(true);
        assert!(restored.project.main.is_none());
    }

    #[test]
    fn snippet_preferences_validate_and_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "notes.adoc");
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let _ = w.preferences(Action::AddSnippet);
        assert!(!w.preferences.as_ref().unwrap().valid_snippets());
        let _ = w.preferences(Action::SnippetName(0, "пример".into()));
        w.preferences.as_mut().unwrap().snippets[0].1 =
            iced::widget::text_editor::Content::with_text("NOTE: ${текст}");
        let _ = w.preferences(Action::Apply);
        let mut next = workspace(&dir);
        let _ = next.load_session(true);
        assert_eq!(next.snippets[0].0, "пример");
        edit(&mut next, Input::GoTo(0, 0));
        edit(&mut next, Input::Enter);
        edit(&mut next, Input::GoTo(0, 0));
        for ch in "/пример".chars() {
            edit(&mut next, Input::Type(ch.to_string()));
        }
        edit(&mut next, Input::Enter);
        assert!(next.current().text.starts_with("NOTE: текст\n"));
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
        edit(&mut w, Input::Bookmark(crate::document::Bookmark::Toggle));
        edit(&mut w, Input::Numbers);
        edit(&mut w, Input::Whitespace);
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
        assert!(doc.bookmarks.contains(&1));
        assert!(doc.numbers);
        assert!(doc.whitespace);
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
    fn dark_theme_updates_both_panes_and_survives_restart() {
        use crate::{appearance, preview::Preview};
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let _ = w.add(File::default());
        let src = format!(
            "{}\n[quote,Author]\n____\nA quotation.\n____\n\n|===\n|One |Two\n\n|A |B\n|===\n\nlatexmath:[x^2 + y^2 = z^2]",
            crate::SAMPLE
        );
        edit(&mut w, Input::Insert(src.clone()));
        let (tx, rx) = std::sync::mpsc::channel();
        let tab = &mut w.tabs[0];
        let _ = tab.update(Message::PreviewReady(tx));
        tab.show(tab.revision, crate::analysis::analyze(&src).into());
        let (width, height) = tab.preview_size();
        let mut preview = Preview::new(width, height, 1.);
        let first = preview.handle(rx.try_iter());
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let _ = w.update(Event::Preferences(Action::Dark(true)));
        assert!(!appearance::dark());
        let _ = w.update(Event::Preferences(Action::Apply));
        assert!(appearance::dark());
        assert_eq!(w.current().text, src);
        let night = preview.handle(rx.try_iter());
        assert_eq!(night.revision, first.revision);
        assert!(night.pixels != first.pixels);
        let _ = w.tabs[0].update(Message::Frame(night.into()));
        let mut window = iced_test::simulator::Simulator::with_size(
            Default::default(),
            iced::Size::new(1280., 800.),
            w.view(),
        );
        let snapshot = window.snapshot(&appearance::theme()).unwrap();
        if let Some(path) = std::env::var_os("ADOCTRA_DARK_SNAPSHOT") {
            let _ = snapshot
                .matches_image(std::path::Path::new(&path).join("dark"))
                .unwrap();
        }
        drop(window);
        edit(&mut w, Input::Undo(false));
        assert!(w.current().text.is_empty());
        appearance::apply(false);
        let mut restored = workspace(&dir);
        let _ = restored.load_session(false);
        assert!(appearance::dark());
    }

    #[test]
    fn typography_applies_to_existing_and_new_tabs_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "a.adoc");
        open(&mut w, &dir, "b.adoc");
        let source = TextStyle {
            face: Face::Inter,
            size: 19,
            spacing: 150,
        };
        let preview = TextStyle {
            face: Face::SystemSerif,
            size: 21,
            spacing: 180,
        };
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let _ = w.preferences(Action::SourceStyle(source));
        let _ = w.preferences(Action::PreviewStyle(preview));
        assert_eq!(w.current().preview_style, TextStyle::PREVIEW);
        let _ = w.preferences(Action::Apply);
        let _ = w.add(File::default());
        for tab in &w.tabs {
            assert_eq!(tab.document.as_ref().unwrap().source_style, source);
            assert_eq!(tab.preview_style, preview);
            assert_eq!(tab.text, tab.file.saved);
        }
        let mut restored = workspace(&dir);
        let _ = restored.load_session(false);
        let _ = restored.add(File::default());
        assert_eq!(
            restored.current().document.as_ref().unwrap().source_style,
            source
        );
        assert_eq!(restored.current().preview_style, preview);
        let _ = restored.update(Event::Menu(menu::Action::Preferences));
        let _ = restored.preferences(Action::ResetFonts);
        let _ = restored.preferences(Action::Apply);
        assert_eq!(
            restored.current().document.as_ref().unwrap().source_style,
            TextStyle::SOURCE
        );
        assert_eq!(restored.current().preview_style, TextStyle::PREVIEW);
    }

    #[test]
    fn language_changes_only_on_apply_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let _ = w.add(File::default());
        edit(&mut w, Input::Insert("Привет".into()));
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let _ = w.update(Event::Preferences(Action::InterfaceLanguage(
            Language::English,
        )));
        assert!(w.title().contains("Без имени"));
        let _ = w.update(Event::Preferences(Action::Cancel));
        assert_eq!(w.settings.language, Language::System);
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        let _ = w.update(Event::Preferences(Action::InterfaceLanguage(
            Language::English,
        )));
        let _ = w.update(Event::Preferences(Action::Apply));
        assert!(w.title().contains("Untitled"));
        assert!(w.current().document.as_ref().unwrap().english_templates);
        assert_eq!(w.current().text, "Привет");
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        {
            let mut dialog = iced_test::simulator::Simulator::with_size(
                Default::default(),
                iced::Size::new(700., 430.),
                w.view(),
            );
            assert!(dialog.find("Interface language").is_ok());
            assert!(dialog.find("Apply").is_ok());
            dialog
                .snapshot(&iced::Theme::Light)
                .expect("English settings render");
        }
        let _ = w.update(Event::Preferences(Action::Cancel));
        Language::Russian.apply();
        let mut restored = workspace(&dir);
        let _ = restored.load_session(false);
        let _ = restored.add(File::default());
        assert_eq!(restored.settings.language, Language::English);
        assert!(restored.title().contains("Untitled"));
        let _ = restored.update(Event::Menu(menu::Action::Preferences));
        let _ = restored.update(Event::Preferences(Action::InterfaceLanguage(
            Language::Russian,
        )));
        let _ = restored.update(Event::Preferences(Action::EnglishTemplates(Some(true))));
        let _ = restored.update(Event::Preferences(Action::Apply));
        assert!(restored.title().contains("Без имени"));
        assert!(
            restored
                .current()
                .document
                .as_ref()
                .unwrap()
                .english_templates
        );
    }

    #[test]
    fn editor_dialogs_use_the_current_language() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let _ = w.add(File::default());
        for (language, export, cancel, diagrams) in [
            (
                Language::Russian,
                "Экспорт документа",
                "Отмена",
                "Диаграммы в превью",
            ),
            (
                Language::English,
                "Export document",
                "Cancel",
                "Diagrams in preview",
            ),
        ] {
            language.apply();
            for (action, title) in [
                (menu::Action::Export, export),
                (menu::Action::Diagrams, diagrams),
            ] {
                let _ = w.update(Event::Menu(action));
                let mut dialog = iced_test::simulator::Simulator::with_size(
                    Default::default(),
                    iced::Size::new(1024., 720.),
                    w.view(),
                );
                assert!(dialog.find(title).is_ok(), "{title}");
                dialog.click(cancel).unwrap();
                for message in dialog.into_messages() {
                    let _ = w.update(message);
                }
                assert!(w.export.is_none() && w.current().diagram_draft.is_none());
            }
        }
    }

    #[test]
    fn old_template_preference_is_independent_of_ui_language() {
        for enabled in [true, false] {
            let old: Settings =
                serde_json::from_value(serde_json::json!({"english_templates":enabled})).unwrap();
            assert_eq!(old.language, Language::System);
            assert_eq!(old.english_templates, Some(enabled));
        }
        assert!(Settings::default().english_templates.is_none());
    }

    #[test]
    fn preferences_apply_to_new_documents_and_can_forget_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        open(&mut w, &dir, "one.adoc");
        let _ = w.update(Event::Menu(menu::Action::Preferences));
        for action in [
            Action::Numbers(true),
            Action::EnglishTemplates(Some(true)),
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

#[cfg(test)]
mod project_tests {
    use super::*;
    use crate::Message;
    #[test]
    fn project_sessions_switch_restore_and_keep_dirty_tabs() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        let state = dir.path().join("session.json");
        for folder in [&a, &b] {
            fs::create_dir(folder).unwrap();
            fs::write(folder.join("part.adoc"), "Text\nSecond line").unwrap();
        }
        let first = a.join("part.adoc");
        let second = b.join("part.adoc");
        let mut w = Workspace::empty(true, false);
        w.state_path = Some(state.clone());
        let _ = w.set_folder(Some(a.clone()));
        let _ = w.open(first.clone());
        let id = w.current().id;
        let _ = w.update(Event::Tab(id, Message::Document(Input::GoTo(1, 3))));
        let _ = w.update(Event::DropPath(b.clone()));
        assert!(w.index_of_path(&first).is_none());
        let _ = w.open(second.clone());
        let id = w.current().id;
        let _ = w.update(Event::Tab(
            id,
            Message::Document(Input::Insert("unsaved".into())),
        ));
        let _ = w.update(Event::DropPath(a.clone()));
        assert_eq!(w.current().file.path.as_ref(), Some(&first));
        assert_eq!(
            w.current().document.as_ref().unwrap().char_position(),
            (1, 3)
        );
        let _ = w.update(Event::DropPath(b.clone()));
        assert_eq!(w.current().id, id);
        assert!(w.current().file.dirty && w.current().text.contains("unsaved"));
        w.save_session(id).unwrap();
        assert!(!fs::read_to_string(&state).unwrap().contains("unsaved"));
        let mut next = Workspace::empty(true, false);
        next.state_path = Some(state);
        let _ = next.load_session(false);
        let _ = next.set_folder(Some(a));
        assert_eq!(next.current().file.path.as_ref(), Some(&first));
        assert_eq!(
            next.current().document.as_ref().unwrap().char_position(),
            (1, 3)
        );
        let _ = next.update(Event::DropPath(b));
        assert_eq!(next.current().file.path.as_ref(), Some(&second));
        assert!(!next.current().file.dirty);
    }
}
