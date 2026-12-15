//! Start native panels on the window thread (required by AppKit), then let
//! iced poll the result without running a nested modal loop in update.
use super::{Event, Workspace};
use iced::{Task, window};
use rfd::AsyncFileDialog;
use std::path::PathBuf;

#[derive(PartialEq)]
pub(super) struct Origin {
    tab: u64,
    revision: u64,
    path: Option<PathBuf>,
    pending: Option<crate::files::Command>,
}

impl Workspace {
    fn origin(&self) -> Origin {
        let tab = self.current();
        Origin {
            tab: tab.id,
            revision: tab.revision,
            path: tab.file.path.clone(),
            pending: tab.file.pending,
        }
    }

    pub(super) fn native<T: Send + 'static>(
        &mut self,
        show: impl FnOnce(&dyn window::Window) -> Task<Option<T>> + Send + 'static,
        finish: impl Fn(T) -> Event + Send + 'static,
    ) -> Task<Event> {
        let Some(main) = self.windows.main else {
            return Task::none();
        };
        if self.native_origin.is_some() {
            return Task::none();
        }
        self.native_origin = Some(self.origin());
        window::run(main, show)
            .then(|task| task)
            .map(move |answer| Event::Native(answer.map(&finish).map(Box::new)))
    }

    pub(super) fn pick(
        &mut self,
        dialog: AsyncFileDialog,
        finish: impl Fn(PathBuf) -> Event + Send + 'static,
    ) -> Task<Event> {
        self.native(
            move |win| Task::future(dialog.set_parent(win).pick_file()),
            move |file| finish(file.path().to_owned()),
        )
    }

    pub(super) fn destination(
        &mut self,
        dialog: AsyncFileDialog,
        finish: impl Fn(PathBuf) -> Event + Send + 'static,
    ) -> Task<Event> {
        self.native(
            move |win| Task::future(dialog.set_parent(win).save_file()),
            move |file| finish(file.path().to_owned()),
        )
    }

    pub(super) fn finish_native(&mut self, answer: Option<Box<Event>>) -> Option<Event> {
        let origin = self.native_origin.take()?;
        if origin != self.origin() {
            return None;
        }
        answer.map(|event| *event)
    }
}

// GTK can leave the editor interactive while its chooser is visible.
// Keep processing rendering, disk monitoring and other background replies.
impl Event {
    pub(super) fn blocked_by_native(&self) -> bool {
        use super::{Message, session};
        match self {
            Self::Preferences(session::Action::Refreshed(..) | session::Action::Installed(..)) => {
                false
            }
            Self::Project(crate::project::Command::Loaded(..)) => false,
            Self::Window(super::windows::Action::Native(_, window::Event::CloseRequested))
            | Self::Project(_)
            | Self::Preferences(_)
            | Self::Config(_)
            | Self::DismissDialog
            | Self::Export(_)
            | Self::File(_)
            | Self::Menu(_)
            | Self::Quit
            | Self::Section(_)
            | Self::Select(_)
            | Self::Close(_)
            | Self::CloseGroup(..)
            | Self::Cycle(_)
            | Self::Press(_)
            | Self::Reopen(..)
            | Self::DropPath(_)
            | Self::Tab(
                _,
                Message::Document(_)
                | Message::Editor(_)
                | Message::File(_)
                | Message::ClipboardImage(_)
                | Message::TableCsv(_)
                | Message::Follow(_),
            ) => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Message,
        document::Input,
        files::{Command, File},
    };

    fn workspace() -> Workspace {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        w.windows.main = Some(window::Id::unique());
        w
    }

    fn reply(event: Event) -> Event {
        Event::Native(Some(Box::new(event)))
    }

    #[test]
    fn cancelled_picker_allows_reopening_and_blocks_nested_commands() {
        let mut w = workspace();
        let _ = w.update(Event::File(Command::Open));
        assert!(w.native_origin.is_some());
        let _ = w.update(Event::File(Command::New));
        assert_eq!(w.tabs.len(), 1);
        let _ = w.update(Event::Native(None));
        assert!(w.native_origin.is_none());
        let _ = w.update(Event::File(Command::Open));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Документ.adoc");
        std::fs::write(&path, "Hello").unwrap();
        let _ = w.update(reply(Event::Project(crate::project::Command::Open(path))));
        assert_eq!(w.current().text, "Hello");
    }

    #[test]
    fn save_as_during_close_can_be_cancelled_then_completed() {
        let mut w = workspace();
        let id = w.current().id;
        let _ = w.update(Event::Tab(
            id,
            Message::Document(Input::Type("draft".into())),
        ));
        let _ = w.update(Event::File(Command::Close));
        let _ = w.update(Event::File(Command::Save));
        assert!(w.native_origin.is_some());
        let _ = w.update(Event::Native(None));
        assert_eq!(w.current().file.pending, Some(Command::Close));
        assert!(w.current().file.dirty);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saved.adoc");
        let _ = w.update(Event::File(Command::Save));
        let _ = w.update(reply(Event::SaveTo(Command::Save, path.clone())));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "draft");
        assert!(w.current().text.is_empty());
    }

    #[test]
    fn late_save_cannot_write_a_different_revision_or_tab() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stale.adoc");
        for switch in [true, false] {
            let mut w = workspace();
            let _ = w.update(Event::File(Command::SaveAs));
            assert!(w.native_origin.is_some());
            if switch {
                let _ = w.add(File::default());
            } else {
                w.tabs[0].revision += 1;
            }
            let _ = w.update(reply(Event::SaveTo(Command::SaveAs, path.clone())));
            assert!(!path.exists());
            assert!(w.native_origin.is_none());
        }
    }
}
