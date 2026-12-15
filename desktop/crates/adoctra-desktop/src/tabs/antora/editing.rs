//! Navigation edits stay in the document buffer so ordinary undo and save apply.
use super::{Action, Catalog, Event, Workspace, manage, route, tr};
use adoctra_antora::Nav;
use iced::{
    Element, Length, Task,
    widget::{button, column, container, mouse_area, row, text},
};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub enum Edit {
    Create(PathBuf, &'static str),
    Manage(PathBuf, manage::Operation),
    Usages(PathBuf),
    Add(PathBuf),
    Drag(Nav),
    Drop(Nav),
    Shift(Nav, i32),
}

fn event(edit: Edit) -> Event {
    Event::Antora(Action::Edit(edit))
}

fn menu(items: Vec<(&'static str, Edit)>) -> Element<'static, Event> {
    container(
        column(items.into_iter().map(|(label, edit)| {
            button(text(label).size(14))
                .padding([7, 12])
                .width(Length::Fill)
                .style(crate::menu::item_style)
                .on_press(event(edit))
                .into()
        }))
        .width(258),
    )
    .padding(5)
    .style(container::rounded_box)
    .into()
}

pub(super) fn module_menu(path: PathBuf) -> Element<'static, Event> {
    menu(vec![
        (
            tr("Новая страница…", "New page…"),
            Edit::Create(path.clone(), "pages"),
        ),
        (
            tr("Новый фрагмент…", "New partial…"),
            Edit::Create(path.clone(), "partials"),
        ),
        (
            tr("Новый пример…", "New example…"),
            Edit::Create(path, "examples"),
        ),
    ])
}

pub(super) fn resource_menu(path: PathBuf, outside: bool) -> Element<'static, Event> {
    let mut items = vec![(
        tr("Найти использования", "Find usages"),
        Edit::Usages(path.clone()),
    )];
    if outside {
        items.push((
            tr("Добавить в меню", "Add to navigation"),
            Edit::Add(path.clone()),
        ))
    }
    items.push((
        tr("Переименовать / переместить…", "Rename / move…"),
        Edit::Manage(path.clone(), manage::Operation::Rename),
    ));
    items.push((
        tr("В корзину…", "Move to Trash…"),
        Edit::Manage(path, manage::Operation::Trash),
    ));
    menu(items)
}

pub(super) fn nav_row(
    node: &Nav,
    label: String,
    active: Option<&PathBuf>,
    drag: Option<&Nav>,
) -> Element<'static, Event> {
    let selected = active.is_some() && node.path.as_ref() == active;
    let entry = button(text(label).size(14))
        .width(Length::Fill)
        .style(if selected {
            button::primary
        } else {
            button::text
        })
        .on_press_maybe(
            node.path
                .clone()
                .map(|p| Event::Antora(Action::Open(p, node.anchor.clone()))),
        );
    if node.depth == 0 {
        return entry.into();
    }
    let grip = mouse_area(container(text("⠿").size(17)).padding(4))
        .interaction(iced::mouse::Interaction::Grab)
        .on_press(event(Edit::Drag(node.clone())));
    let mut line = mouse_area(row![grip, entry].align_y(iced::Alignment::Center));
    if drag.is_some() {
        line = line.on_release(event(Edit::Drop(node.clone())));
    }
    let node = node.clone();
    iced_aw::ContextMenu::new(line, move || {
        menu(vec![
            (
                tr("Увеличить вложенность", "Indent"),
                Edit::Shift(node.clone(), 1),
            ),
            (
                tr("Уменьшить вложенность", "Outdent"),
                Edit::Shift(node.clone(), -1),
            ),
        ])
    })
    .into()
}

fn depth(s: &str) -> usize {
    s.trim_start().bytes().take_while(|b| *b == b'*').count()
}

// Move a complete contiguous list subtree. Never absorb comments, includes or headings.
fn rearrange(source: &str, node: &Nav, target: Option<&Nav>, shift: i32) -> Option<String> {
    let mut lines: Vec<String> = source.lines().map(String::from).collect();
    let valid = |n: &Nav| {
        n.source == node.source
            && lines
                .get(n.line)
                .is_some_and(|v| v.trim() == n.raw && depth(v) == n.depth && n.depth > 0)
    };
    if !valid(node) {
        return None;
    }
    let start = node.line;
    let end = start
        + 1
        + lines[start + 1..]
            .iter()
            .take_while(|s| depth(s) > node.depth)
            .count();
    let mut insert = start;
    let mut delta = shift;
    if let Some(t) = target {
        if !valid(t) || (start..end).contains(&t.line) {
            return None;
        }
        delta = t.depth as i32 - node.depth as i32;
        insert = if t.line < start {
            t.line
        } else {
            t.line
                + 1
                + lines[t.line + 1..]
                    .iter()
                    .take_while(|s| depth(s) > t.depth)
                    .count()
                - (end - start)
        };
    } else if shift > 0 && (start == 0 || depth(&lines[start - 1]) < node.depth) {
        return None;
    }
    let mut block: Vec<_> = lines.drain(start..end).collect();
    for line in &mut block {
        let n = depth(line);
        let next = n as i32 + delta;
        if !(1..=12).contains(&next) {
            return None;
        }
        let at = line.len() - line.trim_start().len();
        line.replace_range(at..at + n, &"*".repeat(next as usize));
    }
    lines.splice(insert..insert, block);
    let mut result = lines.join("\n");
    if source.ends_with('\n') {
        result.push('\n')
    }
    Some(result)
}

impl Workspace {
    pub(super) fn nav_drafts(&self, cat: &Catalog) -> Option<Vec<Nav>> {
        let files = cat.components.iter().flat_map(|c| &c.nav);
        let draft = |p: &PathBuf| {
            self.tabs
                .iter()
                .find(|t| t.file.dirty && t.file.path.as_ref() == Some(p))
        };
        if !files.clone().any(|p| draft(p).is_some()) {
            return None;
        }
        let mut nodes = Vec::new();
        for p in files {
            if let Some(t) = draft(p) {
                nodes.extend(cat.nav_nodes(p, &t.text));
            } else {
                nodes.extend(cat.nav.iter().filter(|n| &n.source == p).cloned());
            }
        }
        Some(nodes)
    }

    fn nav_for(&self, module: &Path) -> Option<PathBuf> {
        let cat = self.antora.catalog.as_ref()?;
        let c = cat
            .components
            .iter()
            .find(|c| module.parent() == Some(c.root.join("modules").as_path()))?;
        c.nav
            .iter()
            .find(|p| p.starts_with(module))
            .or_else(|| c.nav.first())
            .cloned()
    }

    pub(in crate::tabs) fn page_id(&self, nav: &Path, page: &Path) -> io::Result<String> {
        let cat = self
            .antora
            .catalog
            .as_ref()
            .ok_or_else(|| io::Error::other("Antora"))?;
        let source = cat
            .items
            .get(nav)
            .ok_or_else(|| io::Error::other("nav.adoc"))?;
        let root = cat.components[source.component].root.join("modules");
        let mut parts = page.strip_prefix(root).map_err(io::Error::other)?.iter();
        let module = parts
            .next()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::other("modules"))?;
        parts.next();
        let file = parts
            .collect::<PathBuf>()
            .to_string_lossy()
            .replace('\\', "/");
        Ok(if source.module == module {
            file
        } else {
            format!("{module}:{file}")
        })
    }

    pub(super) fn start_creation(&mut self, base: PathBuf, folder: &'static str) -> Task<Event> {
        let nav = if folder == "pages" {
            self.nav_for(&base)
        } else {
            None
        };
        self.create_resource(base, folder, nav)
    }

    fn edit_nav(
        &mut self,
        path: PathBuf,
        change: impl FnOnce(&str) -> Option<String>,
    ) -> Task<Event> {
        if !self
            .project
            .root
            .as_ref()
            .is_some_and(|r| manage::check_entry(r, &path, false).is_ok())
        {
            return Task::none();
        }
        let open = self.open(path.clone());
        let tab = &mut self.tabs[self.active];
        if tab.file.path.as_ref() != Some(&path) || tab.document.is_none() || tab.prompting() {
            return open;
        }
        let Some(next) = change(&tab.text) else {
            tab.file.error = Some(
                tr(
                    "Проверьте положение пункта в файле меню.",
                    "Check the item position in the navigation file.",
                )
                .into(),
            );
            return open;
        };
        if next == tab.text {
            return open;
        }
        Task::batch([
            open,
            route(
                tab.id,
                tab.update(crate::Message::Document(
                    crate::document::Input::ProjectReplace(next),
                )),
            ),
        ])
    }

    pub(in crate::tabs) fn append_nav(&mut self, path: PathBuf, id: String) -> Task<Event> {
        self.edit_nav(path, |src| {
            let prefix = format!("xref:{id}[");
            if src.lines().any(|l| {
                l.trim()
                    .trim_start_matches('*')
                    .trim_start()
                    .starts_with(&prefix)
            }) {
                return Some(src.into());
            }
            let sep = if src.is_empty() || src.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            Some(format!("{src}{sep}* {prefix}]\n"))
        })
    }

    pub(super) fn antora_edit(&mut self, edit: Edit) -> Task<Event> {
        match edit {
            Edit::Create(base, folder) => self.start_creation(base, folder),
            Edit::Manage(path, op) => {
                let _ = self.manage_action(manage::Action::Open(path, false));
                self.manage_action(manage::Action::Choose(op))
            }
            Edit::Usages(p) => self.suggest_references(&p, &p, false),
            Edit::Add(p) => {
                if let Some(cat) = &self.antora.catalog
                    && let Some(item) = cat.items.get(&p)
                    && let Some(nav) = self.nav_for(
                        &cat.components[item.component]
                            .root
                            .join("modules")
                            .join(&item.module),
                    )
                    && let Ok(id) = self.page_id(&nav, &p)
                {
                    return self.append_nav(nav, id);
                }
                self.tabs[self.active].file.error = Some(
                    tr(
                        "Сначала укажите файл меню в antora.yml.",
                        "Configure a navigation file in antora.yml first.",
                    )
                    .into(),
                );
                Task::none()
            }
            Edit::Drag(n) => {
                self.antora.dragging = Some(n);
                Task::none()
            }
            Edit::Drop(t) => {
                if let Some(n) = self.antora.dragging.take()
                    && n.source == t.source
                    && n.line != t.line
                {
                    return self.edit_nav(n.source.clone(), |s| rearrange(s, &n, Some(&t), 0));
                }
                Task::none()
            }
            Edit::Shift(n, d) => self.edit_nav(n.source.clone(), |s| rearrange(s, &n, None, d)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_reorders_subtrees_and_checks_stale_lines() {
        let source = "* A\n** B\n* C\n* D";
        let nodes = Catalog::default().nav_nodes(Path::new("nav.adoc"), source);
        assert_eq!(
            rearrange(source, &nodes[0], Some(&nodes[2]), 0).unwrap(),
            "* C\n* A\n** B\n* D"
        );
        assert_eq!(
            rearrange(source, &nodes[2], None, 1).unwrap(),
            "* A\n** B\n** C\n* D"
        );
        assert!(rearrange(source, &nodes[0], Some(&nodes[1]), 0).is_none());
        assert!(rearrange("* Other", &nodes[0], None, 1).is_none());
    }
}
