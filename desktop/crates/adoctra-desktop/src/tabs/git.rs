//! Repository scans and buffer diffs have independent cancellation tokens.
//! Typing only diffs the active buffer against an immutable cached HEAD.
use super::{Event, Workspace, route, tr};
use crate::{Message, document::Input, files::File};
use adoctra_git::{Base, Changes, Revision, Snapshot};
use iced::{
    Element, Length, Task,
    widget::{Space, button, column, container, row, scrollable, text},
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Refresh,
    Files,
    Compare(Base),
    History,
    Next(bool),
}
#[derive(Debug, Clone)]
pub enum Action {
    Start(Weak<()>),
    Ready(Weak<()>, Arc<Scan>),
    Diff(Weak<()>),
    Computed(Weak<()>, Arc<Changes>),
    Versions(Weak<()>, Result<Arc<Vec<Revision>>, String>),
    Show(Base),
    Open(PathBuf),
    Step(bool),
    Restore,
}
#[derive(Default, Debug)]
pub struct Scan {
    project: Option<Arc<Snapshot>>,
    repo: Option<Arc<Snapshot>>,
    head: Option<Arc<String>>,
    error: Option<String>,
}
pub(super) fn read(path: &Path, base: Base) -> Result<Option<String>, String> {
    adoctra_git::contents(path, base)
        .map_err(|e| e.to_string())?
        .map(|bytes| File::version_text(&bytes).map_err(|e| e.to_string()))
        .transpose()
}
fn scan(project: Option<PathBuf>, file: Option<PathBuf>) -> Scan {
    let mut result = Scan::default();
    let dir = file
        .as_deref()
        .and_then(Path::parent)
        .or(project.as_deref());
    let Some(dir) = dir else { return result };
    match adoctra_git::snapshot(dir) {
        Ok(s) => result.repo = Some(Arc::new(s)),
        Err(e) => result.error = Some(e.to_string()),
    }
    if let Some(root) = project {
        result.project = if result
            .repo
            .as_ref()
            .is_some_and(|s| root.starts_with(&s.root))
        {
            result.repo.clone()
        } else {
            adoctra_git::snapshot(&root).ok().map(Arc::new)
        };
    }
    if let (Some(file), Some(repo)) = (file, result.repo.as_ref()) {
        let original = repo.renames.get(&file).unwrap_or(&file);
        match read(original, Base::Head) {
            Ok(Some(text)) => result.head = Some(Arc::new(text)),
            Ok(None) if repo.files.contains_key(&file) => result.head = Some(Arc::default()),
            Err(e) => result.error = Some(e),
            _ => {}
        }
    }
    result
}
#[derive(Default)]
pub(super) struct State {
    key: (Option<PathBuf>, Option<PathBuf>),
    scan: Arc<Scan>,
    pending: Option<Arc<()>>,
    diff: Option<Arc<()>>,
    revision: Option<(u64, u64)>,
    pub panel: Option<Panel>,
}
pub(super) enum Panel {
    Files,
    History(Arc<()>, Option<Result<Arc<Vec<Revision>>, String>>),
    Hunk { index: usize, version: (u64, u64) },
    Notice(String),
}
fn valid(owner: &Option<Arc<()>>, request: &Weak<()>) -> bool {
    owner
        .as_ref()
        .is_some_and(|o| request.ptr_eq(&Arc::downgrade(o)))
}
impl State {
    pub fn relevant(&self, paths: &std::collections::BTreeSet<PathBuf>) -> bool {
        paths.iter().any(|path| {
            if self
                .watch()
                .any(|dir| path == dir || path.parent() == Some(dir))
            {
                return !path.extension().is_some_and(|x| x == "lock");
            }
            self.key
                .0
                .as_ref()
                .is_some_and(|root| path.starts_with(root))
                || self
                    .key
                    .1
                    .as_ref()
                    .is_some_and(|p| path == p || p.parent() == Some(path))
        })
    }
    pub fn watch(&self) -> impl Iterator<Item = &PathBuf> {
        self.scan
            .project
            .iter()
            .chain(self.scan.repo.iter())
            .flat_map(|s| s.watch.iter())
    }
    pub fn source(&self, path: &Path, base: Base) -> PathBuf {
        if base != Base::Index
            && let Some(p) = self.scan.repo.as_ref().and_then(|r| r.renames.get(path))
        {
            return p.clone();
        }
        path.to_owned()
    }
}
impl Workspace {
    pub(super) fn sync_git(&mut self, refresh: bool) -> Task<Event> {
        if !self.document {
            return Task::none();
        }
        let state = &mut self.git;
        let tab = &mut self.tabs[self.active];
        let version = (tab.id, tab.revision);
        let changed = state.key.0 != self.project.root || state.key.1 != tab.file.path;
        if changed {
            state.panel = None;
            state.key = (self.project.root.clone(), tab.file.path.clone());
            state.scan = Arc::default();
            state.pending = None;
            state.diff = None;
            state.revision = None;
            self.project.git = None;
            if let Some(doc) = &mut tab.document {
                doc.git = Arc::default();
                doc.branch.clear();
            }
        }
        if state.key == (None, None) {
            return Task::none();
        }
        if changed || refresh {
            let token = Arc::new(());
            let request = Arc::downgrade(&token);
            state.pending = Some(token);
            return Task::perform(
                async move {
                    if !changed {
                        async_io::Timer::after(Duration::from_millis(300)).await;
                    }
                    Action::Start(request)
                },
                Event::Git,
            );
        }
        if state.revision != Some(version) && state.scan.head.is_some() {
            let immediate = state.revision.is_none();
            state.revision = Some(version);
            let token = Arc::new(());
            let request = Arc::downgrade(&token);
            state.diff = Some(token);
            return Task::perform(
                async move {
                    if !immediate {
                        async_io::Timer::after(Duration::from_millis(275)).await;
                    }
                    Action::Diff(request)
                },
                Event::Git,
            );
        }
        Task::none()
    }
    pub(super) fn git_event(&mut self, action: Action) -> Task<Event> {
        let state = &mut self.git;
        let tab = &mut self.tabs[self.active];
        match action {
            Action::Start(request) if valid(&state.pending, &request) => {
                let (project, file) = state.key.clone();
                return Task::perform(
                    blocking::unblock(move || {
                        let result = if request.strong_count() > 0 {
                            scan(project, file)
                        } else {
                            Scan::default()
                        };
                        Action::Ready(request, Arc::new(result))
                    }),
                    Event::Git,
                );
            }
            Action::Ready(request, s) if valid(&state.pending, &request) => {
                state.pending = None;
                self.project.git = s.project.clone();
                if state.scan.head != s.head {
                    state.revision = None;
                    state.diff = None;
                    if let Some(doc) = &mut tab.document {
                        doc.git = Arc::default();
                    }
                    if matches!(state.panel, Some(Panel::Hunk { .. })) {
                        state.panel = None;
                    }
                }
                if let Some(doc) = &mut tab.document {
                    doc.branch = s
                        .repo
                        .as_ref()
                        .map(|r| r.branch.clone())
                        .unwrap_or_default();
                }
                state.scan = s;
            }
            Action::Diff(request) if valid(&state.diff, &request) => {
                let Some(head) = state.scan.head.clone() else {
                    return Task::none();
                };
                let text = tab.text.clone();
                return Task::perform(
                    blocking::unblock(move || {
                        Action::Computed(request, Arc::new(Changes::between(&head, &text)))
                    }),
                    Event::Git,
                );
            }
            Action::Computed(request, changes) if valid(&state.diff, &request) => {
                state.diff = None;
                if let Some(doc) = &mut tab.document {
                    doc.git = changes;
                }
            }
            Action::Versions(request, result) => {
                if let Some(Panel::History(token, pending)) = &mut state.panel
                    && request.ptr_eq(&Arc::downgrade(token))
                {
                    *pending = Some(result);
                }
            }
            Action::Show(base) => {
                state.panel = None;
                return self.compare_base(Some(base));
            }
            Action::Open(path) => {
                if !path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= 8 * 1024 * 1024)
                {
                    state.panel = Some(Panel::Notice(
                        tr(
                            "Для просмотра выберите обычный файл до 8 МиБ",
                            "Select a regular file up to 8 MiB",
                        )
                        .into(),
                    ));
                    return Task::none();
                }
                state.panel = None;
                return self.open(path);
            }
            Action::Step(back) => {
                return self.git_command(Command::Next(back));
            }
            Action::Restore => {
                let Some(Panel::Hunk { index, version }) = state.panel.take() else {
                    return Task::none();
                };
                if version != (tab.id, tab.revision)
                    || state.pending.is_some()
                    || state.diff.is_some()
                    || tab.prompting()
                {
                    return Task::none();
                }
                if let Some(h) = tab.document.as_ref().and_then(|d| d.git.hunks.get(index))
                    && let Some(base) = &state.scan.head
                {
                    let mut next = tab.text.clone();
                    next.replace_range(h.new.clone(), &base[h.old.clone()]);
                    let id = tab.id;
                    return self.handle(Event::Tab(
                        id,
                        Message::Document(Input::ProjectReplace(next)),
                    ));
                }
            }
            _ => {}
        }
        Task::none()
    }
    pub(super) fn git_command(&mut self, cmd: Command) -> Task<Event> {
        if self.current().prompting() {
            return Task::none();
        }
        let state = &mut self.git;
        let tab = &mut self.tabs[self.active];
        if matches!(cmd, Command::Refresh) {
            return self.sync_git(true);
        }
        if matches!(cmd, Command::Files)
            && (state.scan.repo.is_some() || state.scan.project.is_some())
        {
            state.panel = Some(Panel::Files);
        } else if state.scan.repo.is_none() {
            state.panel = Some(Panel::Notice(if state.pending.is_some() {
                tr("Поиск репозитория…", "Looking for repository…").into()
            } else {
                state.scan.error.clone().unwrap_or_else(|| {
                    tr("Откройте репозиторий Git", "Open a Git repository").into()
                })
            }));
        } else if let Some(path) = tab.file.path.as_ref() {
            match cmd {
                Command::Compare(base) => return self.compare_base(Some(base)),
                Command::History => {
                    let path = state.source(path, Base::Head);
                    let token = Arc::new(());
                    let request = Arc::downgrade(&token);
                    state.panel = Some(Panel::History(token, None));
                    return Task::perform(
                        blocking::unblock(move || {
                            Action::Versions(
                                request,
                                adoctra_git::history(&path)
                                    .map(Arc::new)
                                    .map_err(|e| e.to_string()),
                            )
                        }),
                        Event::Git,
                    );
                }
                Command::Next(back) => {
                    let Some(doc) = &tab.document else {
                        return Task::none();
                    };
                    let hunks = &doc.git.hunks;
                    if state.diff.is_some() || hunks.is_empty() {
                        return Task::none();
                    }
                    let index = if let Some(Panel::Hunk { index, .. }) = state.panel {
                        if back {
                            (index + hunks.len() - 1) % hunks.len()
                        } else {
                            (index + 1) % hunks.len()
                        }
                    } else if back {
                        hunks
                            .partition_point(|h| h.line < doc.line())
                            .checked_sub(1)
                            .unwrap_or(hunks.len() - 1)
                    } else {
                        hunks.partition_point(|h| h.line <= doc.line()) % hunks.len()
                    };
                    let line = hunks[index].line;
                    if state.panel.is_some() {
                        state.panel = Some(Panel::Hunk {
                            index,
                            version: (tab.id, tab.revision),
                        });
                    }
                    return route(tab.id, tab.go_to((line, 0)));
                }
                _ => {}
            }
        } else {
            state.panel = Some(Panel::Notice(tr("Откройте файл", "Open a file").into()));
        }
        Task::none()
    }
    pub(super) fn show_hunk(&mut self, index: usize) {
        let t = self.current();
        if !t.prompting()
            && self.git.diff.is_none()
            && self.git.revision == Some((t.id, t.revision))
            && t.document
                .as_ref()
                .is_some_and(|d| index < d.git.hunks.len())
        {
            self.git.panel = Some(Panel::Hunk {
                index,
                version: (t.id, t.revision),
            });
        }
    }
}
impl Panel {
    pub(super) fn view<'a>(&'a self, w: &'a Workspace) -> Element<'a, Event> {
        let state = &w.git;
        let tab = w.current();
        let mut list = column![].spacing(6);
        let mut controls = row![].spacing(8);
        let title = match self {
            Self::Notice(e) => {
                list = list.push(text(e));
                "Git".to_owned()
            }
            Self::Files => {
                if let Some(repo) = state.scan.project.as_ref().or(state.scan.repo.as_ref()) {
                    list = list
                        .push(text(format!("{} · {}", repo.branch, repo.root.display())))
                        .push(
                            text(tr(
                                "Первая колонка — индекс, вторая — рабочая папка.",
                                "First column: index. Second column: working tree.",
                            ))
                            .size(14),
                        );
                    if repo.files.is_empty() {
                        list = list.push(text(tr("Нет изменений", "No changes")));
                    }
                    for (path, status) in &repo.files {
                        let rel = path.strip_prefix(&repo.root).unwrap_or(path);
                        list = list.push(
                            button(
                                text(format!(
                                    "{} {}   {}",
                                    status.staged.unwrap_or('·'),
                                    status.disk.unwrap_or('·'),
                                    rel.display()
                                ))
                                .font(iced::Font::with_name("JetBrains Mono")),
                            )
                            .style(button::text)
                            .on_press_maybe(
                                (status.mark() != 'D')
                                    .then(|| Event::Git(Action::Open(path.clone()))),
                            ),
                        );
                    }
                }
                tr("Изменения Git", "Git changes").into()
            }
            Self::History(_, result) => {
                let note = tr(
                    "До 100 версий по текущему пути · до 2000 коммитов по первому родителю",
                    "Up to 100 versions at this path · up to 2,000 first-parent commits",
                );
                list = list.push(text(note).size(14));
                match result {
                    None => list = list.push(text(tr("Загрузка…", "Loading…"))),
                    Some(Err(e)) => list = list.push(text(e)),
                    Some(Ok(items)) => {
                        if items.is_empty() {
                            list = list.push(text(tr("Нет версий", "No versions")));
                        }
                        for rev in items.iter() {
                            list = list.push(
                                button(text(&rev.title))
                                    .style(button::text)
                                    .on_press(Event::Git(Action::Show(rev.base))),
                            );
                        }
                    }
                }
                tr("История файла", "File history").into()
            }
            Self::Hunk { index, version } => {
                if *version != (tab.id, tab.revision) {
                    return container(button(tr("Назад", "Back")).on_press(Event::DismissDialog))
                        .into();
                }
                let changes = &tab.document.as_ref().unwrap().git;
                let h = &changes.hunks[*index];
                let base = state.scan.head.as_ref().unwrap();
                controls = controls
                    .push(button("←").on_press(Event::Git(Action::Step(true))))
                    .push(button("→").on_press(Event::Git(Action::Step(false))))
                    .push(
                        button(tr("Сравнить файл", "Compare file"))
                            .on_press(Event::Git(Action::Show(Base::Head))),
                    )
                    .push(
                        button(tr("Восстановить в редакторе", "Restore in editor"))
                            .style(button::secondary)
                            .on_press_maybe(
                                (state.pending.is_none() && state.diff.is_none())
                                    .then_some(Event::Git(Action::Restore)),
                            ),
                    );
                let note = tr(
                    "Восстановление можно отменить. Файл останется без изменений до сохранения.",
                    "Restore can be undone. The file stays unchanged until saved.",
                );
                let red =
                    crate::appearance::choose(iced::color!(0x9d2933), crate::appearance::ERROR);
                let blue =
                    crate::appearance::choose(iced::color!(0x224f96), crate::appearance::ACCENT);
                list = list
                    .push(text("HEAD").color(red))
                    .push(text(&base[h.old.clone()]).font(iced::Font::with_name("JetBrains Mono")))
                    .push(text(tr("В редакторе", "In editor")).color(blue))
                    .push(
                        text(&tab.text[h.new.clone()])
                            .font(iced::Font::with_name("JetBrains Mono")),
                    )
                    .push(text(note).size(14));
                format!(
                    "{} {} / {} · {} {}",
                    tr("Изменение", "Change"),
                    index + 1,
                    changes.hunks.len(),
                    tr("строка", "line"),
                    h.line + 1
                )
            }
        };
        container(
            column![
                row![
                    text(title).size(21),
                    Space::new().width(Length::Fill),
                    button(tr("Назад", "Back")).on_press(Event::DismissDialog)
                ]
                .align_y(iced::Alignment::Center),
                controls,
                scrollable(list).height(Length::Fill)
            ]
            .spacing(14),
        )
        .padding(20)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn stale_results_cannot_mark_another_document() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = Workspace::empty(true, false);
        for name in ["a.adoc", "b.adoc"] {
            let path = dir.path().join(name);
            fs::write(&path, "same").unwrap();
            let _ = w.open(path);
        }
        let _ = w.sync_git(false);
        let old = Arc::downgrade(w.git.pending.as_ref().unwrap());
        w.select(0);
        let _ = w.sync_git(false);
        let _ = w.update(Event::Git(Action::Ready(
            old,
            Arc::new(Scan {
                head: Some(Arc::new("other".to_string())),
                ..Default::default()
            }),
        )));
        assert!(w.git.scan.head.is_none());
        assert!(w.git.pending.is_some());
    }

    #[test]
    fn restore_only_edits_selected_hunk_and_undo_preserves_disk() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("draft.adoc");
        let text = "после\ncommon\nsecond edit\n";
        let base = "до\ncommon\nbefore\n";
        fs::write(&file, text).unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.open(file.clone());
        let _ = w.sync_git(false);
        let req = Arc::downgrade(w.git.pending.as_ref().unwrap());
        let _ = w.update(Event::Git(Action::Ready(
            req,
            Arc::new(Scan {
                head: Some(Arc::new(base.to_owned())),
                repo: Some(Arc::default()),
                ..Default::default()
            }),
        )));
        let req = Arc::downgrade(w.git.diff.as_ref().unwrap());
        let _ = w.update(Event::Git(Action::Computed(
            req,
            Arc::new(Changes::between(base, text)),
        )));
        let _ = w.git_command(Command::Next(false));
        assert_eq!(w.current().document.as_ref().unwrap().line(), 2);
        w.show_hunk(0);
        let _ = w.update(Event::Git(Action::Restore));
        assert_eq!(w.current().text, "до\ncommon\nsecond edit\n");
        assert!(w.current().file.dirty);
        assert_eq!(fs::read_to_string(file).unwrap(), text);
        let _ = w.update(Event::Tab(
            w.current().id,
            Message::Document(Input::Undo(false)),
        ));
        assert_eq!(w.current().text, text);
    }
}
