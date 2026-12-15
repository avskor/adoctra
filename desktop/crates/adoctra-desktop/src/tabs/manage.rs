//! Actions for a single entry in the project tree.
use super::{Event, Workspace, project, route, tr};
use crate::project::relocate;
use iced::{
    Element, Length, Task,
    widget::{button, center, column, container, operation, row, text, text_input},
};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

const FIELD: &str = "project-item-name";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    File,
    Folder,
    Rename,
    Trash,
}

impl Operation {
    fn label(self) -> &'static str {
        match self {
            Self::File => tr("Новый файл", "New file"),
            Self::Folder => tr("Новая папка", "New folder"),
            Self::Rename => tr("Переименовать", "Rename"),
            Self::Trash => tr("Переместить в корзину", "Move to Trash"),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    Open(PathBuf, bool),
    Choose(Operation),
    Module(String),
    AddNav(bool),
    Count(std::sync::Weak<()>, usize, bool, Vec<String>),
    Search,
    Settings,
    Main,
    Name(String),
    Apply,
}

pub(super) struct Dialog {
    path: PathBuf,
    directory: bool,
    main: bool,
    root: bool,
    operation: Option<Operation>,
    name: String,
    error: Option<String>,
    modules: Vec<String>,
    target: Option<String>,
    check: Option<std::sync::Arc<()>>,
    usage: Option<(usize, bool)>,
    review: bool,
    changes: Vec<String>,
    create: Option<&'static str>,
    nav: Option<PathBuf>,
    add_nav: bool,
}

impl Dialog {
    #[cfg(test)]
    pub(super) fn review_token(&self) -> std::sync::Weak<()> {
        std::sync::Arc::downgrade(self.check.as_ref().unwrap())
    }

    fn allowed(&self, op: Operation) -> bool {
        match op {
            Operation::File | Operation::Folder => self.directory,
            Operation::Rename | Operation::Trash => !self.root,
        }
    }

    pub(super) fn view(&self) -> Element<'_, Event> {
        let mut body = column![
            text(self.operation.map_or_else(
                || tr("Действия в проекте", "Project actions"),
                Operation::label
            ))
            .size(21),
            text(self.path.display().to_string()).size(14),
        ]
        .spacing(12);
        let mut actions = row![].spacing(10);
        if let Some(op) = self.operation {
            let apply = Event::Manage(Action::Apply);
            let submit = button(match op {
                Operation::File | Operation::Folder => tr("Создать", "Create"),
                Operation::Rename if self.review && self.usage.is_none() => {
                    tr("Показать изменения", "Preview changes")
                }
                Operation::Rename if self.review => tr("Применить", "Apply"),
                _ => op.label(),
            })
            .on_press_maybe(self.check.is_none().then_some(apply.clone()));
            if self.check.is_some() {
                body = body.push(text(tr("Проверяю ссылки…", "Checking references…")));
            }
            if let Some((count, partial)) = self.usage {
                if op == Operation::Rename {
                    body=body.push(text(ui_format!("Предлагаемых замен — {count}. После переноса можно выбрать ссылки для обновления.","Suggested changes — {count}. Select references to update after moving.")));
                } else if count > 0 {
                    body = body.push(
                        text(ui_format!(
                            "Ссылок на ресурс — {count}. После удаления они перестанут работать.",
                            "References to this resource: {count}. They will break after deletion."
                        ))
                        .color(crate::appearance::ERROR),
                    );
                }
                if !self.changes.is_empty() {
                    let entries =
                        iced::widget::column(self.changes.iter().map(|s| text(s).size(13).into()))
                            .spacing(6);
                    body = body.push(iced::widget::scrollable(entries).height(130));
                }
                if partial {
                    body = body.push(text(tr(
                        "Проверены не все файлы.",
                        "Some files could not be checked.",
                    )));
                }
            }
            if op == Operation::Trash {
                body=body.push(text(if self.directory {
                    tr("Переместить папку со всем содержимым в корзину? Сохранённые вкладки этой папки закроются.",
                       "Move this folder and all its contents to Trash? Saved tabs in this folder will close.")
                }else{tr("Переместить файл в корзину и закрыть его вкладку?","Move this file to Trash and close its tab?")}));
                actions = actions.push(submit.style(button::danger));
            } else {
                body = body.push(
                    text_input(
                        if op == Operation::File {
                            tr(
                                "Имя файла, например глава.adoc",
                                "File name, e.g. chapter.adoc",
                            )
                        } else {
                            tr("Новое имя", "New name")
                        },
                        &self.name,
                    )
                    .id(FIELD)
                    .on_input(|s| Event::Manage(Action::Name(s)))
                    .on_submit(apply)
                    .padding(10),
                );
                if op == Operation::Rename && !self.modules.is_empty() {
                    body = body
                        .push(text(tr("Модуль назначения", "Destination module")))
                        .push(iced::widget::pick_list(
                            self.modules.clone(),
                            self.target.clone(),
                            |s| Event::Manage(Action::Module(s)),
                        ));
                }
                if let Some(nav) = &self.nav {
                    body = body
                        .push(
                            iced::widget::checkbox(self.add_nav)
                                .label(tr(
                                    "Добавить в меню (откроется черновик)",
                                    "Add to menu (opens draft)",
                                ))
                                .on_toggle(|v| Event::Manage(Action::AddNav(v))),
                        )
                        .push(text(nav.display().to_string()).size(12));
                }
                actions = actions.push(submit);
            }
        } else {
            if self.root {
                body = body.push(
                    button(tr("Настройки проекта…", "Project settings…"))
                        .width(Length::Fill)
                        .style(button::subtle)
                        .padding(9)
                        .on_press(Event::Manage(Action::Settings)),
                );
            }
            if self.directory {
                body = body.push(
                    button(tr("Найти в папке…", "Find in folder…"))
                        .width(Length::Fill)
                        .style(button::subtle)
                        .padding(9)
                        .on_press(Event::Manage(Action::Search)),
                );
            }
            if !self.directory && super::project_search::document(&self.path) {
                body = body.push(
                    button(if self.main {
                        tr("Снять назначение главного документа", "Unset main document")
                    } else {
                        tr("Назначить главным документом", "Set as main document")
                    })
                    .width(Length::Fill)
                    .style(button::subtle)
                    .padding(9)
                    .on_press(Event::Manage(Action::Main)),
                );
            }
            for op in [
                Operation::File,
                Operation::Folder,
                Operation::Rename,
                Operation::Trash,
            ] {
                if self.allowed(op) {
                    body = body.push(
                        button(text(format!("{}…", op.label())))
                            .width(Length::Fill)
                            .style(button::subtle)
                            .padding(9)
                            .on_press(Event::Manage(Action::Choose(op))),
                    );
                }
            }
        }
        if let Some(error) = &self.error {
            body = body.push(text(error).size(14).color(crate::appearance::choose(
                iced::color!(0xb21e2d),
                crate::appearance::ERROR,
            )))
        }
        actions = actions.push(
            button(tr("Отмена", "Cancel"))
                .style(button::secondary)
                .on_press(Event::DismissDialog),
        );
        center(
            container(body.push(actions))
                .max_width(570)
                .padding(24)
                .style(container::rounded_box),
        )
        .into()
    }
}

// Accept one portable name only. In particular never interpret a typed path.
fn destination(parent: &Path, name: &str) -> io::Result<PathBuf> {
    if name.trim().is_empty()
        || name.trim() != name
        || name.contains(['/', '\\', ':'])
        || name.contains(char::is_control)
        || name.ends_with('.')
        || !matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
        || matches!(name.to_ascii_lowercase().as_str(), ".git" | ".hg" | ".svn")
    {
        return Err(io::Error::other(tr(
            "Укажите одно имя без пути.",
            "Enter a single name without a path.",
        )));
    }
    let path = parent.join(name);
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(path),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::other(tr(
            "Такое имя уже занято.",
            "This name is already in use.",
        ))),
    }
}

fn rename(old: &Path, new: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, old, CWD, new, RenameFlags::NOREPLACE)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fs::rename(old, new)
}

pub(super) fn check_entry(root: &Path, path: &Path, directory: bool) -> io::Result<()> {
    let invalid = || {
        io::Error::other(tr(
            "Объект изменился. Обновите дерево проекта.",
            "The item changed. Refresh the project tree.",
        ))
    };
    let mut current = root.to_owned();
    for part in path.strip_prefix(root).map_err(|_| invalid())?.components() {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        current.push(name);
        let meta = current.symlink_metadata()?;
        if !meta.is_dir() && !(current == path && meta.is_file()) {
            return Err(invalid());
        }
    }
    if path.is_dir() != directory {
        return Err(invalid());
    }
    Ok(())
}

impl Workspace {
    pub(super) fn create_resource(
        &mut self,
        base: PathBuf,
        folder: &'static str,
        nav: Option<PathBuf>,
    ) -> Task<Event> {
        let _ = self.manage_action(Action::Open(base, true));
        let op = if folder == "modules" {
            Operation::Folder
        } else {
            Operation::File
        };
        let task = self.manage_action(Action::Choose(op));
        if let Some(d) = &mut self.manage {
            d.create = Some(folder);
            d.add_nav = nav.is_some();
            d.nav = nav;
            d.name = match folder {
                "modules" => "module",
                "partials" => "partial.adoc",
                "examples" => "example.txt",
                _ => "page.adoc",
            }
            .into();
        }
        task
    }

    pub(super) fn manage_action(&mut self, action: Action) -> Task<Event> {
        let Some(root) = self.project.root.as_ref() else {
            return Task::none();
        };
        if let Action::Open(path, directory) = action {
            if path.starts_with(root) {
                self.manage = Some(Dialog {
                    main: self.project.main.as_ref() == Some(&path),
                    root: path == *root,
                    path,
                    directory,
                    operation: None,
                    name: String::new(),
                    error: None,
                    modules: vec![],
                    target: None,
                    check: None,
                    usage: None,
                    review: false,
                    changes: vec![],
                    create: None,
                    nav: None,
                    add_nav: false,
                });
            }
            return Task::none();
        }
        let Some(d) = self.manage.as_mut() else {
            return Task::none();
        };
        match action {
            Action::Settings if d.root => return self.show_config(),
            Action::Main
                if !d.directory
                    && d.operation.is_none()
                    && super::project_search::document(&d.path) =>
            {
                if !d.main
                    && let Err(e) = check_entry(root, &d.path, false)
                {
                    d.error = Some(e.to_string());
                    return Task::none();
                }
                let main = (!d.main).then(|| d.path.clone());
                if let Err(e) = self.config.save(root, main.as_deref(), self.config.local) {
                    d.error = Some(e.to_string());
                    return Task::none();
                }
                self.project.main = main;
                self.manage = None;
                return self.project.update(project::Command::Refresh);
            }
            Action::Search if d.directory && d.operation.is_none() => {
                if let Err(e) = check_entry(root, &d.path, true) {
                    d.error = Some(e.to_string());
                    return Task::none();
                }
                let folder = d
                    .path
                    .strip_prefix(root)
                    .ok()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(Path::to_owned);
                self.manage = None;
                return self.show_project_search(false, folder);
            }
            Action::Count(token, count, partial, changes) => {
                if d.check
                    .as_ref()
                    .is_some_and(|s| std::sync::Weak::ptr_eq(&std::sync::Arc::downgrade(s), &token))
                {
                    d.check = None;
                    d.usage = Some((count, partial));
                    d.changes = changes;
                }
            }
            Action::Module(name) if d.modules.contains(&name) => {
                d.check = None;
                d.usage = None;
                d.error = None;
                d.target = Some(name)
            }
            Action::AddNav(v) => d.add_nav = v,
            Action::Choose(op) if d.allowed(op) => {
                d.operation = Some(op);
                d.error = None;
                d.name = if op == Operation::Rename {
                    d.path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                } else {
                    String::new()
                };
                if let Some(cat) = &self.antora.catalog
                    && let Some(item) = cat.items.get(&d.path)
                {
                    if op == Operation::Trash {
                        let owner = std::sync::Arc::new(());
                        let token = std::sync::Arc::downgrade(&owner);
                        d.check = Some(owner);
                        let path = d.path.clone();
                        return self.check_antora_usages(path.clone(), path, token);
                    }
                    d.review = op == Operation::Rename;
                    if op == Operation::Rename && item.family == "page" {
                        let base = cat.components[item.component].root.join("modules");
                        d.modules = cat
                            .directories
                            .iter()
                            .filter_map(|dir| {
                                let parent = dir.parent()?;
                                (parent.parent() == Some(&base) && dir.ends_with("pages"))
                                    .then(|| parent.file_name()?.to_str().map(String::from))?
                            })
                            .collect();
                        d.target = Some(item.module.clone());
                    }
                }
                if op != Operation::Trash {
                    return Task::batch([operation::focus(FIELD), operation::select_all(FIELD)]);
                }
            }
            Action::Name(s) => {
                d.error = None;
                if d.review {
                    d.check = None;
                    d.usage = None;
                }
                d.name = s;
            }
            Action::Apply if d.check.is_none() => {
                let Some(op) = d.operation else {
                    return Task::none();
                };
                let mut dialog = self.manage.take().unwrap();
                if dialog.review && dialog.usage.is_none() {
                    let path = dialog.path.clone();
                    let task = match self.rename_target(&dialog, root) {
                        Err(e) => {
                            dialog.error = Some(e.to_string());
                            Task::none()
                        }
                        Ok(new) => {
                            let owner = std::sync::Arc::new(());
                            let token = std::sync::Arc::downgrade(&owner);
                            dialog.check = Some(owner);
                            self.check_antora_usages(path, new, token)
                        }
                    };
                    self.manage = Some(dialog);
                    return task;
                }
                match self.apply_item(&dialog, op) {
                    Ok(task) => return task,
                    Err(error) => {
                        dialog.error = Some(error.to_string());
                        self.manage = Some(dialog);
                    }
                }
            }
            _ => {}
        }
        Task::none()
    }

    fn rename_target(&self, d: &Dialog, root: &Path) -> io::Result<PathBuf> {
        let path = &d.path;
        if d.review
            && (d.name.starts_with('.') || d.name.contains(['#', '[', ']', '{', '}', '$', '@']))
        {
            return Err(io::Error::other(tr(
                "Недопустимое имя ресурса Antora",
                "Invalid Antora resource name",
            )));
        }
        let mut parent = path.parent().unwrap().to_owned();
        if let Some(target) = &d.target {
            let cat = self
                .antora
                .catalog
                .as_ref()
                .ok_or_else(|| io::Error::other("Antora"))?;
            let entry = cat
                .items
                .get(path)
                .ok_or_else(|| io::Error::other("Antora"))?;
            if !d.name.ends_with(".adoc") || d.name.contains(['#', '[', ']', '{', '}', '$', '@']) {
                return Err(io::Error::other(tr(
                    "Укажите имя страницы с расширением .adoc",
                    "Enter a page name ending in .adoc",
                )));
            }
            if target != &entry.module {
                parent = cat.components[entry.component]
                    .root
                    .join("modules")
                    .join(target)
                    .join("pages");
                check_entry(root, &parent, true)?;
            }
        }
        let new = destination(&parent, &d.name)?;
        Ok(new)
    }

    fn apply_item(&mut self, d: &Dialog, op: Operation) -> io::Result<Task<Event>> {
        let root = &self.project.root.clone().unwrap();
        let path = &d.path;
        check_entry(root, path, d.directory)?;
        if !d.allowed(op) || (path == root && matches!(op, Operation::Rename | Operation::Trash)) {
            return Err(io::Error::other(tr(
                "Выберите объект внутри проекта.",
                "Choose an item inside the project.",
            )));
        }
        let mut tasks = Vec::new();
        match op {
            Operation::File | Operation::Folder => {
                let mut parent = path.clone();
                if let Some(folder) = d.create {
                    if d.name.starts_with('.')
                        || d.name.contains(['#', '[', ']', '{', '}', '$', '@'])
                        || (folder == "pages" && !d.name.ends_with(".adoc"))
                    {
                        return Err(io::Error::other(tr(
                            "Проверьте имя ресурса и расширение .adoc для страниц.",
                            "Check resource name and .adoc extension for pages.",
                        )));
                    }
                    parent.push(folder);
                    destination(&parent, &d.name)?;
                    if !parent.exists() {
                        fs::create_dir(&parent)?;
                    }
                    check_entry(root, &parent, true)?;
                }
                let new = destination(&parent, &d.name)?;
                if op == Operation::File {
                    if self.index_of_path(&new).is_some() {
                        return Err(io::Error::other(tr(
                            "Имя используется открытой вкладкой.",
                            "An open tab already uses this name.",
                        )));
                    }
                    let nav_entry = if d.add_nav
                        && let Some(nav) = &d.nav
                    {
                        check_entry(root, nav, false)?;
                        Some((nav, self.page_id(nav, &new)?))
                    } else {
                        None
                    };
                    fs::File::create_new(&new)?;
                    if let Some((nav, id)) = nav_entry {
                        tasks.push(self.append_nav(nav.clone(), id));
                    }
                    tasks.push(self.open(new));
                } else {
                    fs::create_dir(&new)?;
                    if d.create == Some("modules") {
                        fs::create_dir(new.join("pages"))?;
                    }
                }
                if !d.root {
                    self.project.expanded.insert(path.clone());
                }
            }
            Operation::Rename | Operation::Trash => {
                // A tab opened via a different spelling (including a symlink)
                // must not be silently detached by a tree operation.
                let canonical = path.canonicalize()?;
                if self
                    .tabs
                    .iter()
                    .filter_map(|t| t.file.path.as_ref())
                    .any(|p| {
                        !p.starts_with(path)
                            && p.canonicalize().is_ok_and(|p| p.starts_with(&canonical))
                    })
                {
                    return Err(io::Error::other(tr(
                        "Файл открыт по другому пути. Сначала закройте его вкладку.",
                        "This file is open through a different path. Close that tab first.",
                    )));
                }
                let affected: Vec<_> = self
                    .tabs
                    .iter()
                    .enumerate()
                    .filter_map(|(i, tab)| tab.file.path.as_ref()?.starts_with(path).then_some(i))
                    .collect();
                let new = if op == Operation::Rename {
                    let new = self.rename_target(d, root)?;
                    if self
                        .tabs
                        .iter()
                        .any(|t| t.file.path.as_ref().is_some_and(|p| p.starts_with(&new)))
                    {
                        return Err(io::Error::other(tr(
                            "Новое имя используется открытой вкладкой.",
                            "An open tab already uses this name.",
                        )));
                    }
                    rename(path, &new)?;
                    for &i in &affected {
                        let tab = &mut self.tabs[i];
                        let old = tab.file.path.as_ref().unwrap();
                        tab.file.path = relocate(old, path, Some(&new));
                    }
                    Some(new)
                } else {
                    if let Some(i) = affected.iter().find(|&&i| self.tabs[i].file.dirty) {
                        return Err(io::Error::other(ui_format!(
                            "Сначала сохраните изменения в «{}» или закройте вкладку.",
                            "Save changes to “{}” or close its tab first.",
                            self.tabs[*i].file.name()
                        )));
                    }
                    trash::delete(path).map_err(io::Error::other)?;
                    for i in affected.into_iter().rev() {
                        tasks.push(self.remove(i));
                    }
                    None
                };
                if let Some(dest) = &new {
                    tasks.push(self.suggest_references(path, dest, d.directory));
                }
                let moved_main = self
                    .project
                    .main
                    .as_ref()
                    .and_then(|main| relocate(main, path, new.as_deref()));
                if moved_main != self.project.main {
                    if let Err(e) = self
                        .config
                        .save(root, moved_main.as_deref(), self.config.local)
                    {
                        self.config.error = Some(e.to_string());
                    }
                    self.project.main = moved_main;
                }
                self.history.relocate(path, new.as_deref());
                self.tab_history.relocate(path, new.as_deref());
                self.project.expanded = self
                    .project
                    .expanded
                    .drain()
                    .filter_map(|item| relocate(&item, path, new.as_deref()))
                    .collect();
                for i in 0..self.tabs.len() {
                    let tab = &self.tabs[i];
                    let moved = new.as_ref().is_some_and(|dest| {
                        tab.file.path.as_ref().is_some_and(|p| p.starts_with(dest))
                    });
                    let references = i == self.active
                        && (tab.book.is_some()
                            || tab.text.contains("include::")
                            || tab.text.contains("image:"));
                    if !moved && !references {
                        continue;
                    }
                    let id = tab.id;
                    self.tabs[i].buffers = self.buffers(id);
                    tasks.push(route(id, self.tabs[i].refresh()));
                }
            }
        }
        if self.antora.catalog.is_some() {
            tasks.push(self.sync_antora(true));
        }
        tasks.push(self.project.update(project::Command::Refresh));
        Ok(Task::batch(tasks))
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

    fn workspace(dir: &tempfile::TempDir) -> Workspace {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let _ = w.set_folder(Some(dir.path().into()));
        w
    }
    fn choose(w: &mut Workspace, path: &Path, op: Operation) {
        let _ = w.update(Workspace::item_actions(path, path.is_dir()));
        let _ = w.update(Event::Manage(Action::Choose(op)));
    }
    fn submit(w: &mut Workspace, name: &str) {
        let _ = w.update(Event::Manage(Action::Name(name.into())));
        let _ = w.update(Event::Manage(Action::Apply));
    }

    #[test]
    fn book_preview_assignment_follows_renames_and_can_be_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let path = dir.path().join("main.adoc");
        let chapter = dir.path().join("part.adoc");
        fs::write(&path, "include::part.adoc[]").unwrap();
        fs::write(&chapter, "Chapter").unwrap();
        let _ = w.open(chapter);
        let _ = w.update(Workspace::item_actions(&path, false));
        let _ = w.update(Event::Manage(Action::Main));
        assert_eq!(w.current().book.as_ref(), Some(&path));
        let id = w.current().id;
        let _ = w.update(Event::Tab(id, Message::ToggleBook));
        assert!(w.current().local_preview);
        choose(&mut w, &path, Operation::Rename);
        submit(&mut w, "book.adoc");
        let _ = w.update(Event::DismissDialog);
        let renamed = dir.path().join("book.adoc");
        assert_eq!(w.current().book.as_ref(), Some(&renamed));
        let _ = w.update(Workspace::item_actions(&renamed, false));
        let _ = w.update(Event::Manage(Action::Main));
        assert!(w.project.main.is_none() && w.current().book.is_none());
        assert_eq!(w.current().text, "Chapter");
        assert!(!dir.path().join(".adoctra.toml").exists());
    }

    #[test]
    fn rename_moves_dirty_tab_history_and_expanded_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        choose(&mut w, dir.path(), Operation::Folder);
        submit(&mut w, "Главы");
        let folder = dir.path().join("Главы");
        choose(&mut w, &folder, Operation::File);
        submit(&mut w, "one.adoc");
        assert!(folder.join("one.adoc").is_file());
        let id = w.current().id;
        let _ = w.update(Event::Tab(
            id,
            Message::Document(Input::Insert("Привет".into())),
        ));
        choose(&mut w, &folder, Operation::Rename);
        submit(&mut w, "Части");
        let _ = w.update(Event::DismissDialog);
        let new = dir.path().join("Части");
        assert!(w.project.expanded.contains(&new));
        assert!(!w.project.expanded.contains(&folder));
        assert!(!folder.exists());
        let file = new.join("one.adoc");
        assert_eq!(w.current().file.path.as_ref(), Some(&file));
        assert_eq!(w.history.documents(), std::slice::from_ref(&file));
        assert_eq!(w.current().id, id);
        assert!(w.current().file.dirty);
        choose(&mut w, &file, Operation::Rename);
        submit(&mut w, "two.adoc");
        let _ = w.update(Event::DismissDialog);
        let _ = w.update(Event::File(Command::Save));
        assert_eq!(fs::read_to_string(new.join("two.adoc")).unwrap(), "Привет");
        assert!(!file.exists());
        assert!(!w.current().file.dirty);
    }

    #[test]
    fn cannot_overwrite_or_escape_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let file = dir.path().join("one.adoc");
        fs::write(&file, "kept").unwrap();
        choose(&mut w, dir.path(), Operation::File);
        for invalid in [
            "",
            ".",
            "..",
            "../escape",
            "a/b",
            "a\\b",
            "C:foo",
            "one.adoc",
            ".git",
        ] {
            submit(&mut w, invalid);
            assert!(w.manage.as_ref().unwrap().error.is_some());
        }
        let _ = w.update(Event::DismissDialog);
        let other = dir.path().join("two.adoc");
        fs::write(&other, "original").unwrap();
        choose(&mut w, &other, Operation::Rename);
        submit(&mut w, "one.adoc");
        assert!(w.manage.as_ref().unwrap().error.is_some());
        assert_eq!(fs::read_to_string(&file).unwrap(), "kept");
        assert_eq!(fs::read_to_string(&other).unwrap(), "original");
        let _ = w.update(Event::DismissDialog);
        choose(&mut w, dir.path(), Operation::Trash);
        assert!(w.manage.as_ref().unwrap().operation.is_none());
    }

    #[test]
    fn trash_requires_confirmation_and_preserves_dirty_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let folder = dir.path().join("book");
        fs::create_dir(&folder).unwrap();
        let file = folder.join("part.adoc");
        fs::write(&file, "original").unwrap();
        let _ = w.open(file.clone());
        choose(&mut w, &file, Operation::Trash);
        let _ = w.update(Event::DismissDialog);
        assert!(file.exists());
        let _ = w.update(Event::Tab(
            w.current().id,
            Message::Document(Input::Insert("draft".into())),
        ));
        let _ = w.update(Event::Select(0));
        choose(&mut w, &folder, Operation::Trash);
        let _ = w.update(Event::Manage(Action::Apply));
        assert!(w.manage.as_ref().unwrap().error.is_some());
        assert!(w.tabs[1].file.dirty);
        assert_eq!(fs::read_to_string(file).unwrap(), "original");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_folder_replaced_by_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let mut w = workspace(&dir);
        let folder = dir.path().join("chapters");
        fs::create_dir(&folder).unwrap();
        choose(&mut w, &folder, Operation::File);
        fs::remove_dir(&folder).unwrap();
        std::os::unix::fs::symlink(outside.path(), &folder).unwrap();
        submit(&mut w, "new.adoc");
        assert!(w.manage.as_ref().unwrap().error.is_some());
        assert!(!outside.path().join("new.adoc").exists());
    }
}
