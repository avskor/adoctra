//! An unsaved buffer has a private snapshot and a separate, stable lock file.
//! Replacing the snapshot must not release the lock held by a running editor.
use crate::{App, files};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Serialize, Deserialize)]
pub struct Draft {
    pub name: String,
    pub text: String,
    pub line: usize,
    pub column: usize,
}

struct Lease {
    lock: fs::File,
    path: PathBuf,
}

impl Lease {
    fn create(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let tmp = tempfile::Builder::new()
            .prefix("draft-")
            .suffix(".lock")
            .tempfile_in(dir)?;
        tmp.as_file().try_lock().map_err(io::Error::from)?;
        let (lock, path) = tmp.keep()?;
        Ok(Self { lock, path })
    }
    fn data(&self) -> PathBuf {
        self.path.with_extension("json")
    }
    fn remove(self) -> io::Result<()> {
        match fs::remove_file(self.data()) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        drop(self.lock);
        fs::remove_file(self.path)
    }
}

#[derive(Default)]
pub struct Backup {
    lease: Arc<Mutex<Option<Lease>>>,
    revision: Option<u64>,
    pub error: Option<String>,
}

impl Backup {
    pub fn clear(&mut self) {
        if let Some(lease) = self.lease.lock().unwrap().take()
            && let Err(e) = lease.remove()
        {
            eprintln!(
                "{}",
                ui_format!(
                    "Не удалось удалить аварийную копию. {e}",
                    "Could not delete the recovery copy. {e}"
                )
            );
        }
        *self = Self::default();
    }

    pub fn recover(dir: &Path) -> Vec<(Draft, Self)> {
        let mut found = Vec::new();
        let Ok(entries) = fs::read_dir(dir) else {
            return found;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_file())
                || !entry.file_name().to_string_lossy().starts_with("draft-")
                || path.extension().is_none_or(|s| s != "lock")
            {
                continue;
            }
            let Ok(lock) = fs::OpenOptions::new().read(true).write(true).open(&path) else {
                continue;
            };
            if lock.try_lock().is_err() {
                continue;
            }
            let lease = Lease { lock, path };
            if !lease.data().symlink_metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            let Ok(bytes) = fs::read(lease.data()) else {
                continue;
            };
            let Ok(draft) = serde_json::from_slice::<Draft>(&bytes) else {
                continue;
            };
            found.push((
                draft,
                Self {
                    lease: Arc::new(Mutex::new(Some(lease))),
                    ..Default::default()
                },
            ));
        }
        found
    }
}

pub struct Write {
    lease: Arc<Mutex<Option<Lease>>>,
    draft: Draft,
    pub id: u64,
    pub revision: u64,
}

impl Write {
    pub fn run(&self) -> io::Result<()> {
        let data = serde_json::to_vec(&self.draft)?;
        // Saving or discarding a tab retires the lease, including queued jobs.
        if let Some(lease) = self.lease.lock().unwrap().as_ref() {
            files::write_atomic(&lease.data(), &data)?;
        }
        Ok(())
    }
}

impl App {
    pub fn checkpoint(&mut self, dir: &Path) -> Option<Write> {
        if !self.file.dirty || self.backup.revision == Some(self.revision) {
            return None;
        }
        let (line, column) = self.document.as_ref()?.char_position();
        let mut lease = self.backup.lease.lock().unwrap();
        if lease.is_none() {
            match Lease::create(dir) {
                Ok(new) => *lease = Some(new),
                Err(e) => {
                    self.backup.error = Some(e.to_string());
                    return None;
                }
            }
        }
        self.backup.revision = Some(self.revision);
        Some(Write {
            lease: self.backup.lease.clone(),
            draft: Draft {
                name: self
                    .file
                    .recovered
                    .clone()
                    .unwrap_or_else(|| self.display_name()),
                text: self.text.clone(),
                line,
                column,
            },
            id: self.id,
            revision: self.revision,
        })
    }

    pub fn checkpoint_done(&mut self, revision: u64, error: Option<String>) {
        if self.backup.revision == Some(revision) {
            if error.is_some() {
                self.backup.revision = None;
            }
            self.backup.error = error;
        }
    }
}
