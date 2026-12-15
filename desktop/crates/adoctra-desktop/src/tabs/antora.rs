//! Per-workspace Antora index. Never evaluate playbook extensions or fetch Git refs.
mod editing;
mod problems;
mod versions;
type Origin = (
    PathBuf,
    Option<bool>,
    Option<String>,
    super::config::Options,
);
use super::{Event, Workspace, manage, route, tr};
use adoctra_antora::Catalog;
use editing::{Edit, module_menu, nav_row, resource_menu};
use iced::{
    Element, Length, Task,
    widget::{button, column, pick_list, row, scrollable, text},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    #[default]
    Menu,
    Modules,
    Issues(usize),
}

impl std::fmt::Display for Section {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Menu => tr("Меню", "Menu"),
            Self::Modules => tr("Модули", "Modules"),
            Self::Issues(n) => return write!(f, "{} ({n})", tr("Проблемы", "Issues")),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Destination(String, PathBuf);
impl std::fmt::Display for Destination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Family {
    Pages,
    Images,
    Partials,
    Examples,
    Attachments,
    Navigation,
}
impl Family {
    fn category(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Self::Pages => ("pages", tr("Страницы", "Pages")),
            Self::Images => ("images", tr("Изображения", "Images")),
            Self::Partials => ("partials", tr("Фрагменты", "Partials")),
            Self::Examples => ("examples", tr("Примеры", "Examples")),
            Self::Attachments => ("attachments", tr("Вложения", "Attachments")),
            Self::Navigation => return None,
        })
    }
}

type Modules = BTreeMap<String, BTreeMap<Family, Vec<PathBuf>>>;

fn module_tree(catalog: &Catalog, query: &str) -> Vec<Modules> {
    let query = query.trim().to_lowercase();
    let mut tree = vec![Modules::new(); catalog.components.len()];
    if query.is_empty() {
        for (i, c) in catalog.components.iter().enumerate() {
            let modules = c.root.join("modules");
            for dir in &catalog.directories {
                if dir.parent() == Some(&modules)
                    && let Some(name) = dir.file_name().and_then(|v| v.to_str())
                {
                    tree[i].entry(name.into()).or_default();
                }
            }
        }
    }
    for (path, item) in &catalog.items {
        let family = match item.family.as_str() {
            "page" => Family::Pages,
            "image" => Family::Images,
            "partial" => Family::Partials,
            "example" => Family::Examples,
            "attachment" => Family::Attachments,
            "nav" => Family::Navigation,
            _ => continue,
        };
        if !query.is_empty()
            && ![
                item.module.as_str(),
                &item.file,
                &item.title,
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default(),
            ]
            .iter()
            .any(|s| s.to_lowercase().contains(&query))
        {
            continue;
        }
        tree[item.component]
            .entry(item.module.clone())
            .or_default()
            .entry(family)
            .or_default()
            .push(path.clone());
    }
    tree
}

#[derive(Default)]
pub(super) struct State {
    pub catalog: Option<Arc<Catalog>>,
    pub visible: bool,
    pub offer: Option<PathBuf>,
    origin: Option<Origin>,
    selected: Option<PathBuf>,
    missing: bool,
    standalone: Option<PathBuf>,
    generation: u64,
    search: String,
    section: Section,
    expanded: BTreeSet<PathBuf>,
    tree: Vec<Modules>,
    focused: Option<PathBuf>,
    offset: f32,
    problems: problems::State,
    pub(super) dragging: Option<adoctra_antora::Nav>,
}
#[derive(Clone, Debug)]
pub enum Action {
    Problems(problems::Action),
    Version(Option<PathBuf>),
    Loaded(u64, Option<Arc<Catalog>>),
    Offer(u64, Option<PathBuf>),
    Accept,
    Dismiss,
    Refresh,
    Reconcile(u64),
    Scrolled(f32),
    Search(String),
    Select(Section),
    Toggle(PathBuf),
    Open(PathBuf, Option<String>),
    Create(PathBuf),
    Edit(Edit),
    CopyReference(String),
}

impl Workspace {
    pub(super) fn antora_tab_name(&self, i: usize) -> Option<String> {
        let path = self.tabs[i].file.path.as_ref()?;
        let cat = self.antora.catalog.as_ref()?;
        let item = cat.items.get(path)?;
        if !self.tabs.iter().enumerate().any(|(j, t)| {
            i != j
                && t.file
                    .path
                    .as_ref()
                    .is_some_and(|p| p.file_name() == path.file_name())
        }) {
            return None;
        }
        let mut name = format!("{}:{}", item.module, item.file);
        if cat.components.len() > 1 {
            let c = &cat.components[item.component];
            name = format!("{}@{}:{name}", c.version, c.name);
        }
        Some(name)
    }

    pub(super) fn restore_antora_scroll(&self) -> Task<Event> {
        if self.antora.visible && self.sidebar && self.files_visible && self.antora.offset > 0. {
            return iced::widget::operation::scroll_to(
                iced::widget::Id::new("antora-content"),
                scrollable::AbsoluteOffset {
                    x: 0.,
                    y: self.antora.offset,
                },
            );
        }
        Task::none()
    }

    // Registering a new file watcher emits a batch of directory paths, even
    // when nothing on disk changed. Polling on network drives does the same.
    pub(super) fn antora_disk(&self, paths: &Arc<BTreeSet<PathBuf>>) -> Task<Event> {
        let Some(c) = self.antora.catalog.as_ref() else {
            return Task::none();
        };
        if paths.is_disjoint(&c.directories) {
            return Task::none();
        }
        let generation = self.antora.generation;
        let catalog = c.clone();
        let dirs = paths.clone();
        Task::perform(
            blocking::unblock(move || catalog.changed_in(&dirs)),
            move |changed| changed.then_some(Event::Antora(Action::Reconcile(generation))),
        )
        .and_then(Task::done)
    }

    pub(super) fn sync_antora(&mut self, refresh: bool) -> Task<Event> {
        let mut tasks = vec![];
        let current = self.current().file.path.clone();
        let origin = self.project.root.clone().map(|r| {
            (
                r,
                self.config.antora,
                self.config.playbook.clone(),
                self.config.options,
            )
        });
        let standalone = current.clone().filter(|_| origin.is_none());
        let state = &mut self.antora;
        if state.origin != origin || standalone != state.standalone || refresh {
            if state.origin != origin || standalone != state.standalone {
                state.catalog = None;
                state.selected = None;
                state.missing = false;
                state.offer = None;
                state.search.clear();
                state.section = Section::Menu;
                state.offset = 0.;
                state.expanded.clear();
                state.tree.clear();
                state.problems = Default::default();
                state.focused = None;
            }
            state.origin = origin.clone();
            state.standalone = standalone.clone();
            state.generation += 1;
            let generation = state.generation;
            if let Some((root, mode, choice, options)) = origin
                && mode != Some(false)
            {
                tasks.push(Task::perform(
                    blocking::unblock(move || {
                        Catalog::discover_options(
                            &root,
                            choice.as_deref(),
                            !options.ignore_attributes,
                        )
                        .map(|mut c| {
                            c.skip_cross_checks = options.skip_cross;
                            c
                        })
                        .or_else(|| mode.unwrap_or(false).then(Catalog::default))
                        .map(Arc::new)
                    }),
                    move |c| Event::Antora(Action::Loaded(generation, c)),
                ));
            } else if let Some(doc) = standalone {
                tasks.push(Task::perform(
                    blocking::unblock(move || adoctra_antora::ancestor(&doc)),
                    move |root| Event::Antora(Action::Offer(generation, root)),
                ));
            }
        }
        let catalog = state.catalog.as_ref();
        if state.focused != current {
            state.focused = None;
            if let Some(cat) = catalog
                && let Some(path) = current.as_ref()
                && let Some(item) = cat.items.get(path)
            {
                let root = cat.components[item.component]
                    .root
                    .join("modules")
                    .join(&item.module);
                state
                    .expanded
                    .insert(cat.components[item.component].root.clone());
                state.expanded.insert(root.clone());
                if let Ok(rel) = path.strip_prefix(&root)
                    && let Some(folder) = rel.iter().next()
                {
                    state.expanded.insert(root.join(folder));
                }
                for n in &cat.nav {
                    if n.path.as_ref() == Some(path) {
                        state.expanded.insert(n.source.clone());
                    }
                }
                if state.selected.is_some() {
                    state.selected = Some(cat.components[item.component].root.clone());
                    state.missing = false;
                }
                state.focused = current;
            }
        }
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i != self.active && Some(tab.id) != self.windows.pin {
                continue;
            }
            let next = catalog.filter(|c| {
                tab.file
                    .path
                    .as_ref()
                    .is_some_and(|p| c.items.contains_key(p))
            });
            let previous = &mut tab.file.images.antora;
            if matches!((&previous, next), (None, None))
                || previous
                    .as_ref()
                    .zip(next)
                    .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
            {
                continue;
            }
            *previous = next.cloned();
            tasks.push(route(tab.id, tab.refresh_preview(true)));
        }
        tasks.push(self.sync_antora_problems());
        Task::batch(tasks)
    }

    pub(super) fn antora_action(&mut self, action: Action) -> Task<Event> {
        match action {
            Action::Version(path) => return self.select_antora_version(path),
            Action::Problems(action) => return self.antora_problem_action(action),
            Action::Loaded(generation, c) if generation == self.antora.generation => {
                self.antora.problems.invalidate();
                if let Some(c) = &c {
                    if matches!(self.antora.section, Section::Issues(_)) {
                        self.antora.section = Section::Issues(self.antora.problems.count(c));
                    } else if self.antora.catalog.is_none() && c.nav.is_empty() {
                        self.antora.section = Section::Modules;
                    }
                }
                self.antora.tree = c
                    .as_ref()
                    .map(|cat| module_tree(cat, &self.antora.search))
                    .unwrap_or_default();
                if !c.as_ref().is_some_and(|cat| {
                    cat.components
                        .iter()
                        .any(|v| Some(&v.root) == self.antora.selected.as_ref())
                }) {
                    self.antora.selected = None;
                    self.antora.missing = false;
                }
                self.antora.catalog = c;
                self.resize_current();
            }
            Action::Offer(generation, root) if generation == self.antora.generation => {
                self.antora.offer = root
            }
            Action::Refresh => return self.sync_antora(true),
            Action::Reconcile(generation) if generation == self.antora.generation => {
                return self.sync_antora(true);
            }
            Action::Scrolled(offset) => self.antora.offset = offset,
            Action::CopyReference(id) => return iced::clipboard::write(id),
            Action::Search(query) => {
                if self.antora.section == Section::Modules
                    && let Some(c) = &self.antora.catalog
                {
                    self.antora.tree = module_tree(c, &query);
                }
                self.antora.search = query;
            }
            Action::Select(section) => {
                if section == Section::Modules
                    && let Some(c) = &self.antora.catalog
                {
                    self.antora.tree = module_tree(c, "");
                }
                self.antora.offset = 0.;
                self.antora.section = section;
                self.antora.search.clear();
                return iced::widget::operation::scroll_to(
                    iced::widget::Id::new("antora-content"),
                    scrollable::AbsoluteOffset { x: 0., y: 0. },
                );
            }
            Action::Toggle(path) => {
                if !self.antora.expanded.remove(&path) {
                    self.antora.expanded.insert(path);
                }
            }
            Action::Accept => {
                if let Some(root) = self.antora.offer.take() {
                    return self.set_folder(Some(root));
                }
            }
            Action::Dismiss => self.antora.offer = None,
            Action::Create(dir)
                if self
                    .project
                    .root
                    .as_ref()
                    .is_some_and(|root| manage::check_entry(root, &dir, true).is_ok()) =>
            {
                return self.start_creation(dir.parent().unwrap().to_owned(), "pages");
            }
            Action::Edit(edit) => return self.antora_edit(edit),
            Action::Open(path, _)
                if crate::files::is_image(&path)
                    && self
                        .project
                        .root
                        .as_ref()
                        .is_some_and(|root| manage::check_entry(root, &path, false).is_ok()) =>
            {
                self.picture = Some(path)
            }
            Action::Open(path, anchor)
                if self
                    .project
                    .root
                    .as_ref()
                    .is_some_and(|root| manage::check_entry(root, &path, false).is_ok()) =>
            {
                return self.open_anchor(path, anchor);
            }
            _ => {}
        }
        Task::none()
    }

    pub(super) fn antora_view(&self, catalog: &Catalog, width: f32) -> Element<'_, Event> {
        let state = &self.antora;
        let query = state.search.trim().to_lowercase();
        let matches = |s: &str| query.is_empty() || s.to_lowercase().contains(&query);
        let mut rows = column![].spacing(3);
        let link = |label: String, path: PathBuf, anchor: Option<String>| {
            button(text(label).size(14))
                .width(Length::Fill)
                .style(if state.focused.as_ref() == Some(&path) {
                    button::primary
                } else {
                    button::text
                })
                .on_press(Event::Antora(Action::Open(path, anchor)))
        };
        let group = |path: &PathBuf, name: String, indent: u32| {
            let open = !query.is_empty() || state.expanded.contains(path);
            let arrow = if open { "▾" } else { "▸" };
            let header =
                button(text(format!("{arrow}  {name}")).size(if indent == 0 { 15 } else { 14 }))
                    .padding(iced::Padding::from([3, 5]).left(5 + indent))
                    .style(button::text)
                    .width(Length::Fill)
                    .on_press_maybe(
                        query
                            .is_empty()
                            .then(|| Event::Antora(Action::Toggle(path.clone()))),
                    );
            (open, header)
        };
        let drafts = self.nav_drafts(catalog);
        let nodes = drafts.as_deref().unwrap_or(&catalog.nav);
        let used: BTreeSet<_> = nodes.iter().filter_map(|n| n.path.as_ref()).collect();
        let mut shown = 0;
        let mut destinations = Vec::new();
        let mut order: Vec<_> = (0..catalog.components.len()).collect();
        if catalog.components.len() > 1 {
            order = catalog
                .components
                .iter()
                .map(|c| &c.name)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .flat_map(|name| catalog.versions(name))
                .collect();
        }
        if state.selected.is_none()
            && state.section == Section::Menu
            && let Some(p) = &catalog.site_start
        {
            rows = rows.push(link(
                tr("⌂ Главная сайта", "⌂ Site home").into(),
                p.clone(),
                None,
            ));
        }
        for i in order {
            let c = &catalog.components[i];
            if state.selected.as_ref().is_some_and(|root| root != &c.root) {
                continue;
            }
            let modules = c.root.join("modules");
            for dir in &catalog.directories {
                if dir.file_name().is_some_and(|n| n == "pages")
                    && let Some(parent) = dir.parent()
                    && parent.parent() == Some(modules.as_path())
                    && let Some(module) = parent.file_name()
                {
                    let mut label = module.to_string_lossy().into_owned();
                    if catalog.components.len() > 1 {
                        label = format!("{} {} · {label}", c.name, c.version);
                    }
                    destinations.push(Destination(label, dir.clone()));
                }
            }
            if matches!(state.section, Section::Issues(_)) {
                continue;
            }
            let name = if c.title.is_empty() {
                &c.name
            } else {
                &c.title
            };
            if catalog.components.len() > 1 && state.selected.is_none() {
                let (open, header) = group(&c.root, format!("{name}  {}", c.version_label()), 0);
                rows = rows.push(header);
                if !open {
                    continue;
                }
            }
            let header = text(
                if catalog.components.len() > 1 && state.selected.is_none() {
                    String::new()
                } else {
                    if c.version.is_empty() && catalog.components.len() == 1 {
                        name.clone()
                    } else {
                        format!("{}  {}", name, c.version_label())
                    }
                },
            )
            .size(16)
            .width(Length::Fill);
            rows = if state.section == Section::Modules {
                rows.push(row![
                    header,
                    button(text(tr("+ Модуль", "+ Module")).size(13))
                        .style(button::text)
                        .on_press(Event::Antora(Action::Edit(Edit::Create(
                            c.root.clone(),
                            "modules"
                        ))))
                ])
            } else if catalog.components.len() > 1 && state.selected.is_none() {
                rows
            } else {
                rows.push(header)
            };
            if state.section == Section::Menu {
                if query.is_empty()
                    && let Some(p) = catalog.lookup(i, "ROOT", &c.start, "page")
                {
                    rows = rows.push(link(
                        tr("⌂ Главная", "⌂ Start page").into(),
                        p.clone(),
                        None,
                    ));
                }
                let mut source = None;
                let mut open = true;

                for node in nodes {
                    let Some(item) = catalog.items.get(&node.source) else {
                        continue;
                    };
                    if item.component != i
                        || shown >= 400
                        || !(matches(&node.label) || matches(&item.module))
                    {
                        continue;
                    }
                    if c.nav.len() > 1 && source != Some(&node.source) {
                        source = Some(&node.source);
                        let name = if item.file == "nav.adoc" {
                            item.module.clone()
                        } else {
                            node.source
                                .strip_prefix(&modules)
                                .unwrap_or(&node.source)
                                .display()
                                .to_string()
                        };
                        let (expanded, header) = group(&node.source, name, 0);
                        rows = rows.push(header);
                        open = expanded;
                    }
                    if !open {
                        continue;
                    }
                    let indent = node.depth.saturating_sub(1) + usize::from(c.nav.len() > 1);
                    let label = format!("{}{}", "    ".repeat(indent), node.label);
                    rows = rows.push(nav_row(
                        node,
                        label,
                        state.focused.as_ref(),
                        state.dragging.as_ref(),
                    ));
                    shown += 1;
                }
                if c.nav.is_empty() {
                    rows = rows.push(
                        text(tr(
                            "Меню не задано. Откройте «Модули».",
                            "No menu. Select Modules.",
                        ))
                        .size(14),
                    );
                }
                continue;
            }
            let Some(tree) = state.tree.get(i) else {
                continue;
            };
            for (module, families) in tree {
                if shown >= 400 {
                    break;
                }
                let root = modules.join(module);
                let count: usize = families.values().map(Vec::len).sum();
                let (open, header) = group(&root, format!("{module}  ({count})"), 0);
                let menu_root = root.clone();
                rows = rows.push(iced_aw::ContextMenu::new(header, move || {
                    module_menu(menu_root.clone())
                }));
                if !open {
                    continue;
                }
                for (&family, paths) in families {
                    if shown >= 400 {
                        break;
                    }
                    if let Some((folder, label)) = family.category() {
                        let (open, header) = group(
                            &root.join(folder),
                            format!("{}  ({})", label, paths.len()),
                            16,
                        );
                        rows = rows.push(header);
                        if !open {
                            continue;
                        }
                    }
                    for p in paths {
                        if shown >= 400 {
                            break;
                        }
                        let item = &catalog.items[p];
                        let file = if item.file.is_empty() {
                            p.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            item.file.clone()
                        };
                        let outside = family == Family::Pages && !used.contains(p);
                        let file = if outside {
                            format!("{}  ·  {}", file, tr("вне меню", "outside menu"))
                        } else {
                            file
                        };
                        let entry = if family == Family::Attachments {
                            let id = self
                                .current()
                                .file
                                .path
                                .as_deref()
                                .and_then(|doc| catalog.reference(doc, p, "xref"))
                                .unwrap_or_else(|| {
                                    format!("{}:{module}:attachment${file}", c.name)
                                });
                            button(
                                text(format!("{file}  ·  {}", tr("Копировать ID", "Copy ID")))
                                    .size(14),
                            )
                            .width(Length::Fill)
                            .style(button::text)
                            .on_press(Event::Antora(Action::CopyReference(id)))
                        } else {
                            link(file, p.clone(), None)
                        };
                        let entry = entry.padding(
                            iced::Padding::from([3, 5]).left(if family == Family::Navigation {
                                22
                            } else {
                                40
                            }),
                        );
                        let path = p.clone();
                        rows = rows.push(iced_aw::ContextMenu::new(entry, move || {
                            resource_menu(path.clone(), outside)
                        }));
                        shown += 1;
                    }
                }
            }
            if tree.is_empty() && !query.is_empty() {
                rows = rows.push(text(tr("Ничего не найдено", "No matches")).size(14));
            }
        }
        if matches!(state.section, Section::Issues(_)) {
            rows = rows.push(self.antora_findings(&query));
        } else if catalog.components.is_empty() {
            rows = rows.push(
                text(tr(
                    "Нет локальных компонентов Antora",
                    "No local Antora components",
                ))
                .size(14),
            );
        }
        if shown >= 400 {
            rows = rows.push(
                text(tr(
                    "Показано 400. Уточните поиск.",
                    "Showing 400. Refine the search.",
                ))
                .size(13),
            );
        }
        let mut toolbar = row![
            pick_list(
                [
                    Section::Menu,
                    Section::Modules,
                    Section::Issues(state.problems.count(catalog))
                ],
                Some(state.section),
                |s| Event::Antora(Action::Select(s))
            )
            .text_size(14)
            .width(Length::Fill)
        ]
        .spacing(4);
        if !destinations.is_empty() {
            toolbar = toolbar.push(
                pick_list(destinations, None::<Destination>, |d| {
                    Event::Antora(Action::Create(d.1))
                })
                .placeholder(tr("+ Страница", "+ Page"))
                .text_size(14)
                .width(116),
            );
        }
        column![
            self.version_controls(catalog),
            toolbar,
            iced::widget::Column::with_children(
                matches!(state.section, Section::Issues(_))
                    .then(|| state.problems.controls())
                    .into_iter()
            ),
            row![
                iced::widget::text_input(tr("Поиск в Antora", "Search Antora"), &state.search)
                    .size(14)
                    .on_input(|s| Event::Antora(Action::Search(s))),
                button("↻").on_press(Event::Antora(Action::Refresh))
            ]
            .spacing(4),
            scrollable(rows.width(Length::Fill))
                .id(iced::widget::Id::new("antora-content"))
                .on_scroll(|v| Event::Antora(Action::Scrolled(v.absolute_offset().y)))
                .height(Length::Fill)
        ]
        .padding(6)
        .spacing(5)
        .width(width)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis, files::File, menu, resources::Images};
    use std::{fs, path::Path};
    fn write(root: &Path, s: &str, data: &str) -> PathBuf {
        let path = root.join(s);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }
    #[test]
    fn preview_reads_nested_resources_and_unsaved_drafts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = adoctra_host::canonicalize(tmp.path()).unwrap();
        write(
            &root,
            "antora.yml",
            "name: demo\nversion: '1.0'\nasciidoc:\n  attributes:\n    product: Widget",
        );
        let src = "= Test\n\n{product} {page-module}\n\ninclude::admin:partial$notice.adoc[]\n\nxref:admin:guide.adoc#start[]\n\nimage::logo.svg[]";
        let p = write(&root, "modules/ROOT/pages/index.adoc", src);
        write(
            &root,
            "modules/admin/pages/guide.adoc",
            "= Administration\n\n[[start]]\nStart",
        );
        write(
            &root,
            "modules/admin/partials/notice.adoc",
            "Notice\n\ninclude::example$nested.adoc[]",
        );
        let draft = write(&root, "modules/admin/examples/nested.adoc", "old");
        write(
            &root,
            "modules/ROOT/images/logo.svg",
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"></svg>"#,
        );
        let mut images = Images::default();
        images.antora = Catalog::discover(&root).map(Arc::new);
        let a = analysis::analyze_preview(
            src,
            Some(&p),
            Arc::new(vec![(draft, "draft content".into())]),
            images,
        );
        assert!(
            a.body.contains("Widget ROOT") && a.body.contains("draft content"),
            "{}",
            a.body
        );
        assert!(a.body.contains("data:image/svg"), "{}", a.body);
        assert_eq!(a.links.len(), 3, "{:?}", a.links);
        assert!(
            a.body.contains("Administration") && a.body.contains("#adoctra-page-0"),
            "{}",
            a.body
        );
        assert_eq!(a.antora_pages[0].1.as_deref(), Some("start"));
    }

    #[test]
    fn antora_switches_versions_preserving_tabs_and_offers_fallback() {
        let root = adoctra_host::canonicalize(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/antora-workspace"),
        )
        .unwrap();
        let latest = root.join("api-2.10/modules/ROOT/pages/index.adoc");
        let old = root.join("api-2.9/modules/ROOT/pages/index.adoc");
        let changes = latest.with_file_name("changes.adoc");
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::read(latest.clone()).unwrap());
        let _ = w.set_folder(Some(root.clone()));
        let _ = w.sync_antora(false);
        let catalog = Arc::new(Catalog::discover(&root).unwrap());
        let _ = w.update(Event::Antora(Action::Loaded(
            w.antora.generation,
            Some(catalog.clone()),
        )));
        let _ = w.update(Event::Tab(
            w.current().id,
            crate::Message::Document(crate::document::Input::ProjectReplace("draft".into())),
        ));
        let _ = w.update(Event::Antora(Action::Version(Some(root.join("api-2.9")))));
        assert_eq!(w.current().file.path.as_ref(), Some(&old));
        assert!(w.tabs.iter().any(|t| t.file.dirty && t.text == "draft"));
        let _ = w.update(Event::Antora(Action::Open(changes.clone(), None)));
        assert_eq!(w.antora.selected, Some(root.join("api-2.10")));
        let _ = w.update(Event::Antora(Action::Version(Some(root.join("api-2.9")))));
        assert!(w.antora.missing);
        assert_eq!(w.current().file.path.as_ref(), Some(&changes));
        let _ = w.antora_view(&catalog, 330.);
        let _ = w.update(Event::Antora(Action::Version(None)));
        assert!(w.antora.selected.is_none() && !w.antora.missing);
        let guide = root.join("guide/modules/ROOT/pages/index.adoc");
        let mut images = Images::default();
        images.antora = Some(catalog);
        let a = analysis::analyze_preview(
            &fs::read_to_string(&guide).unwrap(),
            Some(&guide),
            Arc::new(vec![]),
            images,
        );
        assert_eq!(
            a.antora_pages,
            vec![(latest, None), (old, Some("setup".into()))]
        );
    }

    #[test]
    fn antora_create_move_and_edit_navigation_as_draft() {
        let tmp = tempfile::tempdir().unwrap();
        let root = adoctra_host::canonicalize(tmp.path()).unwrap();
        write(
            &root,
            "antora.yml",
            "name: demo\nversion: ~\nnav: [modules/ROOT/nav.adoc]",
        );
        let nav = write(&root, "modules/ROOT/nav.adoc", "* xref:index.adoc[]");
        let p = write(&root, "modules/ROOT/pages/index.adoc", "= Home");
        let other = write(&root, "modules/admin/pages/index.adoc", "= Admin");
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::read(p).unwrap());
        let _ = w.set_folder(Some(root.clone()));
        let _ = w.sync_antora(false);
        let _ = w.update(Event::Antora(Action::Loaded(
            w.antora.generation,
            Catalog::discover(&root).map(Arc::new),
        )));
        let _ = w.open(other);
        let _ = w.sync_antora(false);
        assert_eq!(
            w.antora_tab_name(w.active).as_deref(),
            Some("admin:index.adoc")
        );
        let _ = w.start_creation(root.join("modules/admin"), "pages");
        let _ = w.update(Event::Manage(manage::Action::Name("setup.adoc".into())));
        let _ = w.update(Event::Manage(manage::Action::Apply));
        let page = root.join("modules/admin/pages/setup.adoc");
        assert!(page.exists());
        let tab = &w.tabs[w.index_of_path(&nav).unwrap()];
        assert!(tab.file.dirty);
        assert!(tab.text.contains("* xref:admin:setup.adoc[]"));
        assert_eq!(fs::read_to_string(nav).unwrap(), "* xref:index.adoc[]");
        let _ = w.update(Event::Antora(Action::Loaded(
            w.antora.generation,
            Catalog::discover(&root).map(Arc::new),
        )));
        let _ = w.antora_edit(Edit::Manage(page.clone(), manage::Operation::Rename));
        let _ = w.update(Event::Manage(manage::Action::Module("ROOT".into())));
        let _ = w.update(Event::Manage(manage::Action::Apply));
        assert!(page.exists());
        let token = w.manage.as_ref().unwrap().review_token();
        let _ = w.update(Event::Manage(manage::Action::Count(
            token,
            1,
            false,
            vec![],
        )));
        let _ = w.update(Event::Manage(manage::Action::Apply));
        assert!(!page.exists());
        assert!(root.join("modules/ROOT/pages/setup.adoc").exists());
    }

    #[test]
    fn module_tree_groups_files_and_filters_counts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "antora.yml",
            "name: demo\nversion: ~\nnav: [modules/admin/nav.adoc]",
        );
        write(root, "modules/admin/nav.adoc", "* xref:index.adoc[]");
        write(root, "modules/admin/pages/index.adoc", "= Administration");
        write(root, "modules/admin/pages/topic/page.adoc", "= Параметры");
        write(root, "modules/admin/attachments/data.zip", "");
        write(root, "modules/admin/images/icon.svg", "");
        write(root, "modules/ROOT/pages/index.adoc", "= Home");
        let catalog = Catalog::discover(root).unwrap();
        let tree = module_tree(&catalog, "");
        let admin = &tree[0]["admin"];
        assert_eq!(
            admin.keys().copied().collect::<Vec<_>>(),
            [
                Family::Pages,
                Family::Images,
                Family::Attachments,
                Family::Navigation
            ]
        );
        assert_eq!(admin[&Family::Pages].len(), 2);
        assert_eq!(admin.values().map(Vec::len).sum::<usize>(), 5);
        assert_eq!(tree[0]["ROOT"].len(), 1);
        assert!(Family::Navigation.category().is_none());
        let filtered = module_tree(&catalog, " ПАРАМ ");
        assert_eq!(filtered[0].len(), 1);
        assert_eq!(filtered[0]["admin"].len(), 1);
        assert_eq!(
            filtered[0]["admin"][&Family::Pages],
            [root.join("modules/admin/pages/topic/page.adoc")]
        );
    }

    #[test]
    fn sidebar_separates_modules_and_issues() {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let dir = PathBuf::from("modules/admin");
        let mut c = Catalog::default();
        c.warnings.push(("nav.adoc".into(), "missing".into()));
        let _ = w.antora_action(Action::Loaded(0, Some(Arc::new(c))));
        assert_eq!(w.antora.section, Section::Modules);
        let _ = w.antora_action(Action::Toggle(dir.clone()));
        assert!(w.antora.expanded.contains(&dir));
        let _ = w.antora_action(Action::Search("install".into()));
        let _ = w.antora_action(Action::Select(Section::Issues(1)));
        assert!(w.antora.search.is_empty());
        let _ = w.antora_action(Action::Loaded(0, Some(Arc::new(Catalog::default()))));
        assert_eq!(w.antora.section, Section::Issues(0));
        let _ = w.antora_action(Action::Toggle(dir.clone()));
        assert!(w.antora.expanded.is_empty());
    }

    #[test]
    fn catalog_is_scoped_to_the_active_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(root, "antora.yml", "name: demo\nversion: ~");
        let path = write(root, "modules/ROOT/pages/index.adoc", "= Page");
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::read(path).unwrap());
        let _ = w.set_folder(Some(root.into()));
        let _ = w.sync_antora(false);
        let generation = w.antora.generation;
        let catalog = Catalog::discover(root).map(Arc::new);
        let _ = w.update(Event::Antora(Action::Loaded(generation, catalog.clone())));
        assert!(w.antora.expanded.contains(&root.join("modules/ROOT/pages")));
        let _ = w.update(Event::Menu(menu::Action::Antora));
        assert!(w.sidebar && w.antora.visible && w.current().file.images.antora.is_some());
        let _ = w.update(Event::Menu(menu::Action::CloseFolder));
        let _ = w.update(Event::Antora(Action::Loaded(generation, catalog)));
        assert!(w.antora.catalog.is_none() && w.current().file.images.antora.is_none());
    }
}
