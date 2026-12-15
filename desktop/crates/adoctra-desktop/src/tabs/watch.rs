//! One non-recursive native watcher for visible folders and document parents.
//! Watching the parent survives editors replacing a file via a temporary name.
use super::{Event, Workspace};
use iced::{
    Subscription,
    futures::{
        SinkExt, Stream, StreamExt,
        channel::mpsc,
        future::{Either, select},
    },
};
use notify::{EventKindMask, RecommendedWatcher, RecursiveMode};
use notify_debouncer_mini::{
    Config, DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer_opt,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

type Paths = BTreeSet<PathBuf>;
const DELAY: Duration = Duration::from_millis(250);
const FALLBACK: Duration = Duration::from_secs(5);

impl Workspace {
    pub(super) fn watches(&self) -> Subscription<Event> {
        let mut dirs = Paths::new();
        if self.document {
            dirs.extend(
                self.tabs
                    .iter()
                    .filter_map(|tab| Some(tab.file.path.as_ref()?.parent()?.to_owned())),
            );
            dirs.extend(self.current().analysis.resource_dirs.iter().cloned());
            if let Some(i) = self.windows.pin.and_then(|id| self.index(id)) {
                dirs.extend(self.tabs[i].analysis.resource_dirs.iter().cloned());
            }
        }
        if let Some(catalog) = &self.antora.catalog {
            dirs.extend(catalog.directories.iter().take(512).cloned());
            dirs.extend(self.project.root.iter().cloned());
        }
        dirs.extend(self.git.watch().cloned());
        dirs.extend(self.diagnostics.directories().cloned());
        if self.sidebar && self.files_visible {
            dirs.extend(self.project.directories().cloned());
        }
        if dirs.is_empty() {
            Subscription::none()
        } else {
            Subscription::run_with(dirs, events)
        }
    }
}

#[cfg(target_os = "linux")]
fn remote_mounts() -> Vec<PathBuf> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    mounts
        .lines()
        .filter_map(|line| {
            let (fields, fs) = line.split_once(" - ")?;
            match fs.split_whitespace().next()? {
                "nfs" | "nfs4" | "cifs" | "smb3" | "9p" | "drvfs" | "fuse.sshfs" | "ceph"
                | "virtiofs" => Some(
                    fields
                        .split_whitespace()
                        .nth(4)?
                        .replace(r"\040", " ")
                        .into(),
                ),
                _ => None,
            }
        })
        .collect()
}

fn needs_polling(path: &Path, remote: &[PathBuf]) -> bool {
    #[cfg(target_os = "windows")]
    if matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::UNC(..)|std::path::Prefix::VerbatimUNC(..)))
    {
        return true;
    }
    #[cfg(target_os = "macos")]
    if path.starts_with("/Volumes") {
        return true;
    }
    #[cfg(target_os = "linux")]
    if let Ok(suffix) = path.strip_prefix("/mnt")
        && let Some(drive) = suffix.iter().next().and_then(|s| s.to_str())
        && drive.len() == 1
        && drive.as_bytes()[0].is_ascii_alphabetic()
    {
        return true;
    }
    remote.iter().any(|mount| path.starts_with(mount))
}

fn register(
    dirs: &Paths,
    tx: mpsc::UnboundedSender<DebounceEventResult>,
) -> (Option<Debouncer<RecommendedWatcher>>, Paths) {
    let config = Config::default()
        .with_timeout(DELAY)
        .with_batch_mode(false)
        .with_notify_config(
            notify::Config::default()
                .with_event_kinds(EventKindMask::CORE)
                .with_follow_symlinks(false),
        );
    let mut watcher = new_debouncer_opt::<_, RecommendedWatcher>(config, move |batch| {
        let _ = tx.unbounded_send(batch);
    })
    .ok();
    #[cfg(target_os = "linux")]
    let remote = remote_mounts();
    #[cfg(not(target_os = "linux"))]
    let remote = Vec::new();
    let mut fallback = Paths::new();
    for dir in dirs {
        if needs_polling(dir, &remote)
            || !watcher
                .as_mut()
                .is_some_and(|w| w.watcher().watch(dir, RecursiveMode::NonRecursive).is_ok())
        {
            fallback.insert(dir.clone());
        }
    }
    (watcher, fallback)
}

fn events(dirs: &Paths) -> impl Stream<Item = Event> + use<> {
    let dirs = dirs.clone();
    iced::stream::channel(4, async move |mut output| {
        let (tx, mut rx) = mpsc::unbounded();
        let (_watcher, mut fallback, dirs) = blocking::unblock(move || {
            let (watcher, fallback) = register(&dirs, tx);
            (watcher, fallback, dirs)
        })
        .await;
        // Reconcile changes between the initial read and native registration.
        if output
            .send(Event::Disk(Arc::new(dirs.clone())))
            .await
            .is_err()
        {
            return;
        }
        let mut timer = if fallback.is_empty() {
            async_io::Timer::never()
        } else {
            async_io::Timer::interval(FALLBACK)
        };
        loop {
            let paths = match select(rx.next(), timer.next()).await {
                Either::Right(_) => fallback.clone(),
                Either::Left((None, _)) => {
                    // The native backend was unavailable or shut down.
                    async_io::Timer::after(FALLBACK).await;
                    dirs.clone()
                }
                Either::Left((Some(first), _)) => {
                    let was_native = fallback.is_empty();
                    // A burst can yield both a continuous and a final notification
                    // a few milliseconds apart. Also group the two sides of a rename.
                    async_io::Timer::after(Duration::from_millis(25)).await;
                    let mut paths = Paths::new();
                    for batch in
                        std::iter::once(first).chain(std::iter::from_fn(|| rx.try_recv().ok()))
                    {
                        match batch {
                            Ok(DebouncedEventBatch::Events(events)) => {
                                paths.extend(events.into_iter().map(|e| e.path))
                            }
                            Ok(_) => paths.extend(dirs.iter().cloned()), // queue overflow
                            Err(_) => {
                                fallback.clone_from(&dirs);
                                paths.extend(dirs.iter().cloned());
                            }
                        }
                    }
                    // Removed directories can lose their native watches.
                    for dir in paths.intersection(&dirs) {
                        if !dir.is_dir() {
                            fallback.insert(dir.clone());
                        }
                    }
                    if was_native && !fallback.is_empty() {
                        timer.set_interval(FALLBACK);
                    }
                    paths
                }
            };
            if output.send(Event::Disk(Arc::new(paths))).await.is_err() {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use std::fs;

    #[test]
    fn fallback_matches_whole_mount_points_and_unavailable_directories() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join("remote");
        assert!(needs_polling(
            &mount.join("nested"),
            std::slice::from_ref(&mount)
        ));
        #[cfg(not(target_os = "macos"))]
        assert!(!needs_polling(
            &dir.path().join("remote-other"),
            std::slice::from_ref(&mount)
        ));
        let (tx, _) = mpsc::unbounded();
        let dirs = Paths::from([mount]);
        let (_, fallback) = register(&dirs, tx);
        assert_eq!(fallback, dirs);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn windows_drives_under_wsl_use_fallback() {
        assert!(needs_polling(Path::new("/mnt/c/Users/test"), &[]));
        assert!(needs_polling(Path::new("/mnt/d"), &[]));
        assert!(!needs_polling(Path::new("/mnt/cache"), &[]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_watch_ignores_reads_and_follows_atomic_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.adoc");
        fs::write(&path, "old").unwrap();
        let dirs = Paths::from([dir.path().to_owned()]);
        let (tx, mut rx) = mpsc::unbounded();
        let (_watcher, fallback) = register(&dirs, tx);
        if !fallback.is_empty() {
            return;
        }
        let _ = fs::read(&path).unwrap();
        let _ = fs::read_dir(dir.path()).unwrap().count();
        std::thread::sleep(DELAY * 2);
        assert!(rx.try_recv().is_err());
        let next = dir.path().join("tmp");
        fs::write(&next, "new").unwrap();
        fs::rename(&next, &path).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < end {
            if let Ok(Ok(DebouncedEventBatch::Events(events))) = rx.try_recv()
                && events.iter().any(|e| e.path == path)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("no event for atomic replacement");
    }
}
