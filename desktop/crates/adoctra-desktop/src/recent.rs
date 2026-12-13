//! Paths only. Session restoration never changes the order of either list.
use crate::{files, i18n::tr, menu::Action, tabs::Event};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const LIMIT: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Document,
    Project,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct History {
    documents: Vec<PathBuf>,
    projects: Vec<PathBuf>,
    #[serde(skip)]
    pub changed: bool,
}

impl History {
    pub fn load(state: &Path) -> Self {
        let mut history: Self = fs::read(state.with_file_name("recent.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        for paths in [&mut history.documents, &mut history.projects] {
            paths.retain(|p| p.is_absolute());
            paths.truncate(LIMIT);
        }
        history
    }

    pub fn save(&self, state: &Path) -> io::Result<()> {
        let path = state.with_file_name("recent.json");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        files::write_atomic(&path, &serde_json::to_vec_pretty(self)?)
    }

    fn paths(&mut self, kind: Kind) -> &mut Vec<PathBuf> {
        match kind {
            Kind::Document => &mut self.documents,
            Kind::Project => &mut self.projects,
        }
    }

    pub fn record(&mut self, kind: Kind, path: &Path) {
        let Ok(path) = std::path::absolute(path) else {
            return;
        };
        if path.to_str().is_none() {
            return;
        }
        let paths = self.paths(kind);
        if paths.first() == Some(&path) {
            return;
        }
        paths.retain(|other| other != &path);
        paths.insert(0, path);
        paths.truncate(LIMIT);
        self.changed = true;
    }

    pub fn remove(&mut self, kind: Kind, path: &Path) {
        self.paths(kind).retain(|item| item != path);
        self.changed = true;
    }

    pub fn clear(&mut self, kind: Kind) {
        self.paths(kind).clear();
        self.changed = true;
    }

    pub fn relocate(&mut self, old: &Path, new: Option<&Path>) {
        for paths in [&mut self.documents, &mut self.projects] {
            let mut seen = std::collections::HashSet::new();
            paths.retain_mut(|path| {
                if path.starts_with(old) {
                    self.changed = true;
                    let Some(dest) = crate::project::relocate(path, old, new) else {
                        return false;
                    };
                    *path = dest;
                }
                seen.insert(path.clone())
            });
        }
    }

    pub fn documents(&self) -> &[PathBuf] {
        &self.documents
    }

    pub fn items(&self, kind: Kind) -> Vec<(String, Option<Event>)> {
        let paths = match kind {
            Kind::Document => &self.documents,
            Kind::Project => &self.projects,
        };
        if paths.is_empty() {
            return vec![(tr("Список пуст", "No recent items").into(), None)];
        }
        let mut items: Vec<_> = paths
            .iter()
            .map(|path| {
                let name = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy();
                let parent = path.parent().unwrap_or(Path::new("")).to_string_lossy();
                let label = if parent.is_empty() {
                    name.into_owned()
                } else {
                    format!("{name}  —  {parent}")
                };
                (
                    label.replace(char::is_control, " "),
                    Some(Event::Reopen(kind, path.clone())),
                )
            })
            .collect();
        items.push((
            tr("Очистить список", "Clear list").into(),
            Some(Event::Menu(Action::ClearRecent(kind))),
        ));
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn newest_first_without_duplicates_and_bounded_per_kind() {
        let dir = tempfile::tempdir().unwrap();
        let mut history = History::default();
        history.record(Kind::Project, dir.path());
        for i in 0..=LIMIT {
            history.record(Kind::Document, &dir.path().join(i.to_string()));
        }
        history.record(Kind::Document, &dir.path().join("1"));
        assert_eq!(history.documents.len(), LIMIT);
        assert_eq!(history.documents[0], dir.path().join("1"));
        assert_eq!(history.documents[1], dir.path().join(LIMIT.to_string()));
        assert_eq!(history.documents.last().unwrap(), &dir.path().join("2"));
        assert_eq!(history.projects, [dir.path()]);
    }
}
