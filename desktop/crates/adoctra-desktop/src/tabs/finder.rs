//! Translate Apple's open-document and quit events on the AppKit thread.
use super::{Event, Workspace};
use fmv_macos_events::{Event as AppleEvent, Inbox};
use iced::{Task, futures::channel::mpsc};

impl Workspace {
    pub fn boot_with_finder(inbox: Inbox) -> (Self, Task<Event>) {
        let (mut workspace, boot) = Self::boot();
        let (wake, events) = mpsc::unbounded();
        inbox.set_wake(move || {
            let _ = wake.unbounded_send(Event::Finder);
        });
        workspace.finder = inbox;
        // Notifications may have arrived before the wake callback was attached.
        (
            workspace,
            Task::batch([boot, Task::stream(events), Task::done(Event::Finder)]),
        )
    }

    pub(super) fn finder_events(&mut self) -> Task<Event> {
        let mut tasks = Vec::new();
        for event in self.finder.drain() {
            match event {
                AppleEvent::Open(paths) => {
                    let blank = self.tabs.len() == 1
                        && self.current().file.path.is_none()
                        && !self.current().file.dirty
                        && self.current().text.is_empty();
                    for path in paths {
                        tasks.push(self.open(path));
                    }
                    if blank && self.tabs.len() > 1 {
                        tasks.push(self.remove(0));
                    }
                }
                AppleEvent::Quit => tasks.push(Task::done(Event::Quit)),
                _ => {}
            }
        }
        Task::batch(tasks)
    }
}
