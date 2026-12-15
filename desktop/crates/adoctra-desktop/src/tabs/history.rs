//! Navigation is keyed by live tab IDs. Closed tabs keep only file locations
//! and view settings, never text, undo stacks or external resource grants.
use super::{App, Command, Event, Kind, Message, Workspace, menu, project, route, session, tr};
use crate::{
    document::{Input, search::Find},
    navigation::Navigation,
};
use iced::{
    Element, Length, Task,
    widget::{button, column, container, text},
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

const MAX_CLOSED: usize = 20;
const MAX_JUMPS: usize = 100;

// Defer all removals until the final confirmation, just as on application exit.
pub(super) struct Closing {
    pub active: u64,
    pub prompts: Vec<u64>,
    pub group: Option<Vec<u64>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Position {
    id: u64,
    point: (usize, usize),
}

impl Position {
    pub fn of(tab: &App) -> Self {
        let point = tab
            .document
            .as_ref()
            .map_or_else(|| tab.editor.cursor_position(), |doc| doc.char_position());
        Self { id: tab.id, point }
    }
}

struct Closed {
    path: PathBuf,
    index: usize,
    point: (usize, usize),
    view: session::View,
}

#[derive(Default)]
pub(super) struct State {
    closed: VecDeque<Closed>,
    placeholder: Option<u64>,
    back: VecDeque<Position>,
    forward: VecDeque<Position>,
}

impl State {
    pub fn can_reopen(&self) -> bool {
        !self.closed.is_empty()
    }

    pub fn opened(&mut self, path: &Path) {
        self.closed.retain(|entry| entry.path != path);
    }

    pub fn relocate(&mut self, old: &Path, new: Option<&Path>) {
        self.closed.retain_mut(|tab| {
            let Some(path) = project::relocate(&tab.path, old, new) else {
                return false;
            };
            tab.path = path;
            true
        });
    }

    pub fn forget(&mut self, id: u64) {
        self.back.retain(|p| p.id != id);
        self.forward.retain(|p| p.id != id);
        if self.placeholder == Some(id) {
            self.placeholder = None
        }
    }

    pub fn record(&mut self, from: Position, to: Position) {
        if from != to {
            if self.back.front() != Some(&from) {
                self.back.push_front(from);
                self.back.truncate(MAX_JUMPS);
            }
            self.forward.clear();
        }
    }
}

// Only explicit jumps, not edits, cursor motion, viewport updates or prompts.
pub(super) fn tracks(event: &Event) -> bool {
    use menu::Action as A;
    match event {
        Event::Tab(_, Message::Frame(f)) => f.jump.is_some() || f.antora_page.is_some(),
        Event::Tab(
            _,
            Message::Navigate(Navigation::Go { .. } | Navigation::BookGo { .. })
            | Message::Follow(_)
            | Message::Problems(_)
            | Message::Document(Input::GoTo(..) | Input::Find(Find::Next(_)))
            | Message::File(Command::Open),
        )
        | Event::Menu(
            A::Definition | A::Problems(_) | A::Cycle(_) | A::ReopenTab | A::File(Command::Open),
        )
        | Event::Quick(super::quick::Action::Pick(_) | super::quick::Action::Accept)
        | Event::SearchProject(
            super::project_search::Action::Accept | super::project_search::Action::Pick(_),
        )
        | Event::Antora(super::antora::Action::Open(..) | super::antora::Action::Version(_))
        | Event::File(Command::Open)
        | Event::Reopen(Kind::Document, _)
        | Event::Project(project::Command::Open(_))
        | Event::DropPath(_)
        | Event::Cycle(_)
        | Event::Press(_)
        | Event::Select(_) => true,
        _ => false,
    }
}

impl Workspace {
    pub(super) fn close_confirmed(&mut self, index: usize) -> Task<Event> {
        let tab = &self.tabs[index];
        if let Some(path) = &tab.file.path {
            let state = &mut self.tab_history;
            state.opened(path);
            state.closed.push_front(Closed {
                path: path.clone(),
                index,
                point: Position::of(tab).point,
                view: session::View::of(tab),
            });
            state.closed.truncate(MAX_CLOSED);
        }
        let last = self.tabs.len() == 1;
        let task = self.remove(index);
        if last {
            self.tab_history.placeholder = Some(self.current().id);
        }
        task
    }

    pub(super) fn close_group(&mut self, id: u64, right: bool) -> Task<Event> {
        let Some(keep) = self.index(id) else {
            return Task::none();
        };
        self.dragging = None;
        let mut targets = Vec::new();
        let mut prompts = Vec::new();
        for (i, tab) in self.tabs.iter().enumerate() {
            if i == keep || (right && i < keep) {
                continue;
            }
            targets.push(tab.id);
            if tab.file.dirty {
                prompts.push(tab.id);
            }
        }
        if targets.is_empty() {
            return Task::none();
        }
        prompts.reverse();
        self.closing = Some(Closing {
            active: id,
            group: Some(targets),
            prompts,
        });
        self.next_prompt()
    }

    pub(super) fn finish_group(&mut self, keep: u64, targets: Vec<u64>) -> Task<Event> {
        if let Some(i) = self.index(keep) {
            self.select(i);
        }
        let mut tasks = vec![];
        // Remove from right to left so original positions stay valid for reopening.
        for id in targets.into_iter().rev() {
            if let Some(i) = self.index(id) {
                tasks.push(self.close_confirmed(i))
            }
        }
        Task::batch(tasks)
    }

    pub(super) fn reopen_tab(&mut self) -> Task<Event> {
        while let Some(closed) = self.tab_history.closed.pop_front() {
            if let Some(i) = self.index_of_path(&closed.path) {
                self.select(i);
                return Task::none();
            }
            if !closed.path.is_file() {
                continue;
            }
            let task = self.open(closed.path);
            if self.current().file.error.is_some() {
                return task;
            }
            let mut tasks = vec![task];
            if let Some(i) = self
                .tab_history
                .placeholder
                .take()
                .and_then(|id| self.index(id))
            {
                let blank = &self.tabs[i];
                if blank.file.path.is_none() && !blank.file.dirty && blank.text.is_empty() {
                    tasks.push(self.remove(i));
                }
            }
            let mut tab = self.tabs.remove(self.active);
            closed.view.apply(&mut tab);
            tasks.push(jump(&mut tab, closed.point));
            self.active = closed.index.min(self.tabs.len());
            self.tabs.insert(self.active, tab);
            return Task::batch(tasks);
        }
        Task::none()
    }

    pub(super) fn travel(&mut self, back: bool) -> Task<Event> {
        let here = Position::of(self.current());
        let state = &mut self.tab_history;
        let (source, destination) = if back {
            (&mut state.back, &mut state.forward)
        } else {
            (&mut state.forward, &mut state.back)
        };
        while let Some(pos) = source.pop_front() {
            if pos == here {
                continue;
            }
            let Some(index) = self.tabs.iter().position(|tab| tab.id == pos.id) else {
                continue;
            };
            destination.push_front(here);
            self.select(index);
            return jump(&mut self.tabs[index], pos.point);
        }
        Task::none()
    }
}

fn jump(tab: &mut App, (line, col): (usize, usize)) -> Task<Event> {
    let last = tab
        .document
        .as_ref()
        .map_or_else(|| tab.text.split('\n').count() - 1, |d| d.last_line());
    route(tab.id, tab.go_to((line.min(last), col)))
}

pub(super) fn context(id: u64, others: bool, right: bool, reopen: bool) -> Element<'static, Event> {
    let item = |label: &'static str, action: Option<Event>| {
        button(text(label).size(14))
            .width(Length::Fill)
            .padding([7, 12])
            .style(menu::item_style)
            .on_press_maybe(action)
    };
    container(column![
        item(tr("Закрыть вкладку", "Close tab"), Some(Event::Close(id))),
        item(
            tr("Закрыть остальные", "Close other tabs"),
            others.then_some(Event::CloseGroup(id, false))
        ),
        item(
            tr("Закрыть справа", "Close tabs to the right"),
            right.then_some(Event::CloseGroup(id, true))
        ),
        iced::widget::rule::horizontal(1),
        item(
            tr("Восстановить вкладку", "Reopen closed tab"),
            reopen.then_some(Event::Menu(menu::Action::ReopenTab))
        ),
    ])
    .width(240)
    .padding(5)
    .style(container::rounded_box)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::Action;
    use std::fs;

    fn workspace(dir: &tempfile::TempDir, n: usize) -> Workspace {
        let mut w = Workspace::empty(true, false);
        for i in 0..n {
            let path = dir.path().join(format!("{i}.adoc"));
            fs::write(&path, "Текст\nПривет мир\nКонец").unwrap();
            let _ = w.open(path);
        }
        w
    }
    fn edit(w: &mut Workspace, input: Input) {
        let _ = w.update(Event::Tab(w.current().id, Message::Document(input)));
    }
    fn command(w: &mut Workspace, action: Action) {
        let _ = w.update(Event::Menu(action));
    }

    #[test]
    fn reopens_at_original_index_and_cursor_without_discarded_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir, 3);
        let _ = w.update(Event::Select(1));
        edit(&mut w, Input::Numbers);
        edit(&mut w, Input::Zoom(2));
        edit(&mut w, Input::Insert("discard".into()));
        edit(&mut w, Input::GoTo(1, 4));
        let id = w.current().id;
        let _ = w.update(Event::Close(id));
        let _ = w.update(Event::File(Command::Discard));
        assert_eq!(w.tabs.len(), 2);
        command(&mut w, Action::ReopenTab);
        assert_ne!(w.current().id, id);
        assert_eq!(w.active, 1);
        assert_eq!(w.current().file.name(), "1.adoc");
        assert!(!w.current().text.contains("discard"));
        let doc = w.current().document.as_ref().unwrap();
        assert_eq!(doc.char_position(), (1, 4));
        assert!(doc.numbers);
        assert_eq!(doc.zoom(), 2);
        assert!(w.current().diagrams.is_none());
    }

    #[test]
    fn last_tab_replaces_only_the_untouched_placeholder_and_clamps_position() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir, 1);
        edit(&mut w, Input::GoTo(2, 3));
        let _ = w.update(Event::File(Command::Close));
        fs::write(dir.path().join("0.adoc"), "ё").unwrap();
        command(&mut w, Action::ReopenTab);
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(Position::of(w.current()).point, (0, 1));
        let _ = w.update(Event::File(Command::Close));
        edit(&mut w, Input::Insert("draft".into()));
        command(&mut w, Action::ReopenTab);
        assert_eq!(w.tabs.len(), 2);
        assert!(w.tabs.iter().any(|t| t.text == "draft" && t.file.dirty));
    }

    #[test]
    fn cancelling_group_close_keeps_earlier_discards_and_clean_tabs() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir, 4);
        for i in [1, 3] {
            let _ = w.update(Event::Select(i));
            edit(&mut w, Input::Insert("draft".into()));
        }
        let keep = w.tabs[0].id;
        let _ = w.update(Event::CloseGroup(keep, false));
        assert_eq!(w.active, 1);
        let _ = w.update(Event::File(Command::Discard));
        assert_eq!(w.active, 3);
        let _ = w.update(Event::File(Command::Cancel));
        assert_eq!(w.tabs.len(), 4);
        assert!(w.tabs[1].file.dirty && w.tabs[3].file.dirty);
        assert!(!w.tab_history.can_reopen());
        let _ = w.update(Event::CloseGroup(keep, false));
        let _ = w.update(Event::File(Command::Save));
        let _ = w.update(Event::File(Command::Discard));
        assert_eq!(w.tabs.len(), 1);
        assert_eq!(w.current().id, keep);
        for i in 1..4 {
            command(&mut w, Action::ReopenTab);
            assert_eq!(w.active, i);
            assert_eq!(w.current().file.name(), format!("{i}.adoc"));
            assert_eq!(w.current().text.contains("draft"), i == 1);
        }
    }

    #[test]
    fn close_right_uses_context_tab_and_skips_missing_or_already_open_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir, 5);
        let id = w.tabs[1].id;
        let _ = w.update(Event::CloseGroup(id, true));
        assert_eq!(w.tabs.len(), 2);
        assert_eq!(w.current().id, id);
        fs::remove_file(dir.path().join("2.adoc")).unwrap();
        let _ = w.open(dir.path().join("3.adoc"));
        command(&mut w, Action::ReopenTab);
        assert_eq!(w.current().file.name(), "4.adoc");
        assert_eq!(w.tabs.len(), 4);
        assert!(!w.tab_history.can_reopen());
    }

    #[test]
    fn jumps_use_tab_ids_skip_edits_and_branch_after_going_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir, 2);
        let id = w.current().id;
        edit(&mut w, Input::GoTo(1, 3));
        edit(&mut w, Input::Insert("a".into()));
        let _ = w.update(Event::Select(0));
        edit(&mut w, Input::GoTo(2, 1));
        command(&mut w, Action::Travel(true));
        assert_eq!(Position::of(w.current()).point, (0, 0));
        command(&mut w, Action::Travel(true));
        assert_eq!(Position::of(w.current()), Position { id, point: (1, 4) });
        command(&mut w, Action::Travel(true));
        assert_eq!(Position::of(w.current()).point, (0, 0));
        command(&mut w, Action::Travel(false));
        assert_eq!(Position::of(w.current()).point, (1, 4));
        edit(&mut w, Input::GoTo(2, 2));
        command(&mut w, Action::Travel(false));
        assert_eq!(Position::of(w.current()), Position { id, point: (2, 2) });
        assert!(w.tab_history.forward.is_empty());
    }
}
