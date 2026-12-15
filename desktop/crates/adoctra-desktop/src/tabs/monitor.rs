//! Check disk metadata and write changed drafts off the UI thread.
use super::{Event, Workspace, route};
use crate::i18n::tr;
use crate::{
    document::Input,
    files::{self, File},
    recovery::Backup,
};
use iced::{Task, futures::Stream};
use std::{path::PathBuf, sync::Arc, time::Duration};

pub fn ticks() -> impl Stream<Item = Event> {
    iced::futures::stream::unfold((), |()| async {
        async_io::Timer::after(Duration::from_secs(2)).await;
        Some((Event::Tick, ()))
    })
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    backups: Vec<(u64, u64, Option<String>)>,
    changes: Vec<Change>,
}

#[derive(Clone, Debug)]
struct Change {
    id: u64,
    path: PathBuf,
    before: files::Stamp,
    stamp: files::Stamp,
    bytes: Option<Arc<Vec<u8>>>,
}

impl Change {
    fn check(id: u64, path: PathBuf, before: files::Stamp, direct: bool) -> Option<Self> {
        let stamp = files::Stamp::read(&path);
        // An atomic replacement can preserve both size and modification time.
        if !direct && stamp == before {
            return None;
        }
        let bytes = stamp.bytes(&path).map(Arc::new);
        Some(Self {
            id,
            path,
            before,
            stamp,
            bytes,
        })
    }
}

impl Workspace {
    pub(super) fn refresh_resources(&mut self) -> Task<Event> {
        self.refresh_at(self.active)
    }
    pub(super) fn refresh_at(&mut self, index: usize) -> Task<Event> {
        let id = self.tabs[index].id;
        let buffers = self.buffers(id);
        let tab = &mut self.tabs[index];
        tab.buffers = buffers;
        route(id, tab.refresh_preview(true))
    }

    pub(super) fn check_resources(
        &mut self,
        paths: &Arc<std::collections::BTreeSet<PathBuf>>,
    ) -> Task<Event> {
        self.check_at(self.active, paths)
    }
    pub(super) fn check_at(
        &mut self,
        index: usize,
        paths: &Arc<std::collections::BTreeSet<PathBuf>>,
    ) -> Task<Event> {
        if !self.document {
            return Task::none();
        }
        let tab = &self.tabs[index];
        // A direct event also covers replacements with an unchanged stamp.
        if paths
            .iter()
            .any(|path| tab.analysis.dependencies.contains_key(path))
        {
            return self.refresh_at(index);
        }
        if paths.is_disjoint(&tab.analysis.resource_dirs) {
            return Task::none();
        }
        let analysis = tab.analysis.clone();
        let paths = paths.clone();
        let (id, revision) = (tab.id, tab.revision);
        Task::perform(
            blocking::unblock(move || {
                analysis.dependencies.iter().any(|(path, before)| {
                    path.parent().is_some_and(|parent| paths.contains(parent))
                        && files::Stamp::read(path) != *before
                })
            }),
            move |changed| changed.then_some(Event::ResourcesChanged(id, revision)),
        )
        .and_then(Task::done)
    }

    fn recovery_dir(&self) -> Option<PathBuf> {
        Some(self.state_path.as_ref()?.parent()?.join("recovery"))
    }

    pub(super) fn restore_drafts(&mut self) -> Vec<Task<Event>> {
        let mut tasks = Vec::new();
        let Some(dir) = self.recovery_dir().filter(|_| self.settings.backups) else {
            return tasks;
        };
        for (draft, backup) in Backup::recover(&dir) {
            tasks.push(self.add(File::recovered(draft.name, draft.text)));
            let tab = &mut self.tabs[self.active];
            tab.backup = backup;
            if let Some(doc) = &mut tab.document {
                doc.update(
                    Input::GoTo(draft.line.min(doc.last_line()), draft.column),
                    &tab.text,
                    &tab.analysis,
                );
                tab.follow_cursor();
                tab.render_document();
            }
        }
        tasks
    }

    pub(super) fn tick(&mut self, checkpoint: bool) -> Task<Event> {
        if self.monitor_busy {
            return Task::none();
        }
        let dir = self
            .recovery_dir()
            .filter(|_| checkpoint && self.settings.backups);
        let mut writes = Vec::new();
        let mut watches = Vec::new();
        for tab in &mut self.tabs {
            if let Some(dir) = &dir
                && let Some(write) = tab.checkpoint(dir)
            {
                writes.push(write);
            }
            if let Some(&direct) = self.pending_checks.get(&tab.id)
                && let Some(path) = &tab.file.path
            {
                watches.push((tab.id, path.clone(), tab.file.stamp, direct));
            }
        }
        self.pending_checks.clear();
        if watches.is_empty() && writes.is_empty() {
            return Task::none();
        }
        self.monitor_busy = true;
        Task::perform(
            blocking::unblock(move || {
                let mut report = Report::default();
                for job in writes {
                    report.backups.push((
                        job.id,
                        job.revision,
                        job.run().err().map(|e| e.to_string()),
                    ));
                }
                for (id, path, before, direct) in watches {
                    if let Some(change) = Change::check(id, path, before, direct) {
                        report.changes.push(change);
                    }
                }
                report
            }),
            Event::Checked,
        )
    }

    pub(super) fn checked(&mut self, report: Report) {
        self.monitor_busy = false;
        for (id, revision, error) in report.backups {
            if let Some(i) = self.index(id) {
                self.tabs[i].checkpoint_done(revision, error);
            }
        }
        for Change {
            id,
            path,
            before,
            stamp,
            bytes,
        } in report.changes
        {
            let Some(i) = self.index(id) else { continue };
            let tab = &mut self.tabs[i];
            if tab.file.path.as_ref() != Some(&path) || tab.file.stamp != before {
                continue;
            }
            if let Some(dialog) = &mut self.comparison {
                dialog.invalidate(id);
            }
            tab.file.observe(stamp, bytes.as_deref().map(Vec::as_slice));
            tab.render_document();
            tab.send_viewport();
        }
    }

    pub(super) fn reload(&mut self, confirmed: bool) -> Task<Event> {
        let tab = self.current();
        let Some(path) = tab.file.path.clone() else {
            return Task::none();
        };
        if tab.file.dirty && !confirmed {
            let dialog = rfd::AsyncMessageDialog::new()
                .set_title(tr("Загрузить версию с диска?", "Reload from disk?"))
                .set_description(tr(
                    "Несохранённые правки этой вкладки будут потеряны.",
                    "Unsaved changes in this tab will be lost.",
                ))
                .set_level(rfd::MessageLevel::Warning)
                .set_buttons(rfd::MessageButtons::OkCancel);
            return self.native(
                move |win| {
                    Task::future(dialog.set_parent(win).show())
                        .map(|result| (result == rfd::MessageDialogResult::Ok).then_some(()))
                },
                |_| Event::ReloadConfirmed,
            );
        }
        match File::read(path) {
            Ok(file) => {
                let i = self.active;
                let id = self.tabs[i].id;
                self.tabs[i].buffers = self.buffers(id);
                let reload = route(id, self.tabs[i].reload_file(file));
                Task::batch([
                    reload,
                    self.diagram_preferences.configure(
                        self.project.root.as_deref(),
                        &mut self.tabs[i],
                        false,
                    ),
                ])
            }
            Err(e) => {
                self.tabs[self.active].file.error = Some(ui_format!(
                    "Не удалось загрузить файл. {e}",
                    "Could not reload the file. {e}"
                ));
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, files::Command};
    use std::{fs, path::Path};

    fn workspace(dir: &Path) -> Workspace {
        let mut w = Workspace::empty(true, false);
        w.state_path = Some(dir.join("config/session.json"));
        w
    }

    fn edit(w: &mut Workspace, input: Input) {
        let _ = w.update(Event::Tab(w.current().id, Message::Document(input)));
    }

    fn changed(w: &Workspace) -> Report {
        let t = w.current();
        Report {
            changes: Change::check(t.id, t.file.path.clone().unwrap(), t.file.stamp, false)
                .into_iter()
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn resource_changes_refresh_only_the_active_preview_and_preserve_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let root = adoctra_host::canonicalize(dir.path()).unwrap();
        let book = root.join("book.adoc");
        let part = root.join("part.adoc");
        fs::write(&book, "= Book\n\ninclude::part.adoc[]").unwrap();
        fs::write(&part, "Part").unwrap();
        let mut w = workspace(&root);
        let _ = w.open(part.clone());
        edit(&mut w, Input::Insert("Draft ".into()));
        let _ = w.open(book);
        let tab = w.current();
        let (id, revision) = (tab.id, tab.revision);
        let text = tab.text.clone();
        let analysis =
            crate::analysis::analyze_file(&text, tab.file.path.as_deref(), tab.buffers.clone());
        assert!(analysis.body.contains("Draft Part"));
        let _ = w.update(Event::Tab(
            id,
            Message::Parsed {
                revision,
                analysis: Arc::new(analysis),
                ms: 0.,
            },
        ));
        let _ = w.update(Event::Disk(Arc::new([root.join("other.adoc")].into())));
        assert_eq!(w.current().revision, revision);
        fs::write(&part, "Changed on disk").unwrap();
        let _ = w.update(Event::Disk(Arc::new([part].into())));
        assert_eq!(w.current().revision, revision + 1);
        assert!(w.current().parsing && w.current().cached_diagrams_only);
        assert_eq!(w.current().text, text);
        assert!(!w.current().file.dirty);
        assert_eq!(w.current().buffers[0].1, "Draft Part");
        let _ = w.update(Event::ResourcesChanged(id, revision));
        assert_eq!(w.current().revision, revision + 1);
        let _ = w.update(Event::ResourcesChanged(id, revision + 1));
        assert!(w.current().stale);
    }

    #[test]
    fn direct_event_checks_contents_even_with_an_identical_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file.adoc");
        fs::write(&path, "old").unwrap();
        let mut w = workspace(dir.path());
        let _ = w.open(path.clone());
        let id = w.current().id;
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, "new").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let change = Change::check(id, path, w.current().file.stamp, true).unwrap();
        w.checked(Report {
            changes: vec![change],
            ..Default::default()
        });
        assert!(w.current().file.external.is_some());
        assert_eq!(w.current().text, "old");
    }

    #[test]
    fn only_affected_documents_are_queued_while_a_backup_is_running() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(dir.path());
        let mut paths = Vec::new();
        for filename in ["a.adoc", "b.adoc"] {
            let path = dir.path().join(filename);
            fs::write(&path, "original").unwrap();
            let _ = w.open(path.clone());
            paths.push(path);
        }
        w.monitor_busy = true;
        let _ = w.update(Event::Disk(Arc::new([paths[0].clone()].into())));
        assert_eq!(w.pending_checks.len(), 1);
        assert!(w.pending_checks[&w.tabs[0].id]);
        let _ = w.update(Event::Disk(Arc::new([dir.path().to_owned()].into())));
        assert!(w.pending_checks[&w.tabs[0].id]);
        assert!(!w.pending_checks[&w.tabs[1].id]);
        let _ = w.update(Event::Checked(Report::default()));
        assert!(w.monitor_busy && w.pending_checks.is_empty());
    }

    #[test]
    fn only_abandoned_snapshots_reopen_and_never_overwrite_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("глава.adoc");
        fs::write(&path, "на диске").unwrap();
        let mut w = workspace(dir.path());
        let _ = w.open(path.clone());
        edit(&mut w, Input::Insert("первый ".into()));
        let backups = w.recovery_dir().unwrap();
        w.tabs[0].checkpoint(&backups).unwrap().run().unwrap();
        assert!(w.tabs[0].checkpoint(&backups).is_none());
        edit(&mut w, Input::Insert("второй ".into()));
        w.tabs[0].checkpoint(&backups).unwrap().run().unwrap();
        let _ = w.add(File::default());
        edit(&mut w, Input::Insert("без имени".into()));
        w.tabs[1].checkpoint(&backups).unwrap().run().unwrap();
        let mut next = workspace(dir.path());
        assert!(next.restore_drafts().is_empty());
        drop(w);
        assert_eq!(next.restore_drafts().len(), 2);
        let saved = next
            .tabs
            .iter()
            .find(|t| t.file.recovered.as_deref() == Some("глава.adoc"))
            .unwrap();
        assert_eq!(saved.text, "первый второй на диске");
        assert_eq!(saved.document.as_ref().unwrap().char_position(), (0, 14));
        assert!(
            next.tabs
                .iter()
                .all(|t| t.file.path.is_none() && t.file.dirty && t.diagrams.is_none())
        );
        assert!(next.tabs.iter().any(|t| t.text == "без имени"));
        let _ = next.update(Event::Quit);
        let _ = next.file_command(Command::Discard);
        let _ = next.file_command(Command::Discard);
        assert_eq!(fs::read_to_string(path).unwrap(), "на диске");
        assert_eq!(fs::read_dir(backups).unwrap().count(), 0);
    }

    #[test]
    fn undo_save_and_close_retire_in_flight_backups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("edit.adoc");
        fs::write(&path, "base").unwrap();
        let mut w = workspace(dir.path());
        let _ = w.open(path);
        let backups = w.recovery_dir().unwrap();
        for n in 0..3 {
            edit(&mut w, Input::Insert("x".into()));
            let delayed = w.tabs[0].checkpoint(&backups).unwrap();
            match n {
                0 => edit(&mut w, Input::Undo(false)),
                1 => {
                    let _ = w.file_command(Command::Save);
                }
                _ => {
                    let _ = w.file_command(Command::Close);
                    let _ = w.file_command(Command::Discard);
                }
            }
            delayed.run().unwrap();
            assert_eq!(fs::read_dir(&backups).unwrap().count(), 0);
        }
    }

    #[test]
    fn comparing_a_conflict_does_not_replace_edits_and_tracks_new_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chapter.adoc");
        fs::write(&path, "base").unwrap();
        let mut w = workspace(dir.path());
        let _ = w.open(path.clone());
        edit(&mut w, Input::Insert("mine ".into()));
        let before = w.current().text.clone();
        fs::write(&path, "external").unwrap();
        w.checked(changed(&w));
        let _ = w.update(Event::File(Command::Compare));
        assert!(!w.comparison.as_ref().unwrap().stale);
        fs::write(&path, "external again").unwrap();
        w.checked(changed(&w));
        assert!(w.comparison.as_ref().unwrap().stale);
        let _ = w.update(Event::DismissDialog);
        assert!(w.comparison.is_none());
        assert_eq!(w.current().text, before);
        assert!(w.current().file.external.is_some() && w.current().file.dirty);
        assert_eq!(fs::read_to_string(path).unwrap(), "external again");
    }

    #[test]
    fn reload_is_explicit_and_a_stale_check_cannot_replace_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.adoc");
        fs::write(&path, "base").unwrap();
        let mut w = workspace(dir.path());
        let _ = w.open(path.clone());
        edit(&mut w, Input::GoTo(0, 4));
        fs::write(&path, "ёж").unwrap();
        // Force a size change even on coarse timestamp filesystems.
        fs::write(&path, "я").unwrap();
        let report = changed(&w);
        w.checked(report.clone());
        assert!(w.current().file.external.is_some());
        assert_eq!(w.current().text, "base");
        let _ = w.file_command(Command::Reload);
        assert_eq!(w.current().text, "я");
        assert!(!w.current().file.dirty);
        assert_eq!(
            w.current().document.as_ref().unwrap().char_position(),
            (0, 1)
        );
        edit(&mut w, Input::Insert("!".into()));
        w.checked(report);
        assert!(w.current().file.external.is_none());
        fs::remove_file(&path).unwrap();
        w.checked(changed(&w));
        assert!(w.current().file.external.is_some());
        let _ = w.file_command(Command::Keep);
        assert!(w.current().file.dirty);
        assert_eq!(w.current().text, "я!");
        assert!(!path.exists());
    }
}
