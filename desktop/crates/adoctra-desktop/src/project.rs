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
    collections::{HashMap, HashSet, VecDeque},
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
    Loaded(u64, PathBuf, Result<Arc<[Entry]>, String>),
}

#[derive(Debug, Clone)]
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
    let mut result = Scan::default();
    let mut pending = VecDeque::from([root]);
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

#[derive(Default)]
pub struct Project {
    pub root: Option<PathBuf>,
    generation: u64,
    pub(crate) expanded: HashSet<PathBuf>,
    listings: HashMap<PathBuf, Result<Arc<[Entry]>, String>>,
}

impl Project {
    pub fn set_root(&mut self, root: Option<PathBuf>) -> Task<Event> {
        self.root = root;
        self.expanded.clear();
        self.update(Command::Refresh)
    }

    fn load(&self, path: PathBuf) -> Task<Event> {
        let generation = self.generation;
        Task::perform(
            async move {
                let result = read(&path).map_err(|e| e.to_string());
                Command::Loaded(generation, path, result)
            },
            Event::Project,
        )
    }

    pub fn update(&mut self, cmd: Command) -> Task<Event> {
        match cmd {
            Command::Refresh => {
                self.generation += 1;
                self.listings.clear();
                if let Some(root) = &self.root {
                    return self.load(root.clone());
                }
            }
            Command::Loaded(generation, path, listing) => {
                if generation == self.generation {
                    // A saved expansion is a hint, never a path to read directly.
                    // Discover children through the current directory listing.
                    let children = listing
                        .iter()
                        .flat_map(|entries| entries.iter())
                        .filter(|e| e.directory && self.expanded.contains(&e.path))
                        .map(|e| self.load(e.path.clone()));
                    let tasks = Task::batch(children);
                    self.listings.insert(path, listing);
                    return tasks;
                }
            }
            Command::Toggle(path) => {
                if !self.expanded.remove(&path) {
                    self.expanded.insert(path.clone());
                    if !self.listings.contains_key(&path) {
                        return self.load(path);
                    }
                }
            }
            Command::Open(_) | Command::Image(_) => unreachable!("workspace opens files"),
        }
        Task::none()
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
                } else if dirty {
                    "●"
                } else {
                    ""
                };
                let indent = (depth.saturating_sub(1) as f32 * 13.).min(width * 0.5);
                let label = row![
                    Space::new().width(indent),
                    text(mark).size(13).width(17),
                    text(&e.name).size(13).wrapping(text::Wrapping::None)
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
                        text(path.display().to_string()).size(13),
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
    fn late_reads_do_not_repopulate_a_different_project() {
        let mut p = Project::default();
        let a = PathBuf::from("a");
        let _ = p.set_root(Some(a.clone()));
        let generation = p.generation;
        let _ = p.update(Command::Toggle(a.join("nested")));
        let _ = p.set_root(Some("b".into()));
        let _ = p.update(Command::Loaded(generation, a, Ok(Arc::new([]))));
        assert!(p.listings.is_empty() && p.expanded.is_empty());
    }
}
