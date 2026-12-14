//! Project link checks are active only while the project problems pane is visible.
mod index;
use self::index::Index;
use super::{Event, Workspace, project_search::document, route, tr};
use crate::{Message, problems::Problems};
use iced::{
    Length, Task,
    widget::{Column, button, column, row, text},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};

type Paths = BTreeSet<PathBuf>;
type Version = (u64, u64);
#[derive(Debug, Clone)]
pub enum Action {
    Start(Weak<()>),
    Ready(Weak<()>, Option<Arc<Index>>),
}
#[derive(Default)]
pub(crate) struct State {
    pub active: bool,
    root: Option<PathBuf>,
    main: Option<PathBuf>,
    drafts: BTreeMap<PathBuf, Version>,
    dirty: Paths,
    pending: Option<Arc<()>>,
    result: Arc<Index>,
    revision: u64,
    english: bool,
}
impl State {
    pub(super) fn directories(&self) -> impl Iterator<Item = &PathBuf> {
        self.result.dirs().iter()
    }
    pub(super) fn changed(&mut self, paths: &Paths) {
        if let Some(root) = &self.root {
            self.dirty
                .extend(paths.iter().filter(|p| p.starts_with(root)).cloned());
        }
    }
    pub fn count(&self) -> usize {
        self.result.issues.len()
    }
    pub fn label(&self) -> String {
        let n = self.result.issues.len();
        if self.pending.is_some() {
            tr("Проверка проекта…", "Checking project…").into()
        } else if self.result.incomplete() {
            ui_format!(
                "Проект · {n} · неполная проверка",
                "Project · {n} · partial check"
            )
        } else {
            ui_format!("Проект · {n}", "Project · {n}")
        }
    }
    pub fn items(&self) -> Column<'_, Message> {
        let mut items = column![].width(Length::Fill);
        if self.result.issues.is_empty() && self.pending.is_none() {
            items = items.push(
                text(if self.result.incomplete() {
                    tr("Проверены не все файлы", "Some files could not be checked")
                } else {
                    tr("Проблем со ссылками не найдено", "No link problems found")
                })
                .size(13),
            );
        }
        let mut last = None;
        for (index, issue) in self.result.issues.iter().enumerate() {
            if last != Some(&issue.path) {
                last = Some(&issue.path);
                let path = self
                    .root
                    .as_ref()
                    .and_then(|r| issue.path.strip_prefix(r).ok())
                    .unwrap_or(&issue.path);
                items = items.push(text(path.display().to_string()).size(14));
            }
            let (line, col) = issue.point;
            items = items.push(
                button(row![
                    text(format!("{}:{}", line + 1, col + 1)).size(13).width(78),
                    text(&issue.message).size(13)
                ])
                .style(button::text)
                .width(Length::Fill)
                .padding([4, 12])
                .on_press_maybe(self.pending.is_none().then_some(Message::Problems(
                    Problems::ProjectGo {
                        revision: self.revision,
                        index,
                    },
                ))),
            );
        }
        items
    }
    fn current(&self, token: &Weak<()>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| token.ptr_eq(&Arc::downgrade(p)))
    }
}
impl Workspace {
    pub(super) fn sync_diagnostics(&mut self, disk: bool) -> Task<Event> {
        let root =
            self.project.root.as_ref().filter(|_| {
                self.current().problems_open && self.diagnostics.active && self.document
            });
        let state = &mut self.diagnostics;
        let Some(root) = root else {
            if state.active {
                *state = State::default();
            }
            return Task::none();
        };
        let reset = state.root.as_ref() != Some(root);
        if reset {
            *state = State {
                root: Some(root.clone()),
                active: true,
                ..Default::default()
            };
        }
        let drafts = self.tabs.iter().filter_map(|t| {
            let p = t.file.path.as_ref()?;
            (p.starts_with(root) && document(p)).then_some((p, (t.id, t.revision)))
        });
        let english = crate::i18n::english();
        if !reset
            && state.main == self.project.main
            && state.english == english
            && (!disk || state.dirty.is_empty())
            && drafts.clone().count() == state.drafts.len()
            && drafts.clone().all(|(p, v)| state.drafts.get(p) == Some(&v))
        {
            return Task::none();
        }
        state.main = self.project.main.clone();
        state.english = english;
        state.drafts = drafts.map(|(p, v)| (p.clone(), v)).collect();
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        state.pending = Some(owner);
        Task::perform(
            async move {
                if !reset {
                    async_io::Timer::after(Duration::from_millis(300)).await;
                }
                Action::Start(token)
            },
            Event::Diagnostics,
        )
    }

    pub(super) fn diagnostics_action(&mut self, a: Action) -> Task<Event> {
        let state = &mut self.diagnostics;
        match a {
            Action::Start(token) if state.current(&token) => {
                let root = state.root.clone().unwrap();
                let dirty = state.dirty.clone();
                let main = state.main.clone();
                let previous = state.result.clone();
                let drafts = self
                    .tabs
                    .iter()
                    .filter_map(|t| {
                        let p = t.file.path.as_ref()?;
                        let version = *state.drafts.get(p)?;
                        Some((
                            p.clone(),
                            (
                                version,
                                (!previous.cached(p, version)).then(|| t.text.clone()),
                            ),
                        ))
                    })
                    .collect();
                return Task::perform(
                    blocking::unblock(move || {
                        let result = previous
                            .build(&root, main.as_deref(), drafts, &dirty, &token)
                            .map(Arc::new);
                        Action::Ready(token, result)
                    }),
                    Event::Diagnostics,
                );
            }
            Action::Ready(token, Some(index)) if state.current(&token) => {
                state.result = index;
                state.pending = None;
                state.dirty.clear();
                state.revision += 1;
            }
            _ => {}
        }
        Task::none()
    }
    pub(super) fn project_jump(&mut self, action: Problems) -> Task<Event> {
        let state = &self.diagnostics;
        let issues = &state.result.issues;
        if state.pending.is_some() || issues.is_empty() {
            return Task::none();
        }
        let i = match action {
            Problems::ProjectGo { revision, index } if revision == state.revision => index,
            Problems::Next(back) => {
                let t = self.current();
                let point = t.document.as_ref().unwrap().char_position();
                let pos = (
                    t.file.path.as_deref().unwrap_or(std::path::Path::new("")),
                    point,
                );
                if back {
                    issues
                        .partition_point(|i| (i.path.as_path(), i.point) < pos)
                        .checked_sub(1)
                        .unwrap_or(issues.len() - 1)
                } else {
                    issues.partition_point(|i| (i.path.as_path(), i.point) <= pos) % issues.len()
                }
            }
            _ => return Task::none(),
        };
        let Some(issue) = issues.get(i) else {
            return Task::none();
        };
        let (path, point) = (issue.path.clone(), issue.point);
        let open = self.open(path.clone());
        if self.index_of_path(&path) != Some(self.active) {
            return open;
        }
        let tab = &mut self.tabs[self.active];
        Task::batch([open, route(tab.id, tab.go_to(point))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu;
    use std::fs;

    #[test]
    fn project_issues_ignore_stale_results_and_navigate_between_tabs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = root.join("a.adoc");
        let b = root.join("b.adoc");
        fs::write(&a, "First\n\n<<missing>>").unwrap();
        fs::write(&b, "Вторая <<missing>>").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.set_folder(Some(root.into()));
        let _ = w.open(a.clone());
        let id = w.current().id;
        let _ = w.update(Event::Menu(menu::Action::Problems(Problems::Toggle)));
        let _ = w.update(Event::Tab(id, Message::Problems(Problems::Scope(true))));
        let token = Arc::downgrade(w.diagnostics.pending.as_ref().unwrap());
        let result = Arc::new(
            Index::default()
                .build(root, None, Default::default(), &Paths::new(), &token)
                .unwrap(),
        );
        let _ = w.update(Event::Disk(Arc::new(Paths::from([a.clone()]))));
        let _ = w.update(Event::Diagnostics(Action::Ready(
            token,
            Some(result.clone()),
        )));
        assert_eq!(w.diagnostics.count(), 0);
        let token = Arc::downgrade(w.diagnostics.pending.as_ref().unwrap());
        let _ = w.update(Event::Diagnostics(Action::Ready(token, Some(result))));
        assert_eq!(w.diagnostics.count(), 2);
        let _ = w.update(Event::Menu(menu::Action::Problems(Problems::Next(false))));
        assert_eq!(
            w.current().document.as_ref().unwrap().char_position(),
            (2, 0)
        );
        let _ = w.update(Event::Tab(
            id,
            Message::Problems(Problems::ProjectGo {
                revision: 1,
                index: 1,
            }),
        ));
        assert_eq!(w.current().file.path.as_ref(), Some(&b));
        assert_eq!(
            w.current().document.as_ref().unwrap().char_position(),
            (0, 7)
        );
        assert!(w.current().problems_open && w.diagnostics.active);
        let _ = w.update(Event::Menu(menu::Action::Problems(Problems::Toggle)));
        assert!(!w.diagnostics.active && w.diagnostics.directories().next().is_none());
    }
}
