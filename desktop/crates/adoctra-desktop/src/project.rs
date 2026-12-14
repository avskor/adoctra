//! A project is a directory tree shared by all tabs. Only expanded folders
//! are read. A response belongs to the project generation that requested it.
use crate::appearance;
use crate::i18n::tr;
use crate::{App, menu::Action, tabs::Event};
use iced::{
    Color, Element, Length, Task,
    widget::{Space, button, column, container, mouse_area, row, scrollable, text, tooltip},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

#[derive(Debug, Clone)]
pub enum Command {
    Toggle(PathBuf),
    Open(PathBuf),
    Image(PathBuf),
    Refresh,
    Loaded(u64, Arc<Listings>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    path: PathBuf,
    pub(crate) name: String,
    pub(crate) directory: bool,
    pub(crate) image: bool,
}

pub(crate) fn relocate(item: &Path, old: &Path, new: Option<&Path>) -> Option<PathBuf> {
    match item.strip_prefix(old) {
        Ok(rest) if rest.as_os_str().is_empty() => new.map(Path::to_owned),
        Ok(rest) => Some(new?.join(rest)),
        Err(_) => Some(item.to_owned()),
    }
}

fn read(path: &Path) -> std::io::Result<Arc<[Entry]>> {
    read_except(path, None)
}

pub(crate) fn read_except(path: &Path, exclude: Option<&Path>) -> std::io::Result<Arc<[Entry]>> {
    let mut entries = Vec::new();
    for child in fs::read_dir(path)? {
        let child = child?;
        if exclude.is_some_and(|doc| doc == child.path()) {
            continue;
        }
        let kind = child.file_type()?;
        // Never follow directory symlinks into cycles or another tree.
        if !kind.is_dir() && !kind.is_file() {
            continue;
        }
        let name = child.file_name().to_string_lossy().into_owned();
        if kind.is_dir() && matches!(name.as_str(), ".git" | ".hg" | ".svn") {
            continue;
        }
        entries.push(Entry {
            path: child.path(),
            name,
            directory: kind.is_dir(),
            image: kind.is_file() && crate::files::is_image(&child.path()),
        });
    }
    entries.sort_by_cached_key(|e| (!e.directory, e.name.to_lowercase()));
    Ok(entries.into())
}

// Shared by Quick open and project search. Dropping the owner cancels the walk.
const LIMIT: usize = 20_000;
#[derive(Default, Debug)]
pub struct Scan {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) incomplete: bool,
}

pub(crate) fn scan(root: PathBuf, owner: &Weak<()>) -> Scan {
    scan_filtered(root, owner, |_, _| true)
}

pub(crate) fn scan_filtered(
    root: PathBuf,
    owner: &Weak<()>,
    mut accept: impl FnMut(&Path, bool) -> bool,
) -> Scan {
    let mut result = Scan::default();
    let mut pending = VecDeque::from([root.clone()]);
    let mut visited = 0;
    while let Some(dir) = pending.pop_front() {
        if owner.strong_count() == 0 {
            break;
        }
        let Ok(entries) = read_except(&dir, None) else {
            result.incomplete = true;
            continue;
        };
        for entry in entries.iter() {
            if owner.strong_count() == 0 {
                return result;
            }
            let Ok(relative) = entry.path.strip_prefix(&root) else {
                continue;
            };
            if !accept(relative, entry.directory) {
                continue;
            }
            if visited == LIMIT {
                result.incomplete = true;
                return result;
            }
            visited += 1;
            if entry.directory {
                if !matches!(entry.name.as_str(), "target" | "node_modules" | ".venv") {
                    pending.push_back(entry.path.clone());
                }
            } else if !entry.image {
                result.paths.push(entry.path.clone());
            }
        }
    }
    result
}

type Listings = HashMap<PathBuf, Result<Arc<[Entry]>, String>>;

// Discover expanded folders through their parents. Saved paths and previous
// listings can be stale, including when a folder was replaced by a symlink.
fn snapshot(
    root: PathBuf,
    expanded: &HashSet<PathBuf>,
    previous: &Arc<Listings>,
    dirty: Option<&HashSet<PathBuf>>,
) -> Arc<Listings> {
    let mut listings = Listings::new();
    let mut pending = vec![root];
    while let Some(path) = pending.pop() {
        let listing = if dirty.is_some_and(|changed| !changed.contains(&path))
            && let Some(entries) = previous.get(&path)
        {
            entries.clone()
        } else {
            read(&path).map_err(|e| e.to_string())
        };
        if let Ok(entries) = &listing {
            pending.extend(
                entries
                    .iter()
                    .filter(|e| e.directory && expanded.contains(&e.path))
                    .map(|e| e.path.clone()),
            );
        }
        listings.insert(path, listing);
    }
    if listings == **previous {
        previous.clone()
    } else {
        Arc::new(listings)
    }
}

#[derive(Default)]
pub struct Project {
    pub git: Option<Arc<adoctra_git::Snapshot>>,
    pub root: Option<PathBuf>,
    pub main: Option<PathBuf>,
    generation: u64,
    busy: bool,
    pending: HashSet<PathBuf>,
    pub(crate) expanded: HashSet<PathBuf>,
    listings: Arc<Listings>,
}

impl Project {
    pub fn set_root(&mut self, root: Option<PathBuf>) -> Task<Event> {
        self.restore(root, HashSet::new())
    }

    pub(crate) fn restore(
        &mut self,
        root: Option<PathBuf>,
        expanded: HashSet<PathBuf>,
    ) -> Task<Event> {
        if self.root != root {
            self.main = None;
        }
        self.root = root;
        self.expanded = expanded;
        self.listings = Arc::default();
        self.update(Command::Refresh)
    }

    pub(crate) fn directories(&self) -> impl Iterator<Item = &PathBuf> {
        self.root.iter().chain(self.listings.keys())
    }

    pub(crate) fn changed(&mut self, paths: &BTreeSet<PathBuf>) -> Task<Event> {
        for path in paths {
            for dir in [Some(path.as_path()), path.parent()].into_iter().flatten() {
                if self.root.as_deref() == Some(dir) || self.listings.contains_key(dir) {
                    self.pending.insert(dir.to_owned());
                }
            }
        }
        self.flush()
    }

    fn flush(&mut self) -> Task<Event> {
        if self.busy || self.pending.is_empty() {
            return Task::none();
        }
        let dirty = std::mem::take(&mut self.pending);
        self.load(Some(dirty))
    }

    pub fn update(&mut self, cmd: Command) -> Task<Event> {
        match cmd {
            Command::Loaded(generation, listings) => {
                if generation == self.generation {
                    self.busy = false;
                    self.listings = listings;
                    return self.flush();
                }
                return Task::none();
            }
            Command::Toggle(path) => {
                if !self.expanded.remove(&path) {
                    self.expanded.insert(path);
                }
            }
            Command::Refresh => {}
            Command::Open(_) | Command::Image(_) => unreachable!("workspace opens files"),
        }
        self.pending.clear();
        self.load(None)
    }

    fn load(&mut self, dirty: Option<HashSet<PathBuf>>) -> Task<Event> {
        self.generation += 1;
        self.busy = self.root.is_some();
        let Some(root) = self.root.clone() else {
            return Task::none();
        };
        let generation = self.generation;
        let expanded = self.expanded.clone();
        let previous = self.listings.clone();
        Task::perform(
            blocking::unblock(move || snapshot(root, &expanded, &previous, dirty.as_ref())),
            move |listings| Event::Project(Command::Loaded(generation, listings)),
        )
    }

    fn actions(path: &Path, directory: bool) -> Element<'static, Event> {
        tooltip(
            button(text("…").size(15))
                .padding([2, 7])
                .style(button::text)
                .on_press(crate::tabs::Workspace::item_actions(path, directory)),
            tr("Действия с файлом или папкой", "File or folder actions"),
            tooltip::Position::Right,
        )
        .style(container::rounded_box)
        .into()
    }

    pub fn view<'a>(&'a self, width: f32, tabs: &[App], active: usize) -> Element<'a, Event> {
        let Some(root) = &self.root else {
            return container(
                button(text(tr("Открыть папку…", "Open folder…")).size(14))
                    .on_press(Event::Menu(Action::OpenFolder)),
            )
            .padding(12)
            .into();
        };
        let open: HashMap<_, _> = tabs
            .iter()
            .enumerate()
            .filter_map(|(i, tab)| Some((tab.file.path.as_deref()?, (i == active, tab.file.dirty))))
            .collect();
        let name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy();
        let title = button(
            text(name.to_string())
                .size(14)
                .wrapping(text::Wrapping::None),
        )
        .width(Length::Fill)
        .style(button::text)
        .on_press(Event::Menu(Action::OpenFolder));
        let header = row![
            tooltip(
                title,
                text(root.display().to_string()).size(13),
                tooltip::Position::Right
            )
            .style(container::rounded_box),
            Self::actions(root, true),
            tooltip(
                button("↻")
                    .style(button::text)
                    .on_press(Event::Project(Command::Refresh)),
                tr("Обновить", "Refresh"),
                tooltip::Position::Bottom
            )
            .style(container::rounded_box)
        ]
        .align_y(iced::Alignment::Center);
        let header =
            mouse_area(header).on_right_press(crate::tabs::Workspace::item_actions(root, true));
        let mut items = column![].width(Length::Fill);
        // Keep rendering independent of the filesystem, including for hover
        // and caret blink frames.
        let mut stack = vec![(root, 0usize, None::<&Entry>)];
        while let Some((path, depth, entry)) = stack.pop() {
            if let Some(e) = entry {
                let (selected, dirty) = open.get(path.as_path()).copied().unwrap_or_default();
                let mark = if e.directory {
                    if self.expanded.contains(path) {
                        "▾"
                    } else {
                        "▸"
                    }
                } else if self.main.as_deref() == Some(path.as_path()) {
                    if dirty { "★●" } else { "★" }
                } else if dirty {
                    "●"
                } else {
                    ""
                };
                let indent = (depth.saturating_sub(1) as f32 * 13.).min(width * 0.5);
                let status = self.git.as_ref().and_then(|s| s.files.get(path));
                let symbol = status.map(|s| s.mark()).or_else(|| {
                    self.git
                        .as_ref()
                        .is_some_and(|s| s.folders.contains(path))
                        .then_some('●')
                });
                let badge = symbol.map(|c| {
                    text(c.to_string()).size(13).width(17).color(match c {
                        '?' | 'A' => appearance::choose(
                            Color::from_rgb8(20, 120, 56),
                            Color::from_rgb8(110, 220, 150),
                        ),
                        'D' | '!' => {
                            appearance::choose(Color::from_rgb8(185, 40, 36), appearance::ERROR)
                        }
                        'M' => {
                            appearance::choose(Color::from_rgb8(152, 93, 0), appearance::WARNING)
                        }
                        _ => appearance::choose(Color::from_rgb8(34, 90, 166), appearance::ACCENT),
                    })
                });
                let label = row![
                    Space::new().width(indent),
                    text(mark)
                        .size(13)
                        .width(if mark == "★●" { 28 } else { 17 }),
                    text(&e.name)
                        .size(13)
                        .wrapping(text::Wrapping::None)
                        .width(Length::Fill),
                    badge
                ]
                .align_y(iced::Alignment::Center);
                let wrap = |item: Element<'a, Event>| {
                    mouse_area(
                        row![item, Self::actions(path, e.directory)]
                            .height(28)
                            .align_y(iced::Alignment::Center),
                    )
                    .on_right_press(crate::tabs::Workspace::item_actions(path, e.directory))
                };
                if e.image {
                    let add = button(text("+").size(14))
                        .style(button::text)
                        .padding([2, 8])
                        .on_press_maybe(
                            tabs[active]
                                .document
                                .is_some()
                                .then(|| Event::Project(Command::Image(path.clone()))),
                        );
                    items = items.push(wrap(
                        row![
                            container(label)
                                .clip(true)
                                .width(Length::Fill)
                                .padding([4, 8]),
                            tooltip(
                                add,
                                tr("Вставить изображение", "Insert image"),
                                tooltip::Position::Right
                            )
                            .style(container::rounded_box)
                        ]
                        .height(28)
                        .width(Length::Fill)
                        .into(),
                    ));
                    continue;
                }
                let command = if e.directory {
                    Command::Toggle(path.clone())
                } else {
                    Command::Open(path.clone())
                };
                let item = button(label)
                    .width(Length::Fill)
                    .height(28)
                    .padding([4, 8])
                    .style(move |theme, status| {
                        let mut style = button::text(theme, status);
                        style.text_color = if selected {
                            appearance::choose(Color::from_rgb8(31, 83, 157), appearance::ACCENT)
                        } else {
                            appearance::choose(Color::from_rgb8(43, 55, 72), appearance::TEXT)
                        };
                        if selected || status == button::Status::Hovered {
                            style.background = Some(
                                appearance::choose(
                                    Color::from_rgb8(216, 231, 251),
                                    appearance::HOVER,
                                )
                                .into(),
                            );
                        }
                        style
                    })
                    .on_press(Event::Project(command));
                items = items.push(wrap(
                    tooltip(
                        item,
                        text(if let Some(s) = status {
                            ui_format!(
                                "{} · индекс {} · рабочая папка {}",
                                "{} · index {} · working tree {}",
                                path.display(),
                                s.staged.unwrap_or('–'),
                                s.disk.unwrap_or('–')
                            )
                        } else {
                            path.display().to_string()
                        })
                        .size(13),
                        tooltip::Position::Right,
                    )
                    .style(container::rounded_box)
                    .into(),
                ));
                if !e.directory || !self.expanded.contains(path) {
                    continue;
                }
            }
            let message = match self.listings.get(path) {
                Some(Ok(entries)) if !entries.is_empty() => {
                    stack.extend(entries.iter().rev().map(|e| (&e.path, depth + 1, Some(e))));
                    continue;
                }
                Some(Ok(_)) => tr("Пустая папка", "Empty folder"),
                Some(Err(message)) => message.as_str(),
                None => tr("Загрузка…", "Loading…"),
            };
            items = items.push(
                container(text(message).size(12).color(appearance::choose(
                    Color::from_rgb8(83, 99, 120),
                    appearance::MUTED,
                )))
                .padding([4, 16]),
            );
        }
        column![header, scrollable(items).height(Length::Fill)].into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(
        root: PathBuf,
        expanded: &HashSet<PathBuf>,
        previous: &Arc<Listings>,
    ) -> Arc<Listings> {
        super::snapshot(root, expanded, previous, None)
    }
    #[test]
    fn folders_first_and_only_one_level_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["part.adoc", "A.adoc", "рисунок.PNG"] {
            fs::write(root.join(name), "").unwrap();
        }
        fs::create_dir(root.join(".git")).unwrap();
        fs::create_dir(root.join("Главы")).unwrap();
        fs::write(root.join("Главы/one.adoc"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root, root.join("loop")).unwrap();
        let entries = read(root).unwrap();
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["Главы", "A.adoc", "part.adoc", "рисунок.PNG"]
        );
        assert!(entries[3].image);
    }

    #[test]
    fn snapshots_track_only_visible_folders_and_reuse_unchanged_trees() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("Главы");
        fs::create_dir(&folder).unwrap();
        let expanded = HashSet::from([folder.clone()]);
        let scan = |previous: &Arc<Listings>| snapshot(root.to_owned(), &expanded, previous);
        let empty = scan(&Arc::default());
        let file = folder.join("первая.adoc");
        fs::write(&file, "first").unwrap();
        let added = scan(&empty);
        assert_eq!(added[&folder].as_ref().unwrap()[0].path, file);
        fs::write(&file, "changed text").unwrap();
        assert!(Arc::ptr_eq(&added, &scan(&added)));
        let renamed = folder.join("second.adoc");
        fs::rename(&file, &renamed).unwrap();
        let changed = scan(&added);
        assert_eq!(changed[&folder].as_ref().unwrap()[0].path, renamed);
        let collapsed = snapshot(root.to_owned(), &HashSet::new(), &changed);
        assert!(!collapsed.contains_key(&folder));
        fs::remove_file(renamed).unwrap();
        assert_eq!(scan(&changed), empty);
        fs::remove_dir(&folder).unwrap();
        assert!(!scan(&changed).contains_key(&folder));
    }

    #[test]
    fn notifications_reuse_siblings_and_queue_changes_during_a_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let expanded = HashSet::from([a.clone(), b.clone()]);
        let before = snapshot(root.clone(), &expanded, &Arc::default());
        fs::write(a.join("new"), "hi").unwrap();
        let after = super::snapshot(
            root.clone(),
            &expanded,
            &before,
            Some(&HashSet::from([a.clone()])),
        );
        assert_eq!(after[&a].as_ref().unwrap().len(), 1);
        assert!(Arc::ptr_eq(
            before[&b].as_ref().unwrap(),
            after[&b].as_ref().unwrap()
        ));
        let mut p = Project::default();
        let _ = p.restore(Some(root), expanded);
        let _ = p.update(Command::Loaded(p.generation, before));
        let _ = p.changed(&BTreeSet::from([a.join("new")]));
        let first = p.generation;
        let _ = p.changed(&BTreeSet::from([b.join("other")]));
        assert_eq!(p.pending, HashSet::from([b]));
        let _ = p.update(Command::Loaded(first, after));
        assert!(p.busy && p.pending.is_empty() && p.generation > first);
    }

    #[test]
    fn overlapping_checks_are_skipped_and_stale_results_do_not_clear_busy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let mut p = Project::default();
        let _ = p.set_root(Some(root.clone()));
        let initial = p.generation;
        let _ = p.changed(&BTreeSet::from([dir.path().to_owned()]));
        assert_eq!(p.generation, initial);
        let _ = p.update(Command::Refresh);
        let _ = p.update(Command::Loaded(initial, Arc::default()));
        assert!(p.busy);
        let listing = snapshot(root, &p.expanded, &p.listings);
        let _ = p.update(Command::Loaded(p.generation, listing.clone()));
        assert!(!p.busy);
        let _ = p.changed(&BTreeSet::from([dir.path().to_owned()]));
        assert!(p.busy);
        assert!(Arc::ptr_eq(&listing, &p.listings));
    }

    #[test]
    fn unavailable_project_recovers_without_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let expanded = HashSet::new();
        let missing = snapshot(root.clone(), &expanded, &Arc::default());
        assert!(missing[&root].is_err());
        fs::create_dir(&root).unwrap();
        let restored = snapshot(root.clone(), &expanded, &missing);
        assert!(restored[&root].as_ref().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn replacing_an_expanded_folder_with_a_link_does_not_read_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("chapters");
        fs::create_dir(&folder).unwrap();
        let expanded = HashSet::from([folder.clone()]);
        let previous = snapshot(root.to_owned(), &expanded, &Arc::default());
        fs::remove_dir(&folder).unwrap();
        std::os::unix::fs::symlink(root, &folder).unwrap();
        let next = snapshot(root.to_owned(), &expanded, &previous);
        assert!(!next.contains_key(&folder));
        assert!(next[root].as_ref().unwrap().is_empty());
    }

    #[test]
    fn late_reads_do_not_repopulate_a_different_project() {
        let mut p = Project::default();
        let a = PathBuf::from("a");
        let _ = p.set_root(Some(a.clone()));
        let generation = p.generation;
        let _ = p.update(Command::Toggle(a.join("nested")));
        let _ = p.set_root(Some("b".into()));
        let _ = p.update(Command::Loaded(
            generation,
            Arc::new(HashMap::from([(a, Ok(Arc::from([])))])),
        ));
        assert!(p.listings.is_empty() && p.expanded.is_empty());
    }
}
