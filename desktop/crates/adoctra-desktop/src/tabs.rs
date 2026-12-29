//! The window owns the tab order. Background work is keyed by a permanent
//! id, never by position, so closing/reordering cannot redirect a result.
mod antora;
mod compare;
mod config;
pub(crate) mod diagnostics;
mod diagram;
mod dictionaries;
#[cfg(target_os = "macos")]
mod finder;
pub(crate) mod git;
mod history;
mod inspect;
mod links;
mod manage;
mod modal;
mod monitor;
mod native;
mod project_search;
mod quick;
mod report;
pub(crate) mod sections;
mod session;
mod smoke;
mod terms;
mod watch;
pub(crate) mod windows;
use crate::appearance;
use crate::i18n::tr;
use crate::recent::{History, Kind};
use crate::{
    App, Message, export,
    files::{self, Command, File},
    menu, preview_frames, project,
};
use iced::{
    Color, Element, Length, Size, Subscription, Task, keyboard, mouse,
    widget::{button, column, container, keyed_column, mouse_area, row, text, tooltip},
};
use std::path::PathBuf;
use unicode_segmentation::UnicodeSegmentation;

const HEIGHT: f32 = 36.;
const WIDTH: f32 = 182.;

#[derive(Clone, Debug)]
pub enum Event {
    #[cfg(target_os = "macos")]
    Finder,
    Tick,
    Antora(antora::Action),
    Native(Option<Box<Event>>),
    SaveTo(Command, PathBuf),
    Folder(PathBuf),
    Style(PathBuf),
    Resource(crate::document::Resource, PathBuf),
    Csv(String, PathBuf),
    Extract(sections::Command, PathBuf),
    Clipboard(std::sync::Arc<crate::clipboard::Paste>, PathBuf),
    ReloadConfirmed,
    Diagnostics(diagnostics::Action),
    Git(git::Action),
    Disk(std::sync::Arc<std::collections::BTreeSet<PathBuf>>),
    Checked(monitor::Report),
    ResourcesChanged(u64, u64),
    Tab(u64, Message),
    Section(sections::Command),
    File(Command),
    Menu(menu::Action),
    Compare(compare::Action),
    Export(export::Action),
    DismissDialog,
    Preferences(session::Action),
    Config(config::Action),
    Report(report::Action),
    Quick(quick::Action),
    SearchProject(project_search::Action),
    Manage(manage::Action),
    ResultStep(bool),
    Project(project::Command),
    #[cfg(target_os = "linux")]
    GlobalMenu(Option<zbus::Connection>),
    Resize(Size),
    Window(windows::Action),
    Inspect(inspect::Action),
    Press(u64),
    Hover(u64),
    Release,
    LinkMode(bool),
    Select(usize),
    Cycle(bool),
    Close(u64),
    CloseGroup(u64, bool),
    Quit,
    CopyPreview,
    DropPath(PathBuf),
    Reopen(Kind, PathBuf),
}

pub struct Workspace {
    pub tabs: Vec<App>,
    pub active: usize,
    comparison: Option<compare::Dialog>,
    git: git::State,
    export: Option<export::Dialog>,
    export_preferences: export::Preferences,
    state_path: Option<PathBuf>,
    native_origin: Option<native::Origin>,
    monitor_busy: bool,
    pending_checks: std::collections::HashMap<u64, bool>,
    #[cfg(target_os = "macos")]
    finder: fmv_macos_events::Inbox,
    smoke_pending: bool,
    history: History,
    settings: session::Settings,
    diagram_preferences: diagram::Preferences,
    snippets: std::sync::Arc<Vec<(String, String)>>,
    spelling: crate::spelling::Checker,
    lists: terms::Lists,
    preferences: Option<session::Dialog>,
    config_dialog: Option<config::Dialog>,
    report: Option<report::Dialog>,
    config: config::Config,
    project_sessions: Vec<session::Session>,
    quick: Option<quick::Dialog>,
    project_search: project_search::Dialog,
    diagnostics: diagnostics::State,
    manage: Option<manage::Dialog>,
    show_links: bool,
    picture: Option<PathBuf>,
    tab_history: history::State,
    next: u64,
    dragging: Option<u64>,
    closing: Option<history::Closing>,
    size: Size,
    windows: windows::State,
    viewer: Option<inspect::Viewer>,
    document: bool,
    debug: bool,
    global_menu: bool,
    #[cfg(target_os = "linux")]
    menu_bus: Option<zbus::Connection>,
    menu_slot: bool,
    sidebar: bool,
    antora: antora::State,
    files_visible: bool,
    book_tree: bool,
    project: project::Project,
}

fn route(id: u64, task: Task<Message>) -> Task<Event> {
    task.map(move |m| Event::Tab(id, m))
}

impl Workspace {
    pub fn boot() -> (Self, Task<Event>) {
        let (mut debug, mut document, mut flags) = (false, true, true);
        let mut paths = Vec::new();
        let mut trusted_diagrams = false;
        for arg in std::env::args_os().skip(1) {
            match arg.to_str().filter(|_| flags) {
                Some("--trusted-diagrams") => trusted_diagrams = true,
                Some("--debug") => debug = true,
                Some("--legacy-editor") => document = false,
                Some("--document") => document = true,
                Some("--") => flags = false,
                _ => paths.push(PathBuf::from(arg)),
            }
        }
        let mut w = Self::empty(document, debug);
        w.smoke_pending = smoke::requested();
        if w.smoke_pending {
            // Finder supplies the fixture via an Open Documents event.
            paths.clear();
            #[cfg(not(target_os = "macos"))]
            paths.push(PathBuf::from(smoke::FIXTURE));
        } else if document {
            w.state_path = session::location();
        }
        w.settings.language.apply();
        w.reload_terms();
        let mut tasks = w.load_session(paths.is_empty());
        let explicit = !paths.is_empty();
        let first_file = paths.iter().find(|p| !p.is_dir()).cloned();
        let enable = trusted_diagrams && document && paths.len() == 1 && first_file.is_some();
        for path in paths {
            if path.is_dir() {
                tasks.push(w.set_folder(Some(path)));
            } else if w.index_of_path(&path).is_none() {
                let file = File::read(std::path::absolute(&path).unwrap_or(path))
                    .unwrap_or_else(File::open_error);
                if let Some(path) = &file.path {
                    w.remember(Kind::Document, path);
                }
                tasks.push(w.add(file));
            }
        }
        if enable
            && let [tab] = w.tabs.as_mut_slice()
            && tab.file.path.is_some()
        {
            tab.diagram_override = Some(crate::diagrams::Settings {
                mode: crate::diagrams::Mode::Local,
                ..Default::default()
            });
            tasks.push(w.diagram_preferences.configure(None, tab, true));
        }
        if !explicit && document {
            tasks.extend(w.restore_drafts());
        }
        if w.tabs.is_empty() {
            tasks.push(w.add(File::default()));
        }
        if explicit {
            if let Some(i) = first_file.as_deref().and_then(|path| w.index_of_path(path)) {
                w.active = i;
            }
            w.resize_current();
        }
        tasks.push(w.sync_terms());
        tasks.push(w.sync_antora(false));
        tasks.push(w.sync_book());
        w.enable_initial_diagrams();
        tasks.push(w.sync_git(false));
        w.flush_history();
        #[cfg(target_os = "linux")]
        tasks.push(menu::linux::connect(document));
        let (main, open) = iced::window::open(crate::window_settings());
        w.windows.main = Some(main);
        (w, open.discard().chain(Task::batch(tasks)))
    }

    pub fn empty(document: bool, debug: bool) -> Self {
        Self {
            tabs: vec![],
            active: 0,
            diagram_preferences: Default::default(),
            comparison: None,
            git: Default::default(),
            export: None,
            export_preferences: Default::default(),
            state_path: None,
            native_origin: None,
            monitor_busy: false,
            pending_checks: Default::default(),
            #[cfg(target_os = "macos")]
            finder: Default::default(),
            smoke_pending: false,
            history: History::default(),
            settings: Default::default(),
            snippets: Default::default(),
            spelling: Default::default(),
            lists: Default::default(),
            preferences: None,
            config_dialog: None,
            report: None,
            config: Default::default(),
            project_sessions: vec![],
            quick: None,
            project_search: Default::default(),
            diagnostics: Default::default(),
            manage: None,
            show_links: false,
            picture: None,
            tab_history: Default::default(),
            next: 1,
            global_menu: false,
            #[cfg(target_os = "linux")]
            menu_bus: None,
            menu_slot: false,
            sidebar: true,
            antora: Default::default(),
            files_visible: false,
            book_tree: false,
            project: Default::default(),
            dragging: None,
            closing: None,
            windows: Default::default(),
            viewer: None,
            size: Size::new(1280., 800. - HEIGHT - menu::HEIGHT),
            document,
            debug,
        }
    }
    fn set_folder(&mut self, root: Option<PathBuf>) -> Task<Event> {
        if let Some(path) = &root {
            self.remember(Kind::Project, path);
        }
        self.switch_project(root.map(|path| std::path::absolute(&path).unwrap_or(path)))
    }

    // Book and Antora setup can queue a cache-only refresh while the new
    // tab's initial parse is still pending. Its first render needs a full pass.
    fn enable_initial_diagrams(&mut self) {
        let tab = &mut self.tabs[self.active];
        if tab.diagrams.is_some() && tab.stale {
            tab.cached_diagrams_only = false;
        }
    }

    fn sync_book(&mut self) -> Task<Event> {
        let tab = self.current();
        let book = self.project.main.as_ref().filter(|main| {
            self.document
                && tab.file.path.as_deref().is_some_and(|p| {
                    project_search::document(p)
                        && main.parent().is_some_and(|dir| p.starts_with(dir))
                })
        });
        let local = book.is_some() && self.config.local;
        let tree = self.book_tree && book.is_some();
        let changed = tab.book.as_ref() != book || tab.book_default_local != local;
        if !changed && tab.book_tree == tree {
            return Task::none();
        }
        let id = tab.id;
        let buffers = self.buffers(id);
        let tab = &mut self.tabs[self.active];
        tab.book_tree = tree;
        tab.navigation = Default::default();
        if changed {
            tab.book = book.cloned();
            tab.book_default_local = local;
            tab.local_preview = local;
        } else if !tab.local_preview || tab.file.path == tab.book {
            return Task::none();
        }
        tab.pending_reveal = true;
        tab.buffers = buffers;
        route(id, tab.refresh_preview(true))
    }

    fn jump_to_book(
        &mut self,
        dest: crate::analysis::book::Destination,
        from_preview: bool,
    ) -> Task<Event> {
        let Some(parent) = self.current().book.as_deref().and_then(|p| p.parent()) else {
            return Task::none();
        };
        if let Ok(dir) = adoctra_host::canonicalize(parent)
            && let Ok(relative) = dest.path.strip_prefix(&dir)
            && manage::check_entry(&dir, &dest.path, false).is_ok()
            && project_search::document(&dest.path)
        {
            let path = parent.join(relative);
            let task = self.open(path.clone());
            if self.index_of_path(&path) == Some(self.active) {
                let next = &mut self.tabs[self.active];
                if from_preview {
                    next.local_preview = false;
                }
                next.pending_reveal = true;
                return Task::batch([task, route(next.id, next.go_to(dest.point))]);
            }
            return task;
        }
        Task::none()
    }

    fn sidebar_width(&self) -> f32 {
        if self.sidebar {
            if self.antora.catalog.is_some() {
                (self.size.width * 0.36).clamp(265., 355.)
            } else {
                (self.size.width * 0.24).floor().min(224.)
            }
        } else {
            0.
        }
    }

    fn pane_size(&self) -> Size {
        Size::new(
            (self.size.width - self.sidebar_width()).max(1.),
            (self.size.height - crate::navigation::HEIGHT).max(1.),
        )
    }

    fn resize_current(&mut self) {
        let size = self.pane_size();
        let tab = &mut self.tabs[self.active];
        if tab.window != size {
            let _ = tab.update(Message::Resized(size));
        }
    }

    fn current(&self) -> &App {
        &self.tabs[self.active]
    }
    pub fn title(&self) -> String {
        self.current().title()
    }

    fn index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }
    fn index_of_path(&self, path: &std::path::Path) -> Option<usize> {
        self.tabs.iter().position(|t| {
            t.file
                .path
                .as_ref()
                .is_some_and(|p| files::same_file(p, path))
        })
    }

    // A closed main document is read by the export worker. In that case
    // every dirty tab, including the active chapter, belongs in the snapshot.
    fn export_source(&self) -> Option<usize> {
        match self.export.as_ref()?.book_path() {
            Some(path) => self.index_of_path(path),
            None => Some(self.active),
        }
    }

    fn buffers(&self, except: u64) -> crate::resources::Buffers {
        std::sync::Arc::new(
            self.tabs
                .iter()
                .filter(|t| t.id != except && t.file.dirty)
                .filter_map(|t| Some((t.file.path.clone()?, t.text.clone())))
                .collect(),
        )
    }

    pub fn add(&mut self, file: File) -> Task<Event> {
        let id = self.next;
        self.next += 1;
        if self.lists.root != self.project.root {
            self.reload_terms();
        }
        let mut spelling = self.spelling.clone();
        spelling.terms.personal = self.lists.personal.clone();
        spelling.terms.project = self.lists.for_file(file.path.as_deref());
        let (mut tab, task) = App::from_file(
            file,
            self.document,
            id,
            self.debug,
            self.pane_size(),
            self.buffers(id),
            spelling,
        );
        tab.preview_style = self.settings.preview_style;
        if let Some(doc) = &mut tab.document {
            doc.set_source_style(self.settings.source_style);
            doc.set_snippets(self.snippets.clone());
            doc.english_templates = self
                .settings
                .english_templates
                .unwrap_or_else(crate::i18n::english);
        }
        if self.settings.view != Default::default()
            || self.settings.source_style != crate::typography::TextStyle::SOURCE
        {
            self.settings.view.apply(&mut tab);
        }
        if let Some(path) = &tab.file.path {
            self.tab_history.opened(path);
        }
        let diagrams =
            self.diagram_preferences
                .configure(self.project.root.as_deref(), &mut tab, false);
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        Task::batch([route(id, task), diagrams])
    }

    fn remember(&mut self, kind: Kind, path: &std::path::Path) {
        if self.settings.history && !self.smoke_pending {
            self.history.record(kind, path);
        }
    }

    fn flush_history(&mut self) {
        if std::mem::take(&mut self.history.changed)
            && let Some(state) = &self.state_path
            && let Err(error) = self.history.save(state)
        {
            self.tabs[self.active].file.error = Some(ui_format!(
                "Не удалось сохранить историю. {error}",
                "Could not save recent items. {error}"
            ));
        }
    }

    fn reopen(&mut self, kind: Kind, path: PathBuf) -> Task<Event> {
        self.menu_slot = !self.menu_slot;
        match kind {
            Kind::Document if self.index_of_path(&path).is_some() || path.is_file() => {
                return self.open(path);
            }
            Kind::Project if path.is_dir() => return self.set_folder(Some(path)),
            _ => {}
        }
        self.history.remove(kind, &path);
        self.tabs[self.active].file.error = Some(ui_format!(
            "Путь недоступен и удалён из списка недавних: {}",
            "Path unavailable and removed from recent items: {}",
            path.display()
        ));
        Task::none()
    }

    fn open(&mut self, path: PathBuf) -> Task<Event> {
        if let Some(i) = self.index_of_path(&path) {
            self.remember(Kind::Document, &path);
            self.select(i);
            return Task::none();
        }
        match File::read(path.clone()) {
            Ok(file) => {
                self.remember(Kind::Document, &path);
                self.add(file)
            }
            Err(e) => {
                self.tabs[self.active].file.error = Some(ui_format!(
                    "Не удалось открыть файл. {e}",
                    "Could not open the file. {e}"
                ));
                Task::none()
            }
        }
    }

    fn select(&mut self, i: usize) {
        if i >= self.tabs.len() || i == self.active {
            return;
        }
        if let Some(doc) = &mut self.tabs[self.active].document {
            doc.finish_typing();
        }
        self.active = i;
        self.resize_current();
    }

    fn remove(&mut self, index: usize) -> Task<Event> {
        self.tab_history.forget(self.tabs[index].id);
        self.tabs.remove(index).backup.clear();
        if self.tabs.is_empty() {
            return self.add(File::default());
        }
        if index == self.active {
            self.active = index.min(self.tabs.len() - 1);
            self.resize_current();
        } else if index < self.active {
            self.active -= 1;
        }
        Task::none()
    }

    fn close(&mut self, index: usize) -> Task<Event> {
        if self.tabs[index].file.dirty {
            self.select(index);
            self.tabs[index].file.pending = Some(Command::Close);
            Task::none()
        } else {
            self.close_confirmed(index)
        }
    }

    fn next_prompt(&mut self) -> Task<Event> {
        let plan = self.closing.as_mut().unwrap();
        if let Some(id) = plan.prompts.pop()
            && let Some(i) = self.index(id)
        {
            return self.close(i);
        }
        let plan = self.closing.take().unwrap();
        if let Some(targets) = plan.group {
            return self.finish_group(plan.active, targets);
        }
        if let Err(error) = self.save_session(plan.active) {
            eprintln!(
                "{}",
                ui_format!(
                    "Не удалось сохранить сессию. {error}",
                    "Could not save the session. {error}"
                )
            );
        }
        for tab in &mut self.tabs {
            tab.backup.clear();
        }
        iced::exit()
    }

    pub fn file_command(&mut self, cmd: Command) -> Task<Event> {
        self.file_command_to(cmd, None)
    }

    fn file_command_to(&mut self, cmd: Command, target: Option<PathBuf>) -> Task<Event> {
        use Command::*;
        self.dragging = None;
        if self.current().prompting() && matches!(cmd, New | Open | Close) {
            return Task::none();
        }
        match cmd {
            Cancel => {
                self.closing = None;
                let file = &mut self.tabs[self.active].file;
                file.pending = None;
                file.error = None;
            }
            Compare => return self.compare(),
            Reload => return self.reload(false),
            Keep => {
                let t = &mut self.tabs[self.active];
                t.file.external = None;
                t.file.kept = true;
                t.file.dirty = true;
                t.render_document();
                t.send_viewport();
            }
            New => return self.add(File::default()),
            Open => {
                let dialog = self
                    .current()
                    .file
                    .dialog()
                    .set_title(tr("Открыть документ", "Open document"));
                return self.pick(dialog, |path| Event::Project(project::Command::Open(path)));
            }
            Close => return self.close(self.active),
            Save | SaveAs | SaveUtf8 | Discard => {
                if cmd != Discard {
                    if target.is_none()
                        && let Some(dialog) = self.current().file.save_dialog(cmd != Save)
                    {
                        return self.destination(dialog, move |path| Event::SaveTo(cmd, path));
                    }
                    let others: Vec<_> = self
                        .tabs
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i != self.active)
                        .filter_map(|(_, t)| t.file.path.clone())
                        .collect();
                    let t = &mut self.tabs[self.active];
                    match t.file.save(&t.text, target, cmd == SaveUtf8, &others) {
                        Ok(true) => {
                            t.backup.clear();
                            t.render_document();
                            t.send_viewport();
                            if let Some(doc) = &mut t.document {
                                doc.finish_typing();
                            }
                            if let Some(path) = t.file.path.clone() {
                                self.remember(Kind::Document, &path);
                            }
                        }
                        Ok(false) => return Task::none(),
                        Err(e) => {
                            t.file.error = Some(ui_format!(
                                "Не удалось сохранить файл. {e}",
                                "Could not save the file. {e}"
                            ));
                            return Task::none();
                        }
                    }
                }
                if self.tabs[self.active].file.pending.take().is_some() {
                    if self.closing.is_some() {
                        self.tabs[self.active].file.error = None;
                        return self.next_prompt();
                    }
                    return self.close_confirmed(self.active);
                }
            }
        }
        Task::none()
    }

    pub fn update(&mut self, event: Event) -> Task<Event> {
        let event = match event {
            Event::Native(answer) => match self.finish_native(answer) {
                Some(event) => event,
                None => return Task::none(),
            },
            other if self.native_origin.is_some() && other.blocked_by_native() => {
                return Task::none();
            }
            other => other,
        };
        let previous = self.current();
        let id = previous.id;
        let heading = previous.heading();
        let notice = previous.notice_height();
        let visible = self.sidebar && !self.files_visible && previous.diagram_draft.is_none();
        let path = previous.file.path.clone();
        let next = self.next;
        let tab_count = self.tabs.len();
        let capture = self.smoke_pending
            && previous.file.path.is_some()
            && matches!(&event, Event::Tab(tab, Message::Frame(frame))
                if *tab == id && frame.revision != 0 && frame.revision == previous.revision);
        #[cfg(target_os = "linux")]
        let refresh = matches!(event, Event::GlobalMenu(Some(_)));
        #[cfg(target_os = "linux")]
        let language = crate::i18n::english();
        let origin = history::tracks(&event).then(|| history::Position::of(previous));
        let disk = matches!(event, Event::Disk(_));
        let refresh_antora = match &event {
            Event::Project(project::Command::Refresh) => true,
            Event::Disk(paths) => paths.iter().any(|p| {
                matches!(
                    p.file_name().and_then(|n| n.to_str()),
                    Some("antora.yml" | "antora-playbook.yml" | "antora-playbook.yaml")
                ) || self.antora.catalog.as_ref().is_some_and(|c| {
                    c.book.as_ref() == Some(p)
                        || c.items.contains_key(p)
                        || (!c.directories.contains(p)
                            && p.parent().is_some_and(|d| c.directories.contains(d)))
                })
            }),
            _ => false,
        };
        let refresh_git = matches!(event, Event::Project(project::Command::Refresh))
            || matches!(&event,Event::Disk(paths) if self.git.relevant(paths));
        let reconcile = match &event {
            Event::Disk(paths) if !refresh_antora => self.antora_disk(paths),
            _ => Task::none(),
        };
        let modal = self.picture.is_some() || self.project_search.open || self.manage.is_some();
        let mut task = self.handle(event);
        task = Task::batch([
            task,
            reconcile,
            self.sync_antora(refresh_antora),
            if modal && self.picture.is_none() && !self.project_search.open && self.manage.is_none()
            {
                self.restore_antora_scroll()
            } else {
                Task::none()
            },
            self.sync_windows(id),
        ]);
        task = Task::batch([task, self.sync_git(refresh_git)]);
        if self.diagnostics.active {
            if self.current().id != id && !self.current().problems_open {
                let _ = self.tabs[self.active].problems(crate::problems::Problems::Toggle);
            }
            task = Task::batch([task, self.sync_diagnostics(disk)]);
        }
        if let Some(from) = origin
            && self.index(id).is_some()
        {
            let to = history::Position::of(self.current());
            self.tab_history.record(from, to);
        }
        #[cfg(target_os = "linux")]
        if (refresh || language != crate::i18n::english() || self.history.changed)
            && let Some(bus) = &self.menu_bus
        {
            task = Task::batch([
                task,
                menu::linux::update(bus.clone(), self.document, self.history.clone()),
            ]);
        }
        self.flush_history();
        if capture {
            self.smoke_pending = false;
            return smoke::capture(self);
        }
        let active = self.current().id;
        if active != id {
            if let Some(previous) = self.index(id)
                && self.windows.pin != Some(id)
            {
                self.tabs[previous].buffers = Default::default();
            }
            if active < next {
                self.tabs[self.active].buffers = self.buffers(active);
            }
        }
        let removed_draft = active == id
            && tab_count > self.tabs.len()
            && self.current().book.is_some()
            && !self.current().buffers.is_empty();
        if removed_draft {
            task = Task::batch([task, self.refresh_resources()]);
        }
        task = Task::batch([task, self.sync_terms(), self.sync_book()]);
        if active >= next {
            self.enable_initial_diagrams();
        }
        let tab = &mut self.tabs[self.active];
        if id == active && notice != tab.notice_height() {
            tab.render_document();
            tab.send_viewport();
        }
        // New tabs already started a parse with a fresh snapshot in add().
        let changed_path = active == id && path != tab.file.path;
        let returning = active != id && active < next;
        if changed_path {
            task = Task::batch([
                task,
                self.diagram_preferences
                    .configure(self.project.root.as_deref(), tab, false),
            ]);
        }
        if changed_path && self.project.root.is_some() {
            task = Task::batch([task, self.project.update(project::Command::Refresh)]);
        }
        if tab.file.path.is_some()
            && (changed_path
                || returning
                    && (tab.book.is_some()
                        || tab.text.contains("include::")
                        || tab.text.contains("image:")))
        {
            task = Task::batch([task, route(active, tab.refresh())]);
        }
        if !self.sidebar || self.files_visible || tab.diagram_draft.is_some() {
            return task;
        }
        let scroll = if tab.id != id || !visible {
            tab.restore_tree()
        } else if heading != tab.heading() {
            tab.follow_heading()
        } else {
            return task;
        };
        Task::batch([task, route(tab.id, scroll)])
    }

    pub(crate) fn item_actions(path: &std::path::Path, directory: bool) -> Event {
        Event::Manage(manage::Action::Open(path.to_owned(), directory))
    }

    fn paste_image(
        &mut self,
        paste: std::sync::Arc<crate::clipboard::Paste>,
        path: Option<PathBuf>,
    ) -> Task<Event> {
        let tab = &mut self.tabs[self.active];
        let before = tab.revision;
        let Some(task) = tab.insert_clipboard_image(&paste, path) else {
            let picker = rfd::AsyncFileDialog::new()
                .set_title(tr(
                    "Сохранить изображение из буфера",
                    "Save clipboard image",
                ))
                .add_filter("PNG", &["png"])
                .set_file_name("clipboard.png");
            return self.destination(picker, move |path| Event::Clipboard(paste.clone(), path));
        };
        let task = route(tab.id, task);
        if tab.revision != before && self.project.root.is_some() {
            return Task::batch([task, self.project.update(project::Command::Refresh)]);
        }
        task
    }

    fn handle(&mut self, event: Event) -> Task<Event> {
        if let Event::Antora(action) = event {
            return self.antora_action(action);
        }
        if let Event::Window(action) = event {
            return self.window_action(action);
        }
        if let Event::Inspect(action) = event {
            match action {
                inspect::Action::Close => self.viewer = None,
                inspect::Action::Zoom(step) => {
                    if let Some(viewer) = &mut self.viewer {
                        viewer.zoom(step)
                    }
                }
            }
            return Task::none();
        }
        if self.viewer.is_some() && !self.windows.detached()
            || self.git.panel.is_some()
            || self.manage.is_some()
            || self.picture.is_some()
            || self.report.is_some()
            || self.config_dialog.is_some()
            || self.preferences.is_some()
            || self.comparison.is_some()
            || self.export.is_some()
            || self.quick.is_some()
            || self.project_search.open
        {
            match event {
                Event::Compare(action) => return self.comparison_action(action),
                Event::Manage(action) if self.manage.is_some() => {
                    return self.manage_action(action);
                }
                Event::ResultStep(back) if self.quick.is_some() => {
                    return self.quick_action(quick::Action::Step(back));
                }
                Event::ResultStep(back) if self.project_search.open => {
                    return self.search_project(project_search::Action::Step(back));
                }
                Event::SearchProject(action) if self.project_search.open => {
                    return self.search_project(action);
                }
                Event::Quick(action) if self.quick.is_some() => return self.quick_action(action),
                Event::Report(action) => return self.report_action(action),
                Event::Config(action) if self.config_dialog.is_some() => {
                    return self.configure(action);
                }
                Event::Preferences(action) if self.preferences.is_some() => {
                    return self.preferences(action);
                }
                Event::DismissDialog
                    if self.preferences.as_ref().is_some_and(|d| d.terms.is_some()) =>
                {
                    return self.preferences(session::Action::CloseTerms);
                }
                Event::DismissDialog | Event::Export(export::Action::Close) | Event::Quit => {
                    if self.project_search.busy || self.export.as_ref().is_some_and(|d| d.busy) {
                        return Task::none();
                    }
                    self.picture = None;
                    self.viewer = None;
                    self.manage = None;
                    self.quick = None;
                    self.project_search.close();
                    self.comparison = None;
                    self.git.panel = None;
                    self.export = None;
                    self.config_dialog = None;
                    self.report = None;
                    self.preferences = None;
                    if matches!(event, Event::Quit) {
                        return self.handle(Event::Quit);
                    }
                    return Task::none();
                }
                Event::Export(mut action) if self.export.is_some() => {
                    if let export::Action::Done(Ok(message)) = &mut action
                        && let Some(dialog) = self.export.as_ref().filter(|d| d.busy)
                    {
                        self.export_preferences.remember(dialog);
                        if let Err(e) = self.save_session(self.current().id) {
                            message.push_str(&ui_format!(
                                "\nНе удалось сохранить параметры экспорта. {e}",
                                "\nCould not save export settings. {e}"
                            ));
                        }
                    }
                    let source = self.export_source();
                    let dialog = self.export.as_ref().unwrap();
                    if !dialog.busy {
                        match action {
                            export::Action::Template => {
                                let picker = rfd::AsyncFileDialog::new()
                                    .set_title(tr("Шаблон Word", "Word template"))
                                    .add_filter("Word", &["docx", "dotx"]);
                                return self.pick(picker, |path| {
                                    Event::Export(export::Action::TemplateSelected(path))
                                });
                            }
                            export::Action::Save => {
                                let picker = dialog.save_dialog(source.map(|i| &self.tabs[i]));
                                return self.destination(picker, |path| {
                                    Event::Export(export::Action::SaveTo(path))
                                });
                            }
                            _ => {}
                        }
                    }
                    let (buffers, open) = if matches!(action, export::Action::SaveTo(_)) {
                        (
                            self.buffers(source.map_or(0, |i| self.tabs[i].id)),
                            self.tabs
                                .iter()
                                .filter_map(|t| t.file.path.clone())
                                .collect::<Vec<_>>(),
                        )
                    } else {
                        Default::default()
                    };
                    return self.export.as_mut().unwrap().update(
                        action,
                        source.map(|i| &self.tabs[i]),
                        buffers,
                        &open,
                    );
                }
                Event::Tab(
                    _,
                    Message::File(_)
                    | Message::Follow(_)
                    | Message::Term(..)
                    | Message::Document(_)
                    | Message::ClipboardImage(..)
                    | Message::Editor(_),
                ) => {
                    return Task::none();
                }
                Event::Git(_)
                | Event::Tab(..)
                | Event::Diagnostics(_)
                | Event::Disk(_)
                | Event::Tick
                | Event::ResourcesChanged(..)
                | Event::Checked(_)
                | Event::Resize(_)
                | Event::LinkMode(_)
                | Event::Release
                | Event::Project(project::Command::Loaded(..)) => {}
                #[cfg(target_os = "linux")]
                Event::GlobalMenu(_) => {}
                #[cfg(target_os = "macos")]
                Event::Finder => {}
                _ => return Task::none(),
            }
        }
        match event {
            #[cfg(target_os = "macos")]
            Event::Finder => return self.finder_events(),
            Event::Antora(_) | Event::Window(_) | Event::Inspect(_) | Event::Native(_) => {
                unreachable!()
            }
            Event::SaveTo(cmd, path) => return self.file_command_to(cmd, Some(path)),
            Event::ReloadConfirmed => return self.reload(true),
            Event::Tick => return self.tick(true),
            Event::Git(a) => return self.git_event(a),
            Event::Tab(id, Message::GitLine(line)) => {
                if id == self.current().id {
                    if let Some(index) = line {
                        self.show_hunk(index)
                    } else {
                        return self.git_command(git::Command::Files);
                    }
                }
                return Task::none();
            }
            Event::ResourcesChanged(id, revision) => {
                if let Some(index) = self.index(id)
                    && (index == self.active || index == self.preview_index())
                    && self.tabs[index].revision == revision
                {
                    return self.refresh_at(index);
                }
            }
            Event::Diagnostics(a) => return self.diagnostics_action(a),
            Event::Disk(paths) => {
                if self
                    .project
                    .root
                    .as_ref()
                    .is_some_and(|root| paths.contains(&root.join(terms::PROJECT)))
                {
                    self.reload_terms();
                }
                if self.config_dialog.is_none()
                    && self
                        .project
                        .root
                        .as_ref()
                        .is_some_and(|root| paths.contains(&root.join(config::NAME)))
                {
                    self.reload_config();
                }
                self.diagnostics.changed(&paths);
                if self.document {
                    for tab in &self.tabs {
                        let Some(path) = &tab.file.path else { continue };
                        let direct = paths.contains(path);
                        if direct || path.parent().is_some_and(|dir| paths.contains(dir)) {
                            *self.pending_checks.entry(tab.id).or_default() |= direct;
                        }
                    }
                }
                let preview = self.preview_index();
                let extra = if preview != self.active {
                    self.check_at(preview, &paths)
                } else {
                    Task::none()
                };
                let files = Task::batch([self.tick(false), self.check_resources(&paths), extra]);
                if self.sidebar && self.files_visible {
                    return Task::batch([files, self.project.changed(&paths)]);
                }
                return files;
            }
            Event::Checked(report) => {
                self.checked(report);
                return self.tick(false);
            }
            Event::DismissDialog
            | Event::Compare(_)
            | Event::Export(_)
            | Event::Report(_)
            | Event::Config(_)
            | Event::Preferences(_)
            | Event::Quick(_)
            | Event::ResultStep(_)
            | Event::SearchProject(_) => {}
            Event::Tab(id, Message::Problems(crate::problems::Problems::Scope(active)))
                if id == self.current().id =>
            {
                self.diagnostics.select(active, false);
            }
            Event::Tab(id, Message::Problems(crate::problems::Problems::ProjectSpelling))
                if id == self.current().id =>
            {
                self.diagnostics.select(true, true);
            }
            Event::Tab(
                id,
                Message::Problems(cmd @ crate::problems::Problems::ProjectGo { .. }),
            ) if id == self.current().id => return self.project_jump(cmd),
            Event::Tab(id, Message::TableCsv(data)) => {
                if id == self.current().id && !self.current().prompting() {
                    let picker = export::csv_dialog(self.current().file.path.as_deref());
                    return self.destination(picker, move |path| Event::Csv(data.clone(), path));
                }
                return Task::none();
            }
            Event::Csv(data, path) => {
                if !self.current().prompting() {
                    let open: Vec<_> = self
                        .tabs
                        .iter()
                        .filter_map(|tab| tab.file.path.clone())
                        .collect();
                    if let Err(e) = export::table_csv(path, &open, &data) {
                        self.tabs[self.active].file.error = Some(e);
                    }
                }
                return Task::none();
            }
            Event::Tab(id, Message::Term(request, scope)) => {
                return self.accept_word(id, request, scope);
            }
            Event::Tab(id, Message::Diagram(action)) => {
                if self.current().id == id {
                    return self.diagram_settings(action);
                }
            }
            Event::Tab(id, message) => {
                if let Some(i) = self.index(id) {
                    if let Message::Frame(frame) = &message
                        && let Some(index) = frame.antora_page
                        && i == self.preview_index()
                        && !self.current().prompting()
                        && !self.tabs[i].parsing
                        && self.tabs[i].revision == frame.revision
                        && let Some((path, anchor)) =
                            self.tabs[i].analysis.antora_pages.get(index).cloned()
                    {
                        return self.antora_action(antora::Action::Open(path, anchor));
                    }
                    if let Message::Frame(frame) = &message
                        && let Some(picture) = &frame.picture
                        && i == self.preview_index()
                        && !self.tabs[i].output.hidden()
                        && !self.tabs[i].parsing
                        && !self.current().prompting()
                        && self.tabs[i].revision == frame.revision
                    {
                        self.viewer = Some(inspect::Viewer::new(id, picture));
                    }
                    if let Message::Frame(frame) = &message
                        && let Some(byte) = frame.jump
                        && i == self.preview_index()
                        && !self.current().prompting()
                        && !self.tabs[i].parsing
                        && self.tabs[i].revision == frame.revision
                    {
                        if i != self.active {
                            self.select(i);
                        }
                        let focus = if self.windows.detached() {
                            self.windows
                                .main
                                .map_or_else(Task::none, iced::window::gain_focus)
                        } else {
                            Task::none()
                        };
                        if let Some(dest) = self
                            .current()
                            .analysis
                            .book
                            .as_ref()
                            .and_then(|m| m.destination(byte))
                            .cloned()
                        {
                            return Task::batch([focus, self.jump_to_book(dest, true)]);
                        }
                        return Task::batch([focus, route(id, self.tabs[i].update(message))]);
                    }
                    if let Message::Navigate(crate::navigation::Navigation::BookGo {
                        revision,
                        index,
                    }) = &message
                    {
                        let tab = self.current();
                        if i == self.active
                            && tab.book_tree
                            && !tab.parsing
                            && !tab.prompting()
                            && *revision == tab.revision
                            && let Some(h) = tab.analysis.headings(true).get(*index)
                        {
                            if let Some(dest) = h.destination.clone() {
                                return self.jump_to_book(dest, false);
                            }
                            let line = h.line;
                            return route(id, self.tabs[i].go_to((line, 0)));
                        }
                        return Task::none();
                    }
                    if let Message::Follow(index) = message {
                        if i == self.active {
                            return self.follow_link(index);
                        }
                        return Task::none();
                    }
                    if let Message::ClipboardImage(ref paste) = message {
                        if i != self.active || self.current().prompting() {
                            return Task::none();
                        }
                        return self.paste_image(paste.clone(), None);
                    }
                    if let Message::File(cmd) = message {
                        if i == self.active {
                            return self.file_command(cmd);
                        }
                    } else {
                        return route(id, self.tabs[i].update(message));
                    }
                }
            }
            Event::File(_) if self.current().diagram_draft.is_some() => {}
            Event::Quit if self.current().diagram_draft.is_some() => {
                self.tabs[self.active].diagram_draft = None;
                return self.handle(Event::Quit);
            }
            Event::File(cmd) => {
                self.menu_slot = !self.menu_slot;
                return self.file_command(cmd);
            }
            #[cfg(target_os = "linux")]
            Event::GlobalMenu(bus) => {
                let active = bus.is_some();
                self.menu_bus = bus;
                if active != self.global_menu {
                    self.global_menu = active;
                    self.size.height += if active { menu::HEIGHT } else { -menu::HEIGHT };
                    self.resize_current();
                }
            }
            Event::Resize(size) => {
                self.size = Size::new(
                    size.width,
                    (size.height - HEIGHT - if self.global_menu { 0. } else { menu::HEIGHT })
                        .max(1.),
                );
                self.resize_current();
            }
            Event::LinkMode(on) => self.show_links = on,
            Event::Release => {
                self.dragging = None;
                self.antora.dragging = None;
            }
            Event::Project(cmd @ project::Command::Loaded(..)) => return self.project.update(cmd),
            _ if self.current().prompting() => {}
            Event::Section(cmd) => return self.edit_section(cmd, None),
            Event::Extract(cmd, path) => return self.edit_section(cmd, Some(path)),
            Event::Folder(path) => return self.set_folder(Some(path)),
            Event::Style(path) => {
                let tab = &mut self.tabs[self.active];
                tab.preview_css = Some(path);
                return route(tab.id, tab.refresh_preview(true));
            }
            Event::Clipboard(paste, path) => return self.paste_image(paste, Some(path)),
            Event::Resource(kind, path) => {
                let tab = &mut self.tabs[self.active];
                if let Some(name) =
                    tab.file
                        .resource_path(kind, tab.analysis.images_dir.as_deref(), path)
                {
                    return route(
                        tab.id,
                        tab.update(Message::Document(crate::document::Input::Resource(
                            kind,
                            Some(name),
                        ))),
                    );
                }
            }
            Event::Manage(action) => return self.manage_action(action),
            Event::Reopen(kind, path) => return self.reopen(kind, path),
            Event::DropPath(path) if path.is_dir() => return self.set_folder(Some(path)),
            Event::DropPath(path) if files::is_image(&path) => {
                return self.handle(Event::Project(project::Command::Image(path)));
            }
            Event::DropPath(path) | Event::Project(project::Command::Open(path)) => {
                return self.open(path);
            }
            Event::Project(project::Command::Image(path)) => {
                use crate::document::{Input, Resource};
                let tab = &mut self.tabs[self.active];
                if !tab.can_insert_image() {
                    return Task::none();
                }
                if let Some(name) = tab.file.resource_path(
                    Resource::Image,
                    tab.analysis.images_dir.as_deref(),
                    path,
                ) {
                    return route(
                        tab.id,
                        tab.update(Message::Document(Input::Resource(
                            Resource::Image,
                            Some(name),
                        ))),
                    );
                }
            }
            Event::Project(project::Command::Refresh) => {
                if self.config_dialog.is_none() {
                    self.reload_config();
                }
                return self.project.update(project::Command::Refresh);
            }
            Event::Project(cmd) => return self.project.update(cmd),
            Event::Menu(action) => {
                self.menu_slot = !self.menu_slot;
                use menu::Action::*;
                return match action {
                    Diagrams => self.diagram_settings(crate::diagrams::Action::Open),
                    Preview(mode) => self.change_mode(mode),
                    Git(cmd) => self.git_command(cmd),
                    ReopenTab => self.reopen_tab(),
                    Travel(back) => self.travel(back),
                    CloseOthers | CloseRight => {
                        self.close_group(self.current().id, matches!(action, CloseRight))
                    }
                    Problems(cmd @ crate::problems::Problems::Typo(_))
                        if self.diagnostics.spelling =>
                    {
                        self.project_jump(cmd)
                    }
                    Problems(cmd @ crate::problems::Problems::Next(_))
                        if self.diagnostics.active =>
                    {
                        return self.project_jump(cmd);
                    }
                    Definition | References | RenameAnchor => self.anchor_command(action),
                    ProjectSearch | ProjectReplace if !self.document => Task::none(),
                    ProjectSearch | ProjectReplace => {
                        let folder = if self.project.root.is_none() {
                            self.handle(Event::Menu(OpenFolder))
                        } else {
                            Task::none()
                        };
                        if self.project.root.is_none() {
                            return folder;
                        }
                        Task::batch([
                            folder,
                            self.show_project_search(matches!(action, ProjectReplace), None),
                        ])
                    }
                    Quick(prefix) => self.show_quick(prefix),
                    ProjectReport => {
                        let task = if self.project.root.is_none() {
                            self.handle(Event::Menu(OpenFolder))
                        } else {
                            Task::none()
                        };
                        Task::batch([task, self.show_report()])
                    }
                    ProjectSettings | CreateProjectFile => {
                        let task = if self.project.root.is_none() {
                            self.handle(Event::Menu(OpenFolder))
                        } else {
                            Task::none()
                        };
                        let dialog = self.show_config();
                        if matches!(action, CreateProjectFile) {
                            let _ = self.configure(config::Action::Create);
                        }
                        Task::batch([task, dialog])
                    }
                    Preferences => {
                        self.preferences = Some(session::Dialog {
                            settings: self.settings,
                            snippets: self
                                .snippets
                                .iter()
                                .map(|(name, body)| {
                                    (
                                        name.clone(),
                                        iced::widget::text_editor::Content::with_text(body),
                                    )
                                })
                                .collect(),
                            spelling: self.spelling.config.clone(),
                            spell_error: None,
                            catalog: false,
                            terms: None,
                            project: self.project.root.is_some(),
                            browser: session::Browser::new(self.state_path.as_deref()),
                            installing: None,
                        });
                        Task::none()
                    }
                    Export => {
                        self.export = Some(
                            self.export_preferences
                                .dialog(self.current(), self.project.root.as_deref()),
                        );
                        Task::none()
                    }
                    File(cmd) => self.file_command(cmd),
                    ClearRecent(kind) => {
                        self.history.clear(kind);
                        Task::none()
                    }
                    Style(true) if self.current().document.is_some() => {
                        let mut picker = rfd::AsyncFileDialog::new().add_filter("CSS", &["css"]);
                        if let Some(parent) = self
                            .current()
                            .file
                            .path
                            .as_deref()
                            .and_then(std::path::Path::parent)
                        {
                            picker = picker.set_directory(parent);
                        }
                        self.pick(picker, Event::Style)
                    }
                    Pick(kind) if self.current().document.is_some() => {
                        let tab = &mut self.tabs[self.active];
                        let Some(picker) = tab
                            .file
                            .resource_dialog(kind, tab.analysis.images_dir.as_deref())
                        else {
                            return Task::none();
                        };
                        self.pick(picker, move |path| Event::Resource(kind, path))
                    }
                    OpenFolder => {
                        let mut dialog = rfd::AsyncFileDialog::new()
                            .set_title(tr("Открыть папку проекта", "Open project folder"));
                        if let Some(dir) = self
                            .project
                            .root
                            .as_deref()
                            .or_else(|| self.current().file.path.as_deref()?.parent())
                        {
                            dialog = dialog.set_directory(dir);
                        }
                        self.native(
                            move |win| Task::future(dialog.set_parent(win).pick_folder()),
                            |folder| Event::Folder(folder.path().to_owned()),
                        )
                    }
                    CloseFolder => self.set_folder(None),
                    BookOutline if self.current().book.is_none() => {
                        self.tabs[self.active].file.error=Some(tr(
                            "Назначьте главный документ проекта и откройте его или одну из глав.",
                            "Set the project’s main document and open it or one of its chapters.",
                        ).to_owned());
                        Task::none()
                    }
                    Antora => {
                        self.sidebar = !self.sidebar || !self.antora.visible;
                        self.antora.visible = true;
                        self.files_visible = true;
                        self.book_tree = false;
                        self.resize_current();
                        Task::none()
                    }
                    Files | Outline | BookOutline => {
                        let tree = matches!(action, BookOutline);
                        let files = matches!(action, Files);
                        self.sidebar = !self.sidebar
                            || self.antora.visible
                            || self.files_visible != files
                            || self.book_tree != tree;
                        self.antora.visible = false;
                        self.book_tree = tree;
                        self.files_visible = files;
                        self.resize_current();
                        if files && self.sidebar {
                            self.project.update(project::Command::Refresh)
                        } else {
                            Task::none()
                        }
                    }
                    Quit => self.handle(Event::Quit),
                    Cycle(back) => self.handle(Event::Cycle(back)),
                    _ => route(
                        self.current().id,
                        menu::edit(&mut self.tabs[self.active], action),
                    ),
                };
            }
            Event::CopyPreview => {
                if let Some(selected) = &self.current().page.selection {
                    return iced::clipboard::write(selected.clone());
                }
            }
            Event::Quit => {
                self.dragging = None;
                self.closing = Some(history::Closing {
                    active: self.current().id,
                    group: None,
                    prompts: self
                        .tabs
                        .iter()
                        .rev()
                        .filter(|t| t.file.dirty)
                        .map(|t| t.id)
                        .collect(),
                });
                return self.next_prompt();
            }
            Event::CloseGroup(id, right) => return self.close_group(id, right),
            Event::Close(id) => {
                if let Some(i) = self.index(id) {
                    return self.close(i);
                }
            }
            Event::Cycle(back) => {
                let n = self.tabs.len();
                self.select((self.active + if back { n - 1 } else { 1 }) % n);
            }
            Event::Select(i) => self.select(i),
            Event::Press(id) => {
                if let Some(i) = self.index(id) {
                    self.select(i);
                    self.dragging = Some(id);
                }
            }
            Event::Hover(id) => {
                if let Some(from) = self.dragging.and_then(|id| self.index(id))
                    && let Some(to) = self.index(id)
                    && from != to
                {
                    let tab = self.tabs.remove(from);
                    self.tabs.insert(to, tab);
                    self.active = to;
                }
            }
        }
        Task::none()
    }

    pub fn subscription(&self) -> Subscription<Event> {
        let tagged = |id| {
            Subscription::run(preview_frames)
                .with(id)
                .map(|(id, m)| Event::Tab(id, m))
        };
        Subscription::batch([
            Subscription::batch(self.tabs.iter().map(|t| tagged(t.id))),
            self.watches(),
            if self.document && self.settings.backups {
                Subscription::run(monitor::ticks)
            } else {
                Subscription::none()
            },
            if self.viewer.is_some() && !self.windows.detached()
                || self.windows.focused
                || self.manage.is_some()
                || self.picture.is_some()
            {
                Subscription::none()
            } else if self.project_search.open || self.quick.is_some() {
                result_keys()
            } else {
                self.current()
                    .search_subscription()
                    .with(self.current().id)
                    .map(|(id, m)| Event::Tab(id, m))
            },
            windows::events(),
            iced::event::listen_with(links::modifiers),
            if self.viewer.is_some() && (!self.windows.detached() || self.windows.focused) {
                iced::event::listen_with(inspect::keys)
            } else if self.windows.focused {
                iced::event::listen_with(windows::keys)
            } else if self.picture.is_some() {
                iced::event::listen_with(links::dismiss)
            } else if self.quick.is_some() || self.project_search.open {
                Subscription::none()
            } else if self.report.is_some()
                || self.config_dialog.is_some()
                || self.preferences.is_some()
                || self.git.panel.is_some()
                || self.comparison.is_some()
                || self.export.is_some()
                || self.manage.is_some()
            {
                iced::event::listen_with(|event, _, _| match event {
                    iced::Event::Keyboard(keyboard::Event::KeyPressed {
                        key: keyboard::Key::Named(keyboard::key::Named::Escape),
                        ..
                    }) => Some(Event::DismissDialog),
                    _ => None,
                })
            } else {
                iced::event::listen_with(shortcut)
            },
        ])
    }

    fn strip(&self) -> Element<'_, Event> {
        let capacity = ((self.size.width - 108.) / WIDTH).floor().max(1.) as usize;
        let first = self.active.saturating_sub(capacity - 1);
        let mut bar = row![].spacing(2).align_y(iced::Alignment::Center);
        if self.tabs.len() > capacity {
            for (arrow, back) in [("‹", true), ("›", false)] {
                bar = bar.push(
                    button(arrow)
                        .style(button::text)
                        .on_press(Event::Cycle(back)),
                );
            }
        }
        for (i, t) in self.tabs.iter().enumerate().skip(first).take(capacity) {
            let id = t.id;
            let name = self.antora_tab_name(i).unwrap_or_else(|| t.display_name());
            let mut short: String = name.graphemes(true).take(16).collect();
            if short.len() < name.len() {
                short.push('…')
            }
            let caption = format!(
                "{}{short}",
                if t.file.external.is_some() {
                    "! "
                } else if t.file.dirty {
                    "● "
                } else {
                    ""
                }
            );
            let label = mouse_area(
                container(
                    text(caption)
                        .size(13)
                        .wrapping(iced::widget::text::Wrapping::None),
                )
                .clip(true)
                .center_y(32)
                .width(Length::Fill),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Event::Press(id));
            let close = button("×")
                .padding([3, 8])
                .style(button::text)
                .on_press(Event::Close(id));
            let bg = if i == self.active {
                appearance::choose(Color::WHITE, appearance::BASE)
            } else {
                appearance::choose(Color::from_rgb8(228, 233, 241), appearance::RAISED)
            };
            let item = mouse_area(
                container(row![label, close].align_y(iced::Alignment::Center))
                    .padding([0, 5])
                    .width(WIDTH - 2.)
                    .style(move |_| container::background(bg)),
            )
            .on_enter(Event::Hover(id))
            .on_middle_press(Event::Close(id));
            let others = self.tabs.len() > 1;
            let right = i + 1 < self.tabs.len();
            let reopen = self.tab_history.can_reopen();
            let full = t
                .file
                .path
                .as_ref()
                .map_or(name, |p| p.display().to_string());
            let hint = tooltip(item, text(full).size(13), tooltip::Position::Bottom)
                .style(container::rounded_box);
            bar = bar.push(iced_aw::ContextMenu::new(hint, move || {
                history::context(id, others, right, reopen)
            }));
        }
        bar = bar.push(
            button("+")
                .style(button::text)
                .on_press(Event::File(Command::New)),
        );
        mouse_area(
            container(bar)
                .padding([0, 6])
                .center_y(HEIGHT)
                .width(Length::Fill)
                .style(|_| {
                    container::background(appearance::choose(
                        Color::from_rgb8(211, 219, 230),
                        iced::color!(0x11111b),
                    ))
                }),
        )
        .on_scroll(|delta| {
            Event::Cycle(match delta {
                mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => {
                    y > 0.
                }
            })
        })
        .into()
    }

    pub fn view(&self) -> Element<'_, Event> {
        let t = self.current();
        if let Some(path) = &self.picture {
            return links::picture(path);
        }
        if let Some(dialog) = &self.manage {
            return dialog.view();
        }
        if self.project_search.open {
            return self.project_search.view(self.size.height);
        }
        if let Some(dialog) = &self.quick {
            return dialog.view(t, self.size.height);
        }
        if let Some(dialog) = &self.report {
            return dialog.view();
        }
        if let Some(dialog) = &self.config_dialog {
            return dialog.view();
        }
        if let Some(dialog) = &self.preferences {
            return dialog.view();
        }
        if let Some(dialog) = &self.git.panel {
            return dialog.view(self);
        }
        if let Some(dialog) = &self.comparison {
            return dialog.view();
        }
        if let Some(dialog) = &self.export {
            return dialog.view(t);
        }
        let id = t.id;
        let pane = keyed_column([(
            id,
            t.view_with_links(
                self.show_links,
                (self.document && self.project.root.is_some()).then_some(&self.diagnostics),
            )
            .map(move |m| Event::Tab(id, m)),
        )])
        .height(Length::Fill)
        .width(Length::Fill);
        if t.diagram_draft.is_some() {
            return pane.into();
        }
        let workspace = {
            // Keep the tab strip and editor at stable positions in the widget tree.
            // iced_aw stores the open popup in its widget tree. Switching slots
            // discards that state on Escape without resetting the editor.
            let bar = if self.global_menu {
                iced::widget::Space::new().into()
            } else if self.menu_slot {
                row![menu::bar(t, &self.history)].into()
            } else {
                menu::bar(t, &self.history)
            };
            let sidebar: Element<'_, Event> = if self.sidebar {
                let width = self.sidebar_width();
                t.sidebar(
                    width,
                    self.antora.catalog.is_some(),
                    self.antora.visible && self.antora.catalog.is_some(),
                    self.files_visible.then(|| {
                        if self.antora.visible
                            && let Some(catalog) = &self.antora.catalog
                        {
                            return self.antora_view(catalog, width);
                        }
                        let tree = self.project.view(width, &self.tabs, self.active);
                        if self.config.error.is_some() {
                            column![
                                button(text(tr("Проверить настройки", "Check settings")).size(13))
                                    .style(button::danger)
                                    .on_press(Event::Menu(menu::Action::ProjectSettings)),
                                tree
                            ]
                            .width(width)
                            .into()
                        } else {
                            tree
                        }
                    }),
                )
            } else {
                iced::widget::Space::new().into()
            };
            let body = column![t.breadcrumbs(!self.sidebar), pane].width(Length::Fill);
            let offer = self.antora.offer.as_ref().map(|root| {
                row![
                    button(
                        text(format!(
                            "{} · {}",
                            tr("Открыть проект Antora", "Open Antora project"),
                            root.display()
                        ))
                        .size(14)
                    )
                    .on_press(Event::Antora(antora::Action::Accept)),
                    button("×").on_press(Event::Antora(antora::Action::Dismiss))
                ]
            });
            column![
                bar,
                self.strip(),
                offer,
                row![sidebar, body].height(Length::Fill)
            ]
            .into()
        };
        let prompt = t
            .prompting()
            .then(|| t.prompt().map(move |m| Event::Tab(id, m)));
        modal::view(workspace, prompt)
    }
}

fn result_keys() -> Subscription<Event> {
    iced::event::listen_with(|event, _, _| {
        use keyboard::{Key, key::Named};
        let iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            repeat,
            modifiers,
            ..
        }) = event
        else {
            return None;
        };
        if !repeat && modifiers == keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT {
            let replacing = match key.as_ref() {
                Key::Character("h" | "р") => true,
                Key::Character("f" | "а") => false,
                _ => return None,
            };
            return Some(Event::SearchProject(project_search::Action::Mode(
                replacing,
            )));
        }
        let Key::Named(key) = key else {
            return None;
        };
        match key {
            Named::Enter if !repeat => {
                Some(Event::SearchProject(project_search::Action::ReferenceEnter))
            }
            Named::ArrowUp | Named::ArrowDown => Some(Event::ResultStep(key == Named::ArrowUp)),
            Named::Tab if !modifiers.command() && !modifiers.alt() => Some(Event::SearchProject(
                project_search::Action::Tab(modifiers.shift()),
            )),
            Named::Escape => Some(Event::DismissDialog),
            _ => None,
        }
    })
}

fn shortcut(
    event: iced::Event,
    status: iced::event::Status,
    id: iced::window::Id,
) -> Option<Event> {
    use keyboard::{Key, key::Named};
    match &event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(key @ (Named::ArrowUp | Named::ArrowDown)),
            modifiers,
            ..
        }) if *modifiers == keyboard::Modifiers::ALT => {
            return Some(Event::Menu(menu::Action::Git(git::Command::Next(
                *key == Named::ArrowUp,
            ))));
        }
        iced::Event::Window(iced::window::Event::FileDropped(path)) => {
            return Some(Event::DropPath(path.clone()));
        }
        iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
        | iced::Event::Window(iced::window::Event::Unfocused) => return Some(Event::Release),
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(direction @ (Named::ArrowLeft | Named::ArrowRight)),
            modifiers,
            repeat: false,
            ..
        }) if *modifiers == keyboard::Modifiers::ALT => {
            return Some(Event::Menu(menu::Action::Travel(
                *direction == Named::ArrowLeft,
            )));
        }
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(key @ (Named::F2 | Named::F12)),
            modifiers,
            repeat: false,
            ..
        }) if !modifiers.command() && !modifiers.alt() && !modifiers.control() => {
            return match (*key, modifiers.shift()) {
                (Named::F2, false) => Some(Event::Menu(menu::Action::RenameAnchor)),
                (Named::F12, true) => Some(Event::Menu(menu::Action::References)),
                (Named::F12, false) => Some(Event::Menu(menu::Action::Definition)),
                _ => None,
            };
        }
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(key @ (Named::F7 | Named::F8)),
            modifiers,
            ..
        }) if !modifiers.command() && !modifiers.alt() => {
            return Some(Event::Menu(menu::Action::Problems(if *key == Named::F7 {
                crate::problems::Problems::Typo(modifiers.shift())
            } else {
                crate::problems::Problems::Next(modifiers.shift())
            })));
        }
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat: false,
            ..
        }) if modifiers.command() && !modifiers.alt() => match key.as_ref() {
            Key::Character("1" | "2" | "3") if !modifiers.shift() => {
                return windows::mode_key(key.as_ref());
            }
            Key::Named(Named::Tab) => return Some(Event::Cycle(modifiers.shift())),
            Key::Character("t" | "е") if modifiers.shift() => {
                return Some(Event::Menu(menu::Action::ReopenTab));
            }
            Key::Character("h" | "р") if modifiers.shift() => {
                return Some(Event::Menu(menu::Action::ProjectReplace));
            }
            Key::Character("f" | "а") if modifiers.shift() => {
                return Some(Event::Menu(menu::Action::ProjectSearch));
            }
            Key::Character("p" | "з") if !modifiers.shift() => {
                return Some(Event::Menu(menu::Action::Quick("")));
            }
            Key::Character("g" | "п") if !modifiers.shift() => {
                return Some(Event::Menu(menu::Action::Quick(":")));
            }
            Key::Character("o" | "щ") if modifiers.shift() => {
                return Some(Event::Menu(menu::Action::OpenFolder));
            }
            Key::Character("e" | "у") if modifiers.shift() => {
                return Some(Event::Menu(menu::Action::Files));
            }
            Key::Character("m" | "ь") if modifiers.shift() => {
                return Some(Event::Menu(menu::Action::Problems(
                    crate::problems::Problems::Toggle,
                )));
            }
            Key::Character("c" | "с") if !modifiers.shift() => return Some(Event::CopyPreview),
            Key::Character("b" | "и") if modifiers.shift() => {
                return Some(Event::Menu(menu::Action::Outline));
            }
            Key::Character("q" | "й") => return Some(Event::Quit),
            Key::Character("w" | "ц") => return Some(Event::File(Command::Close)),
            Key::Character(c) if c.len() == 1 && ("1"..="9").contains(&c) => {
                return Some(Event::Select((c.as_bytes()[0] - b'1') as usize));
            }
            _ => {}
        },
        _ => {}
    }
    match files::shortcut(event, status, id)? {
        Message::File(cmd) => Some(Event::File(cmd)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis, document::Input};
    use std::sync::Arc;
    fn edit(w: &mut Workspace, input: Input) {
        let _ = w.update(Event::Tab(w.current().id, Message::Document(input)));
    }
    #[test]
    fn dropping_paths_opens_projects_documents_and_image_references() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Мой документ.adoc");
        let image = temp.path().join("Снимок 1.PNG");
        std::fs::write(&path, "").unwrap();
        std::fs::write(&image, b"original").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let drop = |path| {
            shortcut(
                iced::Event::Window(iced::window::Event::FileDropped(path)),
                iced::event::Status::Ignored,
                iced::window::Id::unique(),
            )
            .unwrap()
        };
        let _ = w.update(drop(temp.path().to_owned()));
        assert_eq!(w.project.root.as_deref(), Some(temp.path()));
        let _ = w.update(drop(path.clone()));
        let _ = w.update(drop(image.clone()));
        assert_eq!(w.tabs.len(), 2);
        assert!(
            w.current().text.contains("image::Снимок 1.PNG[]"),
            "{}",
            w.current().text
        );
        assert_eq!(std::fs::read(image).unwrap(), b"original");
        let _ = w.update(Event::Select(0));
        let _ = w.update(drop(path));
        assert_eq!(w.tabs.len(), 2);
        assert!(w.current().file.dirty);
        edit(&mut w, Input::Undo(false));
        assert!(w.current().text.is_empty());
    }

    #[test]
    fn dropping_an_image_does_not_change_listing_contents() {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::untitled("----\ncode\n----"));
        edit(&mut w, Input::GoTo(1, 0));
        let _ = w.update(Event::DropPath("missing.png".into()));
        assert_eq!(w.current().text, "----\ncode\n----");
        assert!(w.current().file.error.is_none());
    }

    #[test]
    fn project_replace_and_outline_leave_unshifted_commands_to_the_editor() {
        use keyboard::{Key, Modifiers, key};
        for letter in ["b", "и", "h", "р"] {
            let press = |modifiers| {
                let key = Key::Character(letter.into());
                let event = iced::Event::Keyboard(keyboard::Event::KeyPressed {
                    modified_key: key.clone(),
                    key,
                    physical_key: key::Physical::Code(if matches!(letter, "h" | "р") {
                        key::Code::KeyH
                    } else {
                        key::Code::KeyB
                    }),
                    location: keyboard::Location::Standard,
                    modifiers,
                    text: None,
                    repeat: false,
                });
                shortcut(
                    event,
                    iced::event::Status::Ignored,
                    iced::window::Id::unique(),
                )
            };
            assert!(press(Modifiers::COMMAND).is_none());
            let action = press(Modifiers::COMMAND | Modifiers::SHIFT);
            if matches!(letter, "h" | "р") {
                assert!(matches!(
                    action,
                    Some(Event::Menu(menu::Action::ProjectReplace))
                ));
            } else {
                assert!(matches!(action, Some(Event::Menu(menu::Action::Outline))));
            }
        }
    }

    #[test]
    fn book_outline_navigates_from_local_preview_and_ignores_stale_clicks() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        let chapter = dir.path().join("chapter.adoc");
        std::fs::write(&main, "= Book\n\ninclude::chapter.adoc[]\n\n== End").unwrap();
        std::fs::write(&chapter, "== Chapter").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.open(chapter.clone());
        w.project.main = Some(main.clone());
        w.config.local = true;
        let _ = w.sync_book();
        let _ = w.update(Event::Menu(menu::Action::BookOutline));
        let t = &mut w.tabs[w.active];
        assert!(t.book_tree && t.local_preview);
        t.stale = false;
        let (id, revision) = (t.id, t.revision);
        let analysis = analysis::book::analyze(
            &t.text,
            Some(&chapter),
            t.buffers.clone(),
            Default::default(),
            t.book.as_deref(),
            true,
        );
        let _ = w.update(Event::Tab(
            id,
            Message::Parsed {
                revision,
                analysis: Arc::new(analysis),
                ms: 0.,
            },
        ));
        let click = |revision| {
            Event::Tab(
                id,
                Message::Navigate(crate::navigation::Navigation::BookGo { revision, index: 2 }),
            )
        };
        let _ = w.update(click(revision + 1));
        assert_eq!(w.current().file.path, Some(chapter));
        let _ = w.update(click(revision));
        assert_eq!(w.current().file.path, Some(main));
        assert_eq!(w.current().cursor_line, 4);
        assert!(w.current().book_tree);
        let _ = w.update(Event::Menu(menu::Action::Travel(true)));
        assert_eq!(w.current().id, id);
        assert!(w.current().local_preview);
    }

    #[test]
    fn book_export_selects_the_main_and_keeps_the_active_draft() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        let part = dir.path().join("part.adoc");
        std::fs::write(&main, "include::part.adoc[]").unwrap();
        std::fs::write(&part, "Saved").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.open(part.clone());
        w.project.main = Some(main.clone());
        edit(&mut w, Input::All);
        edit(&mut w, Input::Insert("Draft".into()));
        let _ = w.update(Event::Menu(menu::Action::Export));
        assert_eq!(w.export_source(), Some(w.active));
        let _ = w.update(Event::Export(export::Action::Book(true)));
        assert_eq!(w.export_source(), None);
        assert_eq!(w.buffers(0).as_slice(), [(part.clone(), "Draft".into())]);
        let _ = w.update(Event::DismissDialog);
        let _ = w.open(main);
        edit(&mut w, Input::Insert("Book".into()));
        let _ = w.update(Event::Select(0));
        let _ = w.update(Event::Menu(menu::Action::Export));
        let _ = w.update(Event::Export(export::Action::Book(true)));
        let index = w.export_source().unwrap();
        assert_eq!(index, 1);
        assert_eq!(
            w.buffers(w.tabs[index].id).as_slice(),
            [(part, "Draft".into())]
        );
    }

    #[test]
    fn returning_to_parent_refreshes_includes_without_saving_child() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        let part = dir.path().join("part.adoc");
        std::fs::write(&main, "include::part.adoc[]").unwrap();
        std::fs::write(&part, "original").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::read(main).unwrap());
        let revision = w.current().revision;
        let _ = w.add(File::read(part.clone()).unwrap());
        edit(&mut w, Input::All);
        edit(&mut w, Input::Insert("edited".into()));
        let _ = w.update(Event::Select(0));
        let tab = w.current();
        assert!(tab.revision > revision);
        let a = analysis::analyze_file(&tab.text, tab.file.path.as_deref(), tab.buffers.clone());
        assert!(a.body.contains("edited"), "{}", a.body);
        assert_eq!(std::fs::read_to_string(part).unwrap(), "original");
    }

    #[test]
    fn switching_project_views_keeps_the_same_unsaved_tab() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Раздел.adoc");
        std::fs::write(&path, "").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let _ = w.set_folder(Some(dir.path().into()));
        assert!(w.files_visible && w.sidebar);
        let _ = w.update(Event::Project(project::Command::Open(path.clone())));
        edit(&mut w, Input::Type("текст".into()));
        let id = w.current().id;
        let _ = w.update(Event::Menu(menu::Action::Outline));
        assert!(w.sidebar && !w.files_visible);
        let _ = w.update(Event::Select(0));
        let _ = w.update(Event::Menu(menu::Action::Files));
        let _ = w.update(Event::Project(project::Command::Open(path.clone())));
        assert_eq!(w.current().id, id);
        assert_eq!(w.tabs.len(), 2);
        let _ = w.update(Event::Menu(menu::Action::CloseFolder));
        assert!(w.project.root.is_none() && !w.files_visible);
        assert_eq!(w.current().text, "текст");
        assert!(w.current().file.dirty);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "");
    }

    #[test]
    fn sidebar_visibility_applies_to_every_tab() {
        let mut w = Workspace::empty(true, false);
        for title in ["A", "B"] {
            let _ = w.add(File::untitled(title));
        }
        let visible = w.current().window;
        assert_eq!(visible.width + w.sidebar_width(), w.size.width);
        let _ = w.update(Event::Menu(menu::Action::Outline));
        assert_eq!(w.current().window.width, w.size.width);
        let _ = w.update(Event::Select(0));
        assert_eq!(w.current().window.width, w.size.width);
        let _ = w.update(Event::Menu(menu::Action::Outline));
        assert_eq!(w.current().window, visible);
        let _ = w.update(Event::Select(1));
        assert_eq!(w.current().window, visible);
    }

    #[test]
    fn save_prompt_keeps_tabs_visible_and_blocks_background_input() {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        edit(&mut w, Input::Insert("A".into()));
        let _ = w.update(Event::File(Command::Close));
        let id = w.current().id;
        let mut window = iced_test::simulator::Simulator::with_size(
            Default::default(),
            Size::new(1200., 800.),
            w.view(),
        );
        window.snapshot(&iced::Theme::Light).unwrap();
        window
            .click(format!("● {}", w.current().display_name()))
            .unwrap();
        window.typewrite("B");
        window.click(tr("Отмена", "Cancel")).unwrap();
        let mut messages = window.into_messages();
        assert!(
            matches!(messages.next(), Some(Event::Tab(tab, Message::File(Command::Cancel))) if tab == id)
        );
        assert!(messages.next().is_none());
    }

    #[test]
    fn menu_targets_the_active_document_and_respects_prompts() {
        use menu::Action;
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        edit(&mut w, Input::Insert("A".into()));
        let _ = w.update(Event::Menu(Action::File(Command::New)));
        edit(&mut w, Input::Insert("B".into()));
        let _ = w.update(Event::Menu(Action::Cycle(true)));
        let _ = w.update(Event::Menu(Action::Undo(false)));
        assert_eq!(w.current().text, "");
        assert_eq!(w.tabs[1].text, "B");
        let _ = w.update(Event::Menu(Action::Quit));
        assert!(w.current().prompting());
        let _ = w.update(Event::Menu(Action::File(Command::New)));
        assert_eq!(w.tabs.len(), 2);
    }

    #[test]
    fn history_position_and_zoom_are_independent() {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        edit(&mut w, Input::Insert("Привет\n👩‍💻".into()));
        edit(&mut w, Input::Zoom(1));
        let position = w.current().document.as_ref().unwrap().position();
        assert_eq!(position, (2, 2, 107));
        let _ = w.file_command(Command::New);
        assert_eq!(w.tabs.len(), 2);
        edit(&mut w, Input::Insert("second".into()));
        let _ = w.update(Event::Cycle(true));
        assert_eq!(w.current().document.as_ref().unwrap().position(), position);
        edit(&mut w, Input::Undo(false));
        assert_eq!(w.current().text, "");
        let _ = w.update(Event::Select(1));
        assert_eq!(w.current().text, "second");
        let _ = w.update(Event::Cycle(false));
        assert_eq!(w.active, 0);
    }

    #[test]
    fn reopening_a_path_activates_the_buffer_with_its_edits() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.adoc");
        std::fs::write(&file, "source").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.open(file);
        edit(&mut w, Input::Insert("new ".into()));
        let _ = w.add(File::default());
        let _ = w.open(dir.path().join("./file.adoc"));
        assert_eq!(w.tabs.len(), 2);
        assert_eq!(w.current().text, "new source");
        assert!(w.current().file.dirty);
    }

    #[test]
    fn reordering_or_closing_never_redirects_background_results() {
        let mut w = Workspace::empty(false, false);
        for src in ["A", "B", "C"] {
            let _ = w.add(File::untitled(src));
        }
        let _ = w.update(Event::Press(1));
        let _ = w.update(Event::Hover(3));
        let _ = w.update(Event::Release);
        assert_eq!(w.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), [2, 3, 1]);
        assert_eq!(w.current().id, 1);
        let result = || {
            Event::Tab(
                2,
                Message::Parsed {
                    revision: 1,
                    analysis: Arc::new(analysis::analyze("B")),
                    ms: 3.,
                },
            )
        };
        let _ = w.update(result());
        assert!(w.tabs[0].analysis.body.contains("B"));
        assert!(w.current().analysis.body.is_empty());
        let _ = w.update(Event::Close(2));
        let _ = w.update(result());
        assert_eq!(w.current().id, 1);
        assert_eq!(w.tabs.len(), 2);
        assert!(w.tabs.iter().all(|t| t.analysis.body.is_empty()));
    }

    #[test]
    fn cancelling_an_exit_keeps_every_dirty_tab() {
        let mut w = Workspace::empty(true, false);
        for s in ["A", "B"] {
            let _ = w.add(File::default());
            edit(&mut w, Input::Insert(s.into()));
        }
        let _ = w.update(Event::Quit);
        assert!(w.current().prompting());
        let _ = w.file_command(Command::Discard);
        assert!(w.current().prompting());
        let _ = w.file_command(Command::Cancel);
        assert!(w.tabs.iter().all(|t| !t.prompting() && t.file.dirty));
        assert_eq!(w.tabs[0].text, "A");
        assert_eq!(w.tabs[1].text, "B");
        let _ = w.update(Event::Close(1));
        let _ = w.file_command(Command::Discard);
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.current().text, "B");
    }
}
