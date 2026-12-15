//! Portable project preferences. Only a local document name and the preview
//! default are shared. Tabs and resource permissions never come from TOML.
use super::{Event, Workspace, manage::check_entry, project_search::document, tr};
use crate::{files, project};
use iced::{
    Element, Length, Task,
    widget::{button, checkbox, column, container, row, text, text_input},
};
use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    path::{Component, Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table, value};

pub(super) const NAME: &str = ".adoctra.toml";
#[derive(serde::Serialize, serde::Deserialize, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Options {
    pub ignore_attributes: bool,
    pub skip_cross: bool,
}
#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct Preference {
    main: Option<String>,
    document_preview: bool,
    #[serde(default)]
    antora: Option<bool>,
    #[serde(default)]
    playbook: Option<String>,
    #[serde(default)]
    options: Options,
}
type Profiles = BTreeMap<PathBuf, Preference>;

#[derive(Default)]
pub(super) struct Config {
    profile: Option<PathBuf>,
    profiles: Profiles,
    raw: Option<String>,
    pub local: bool,
    pub antora: Option<bool>,
    pub playbook: Option<String>,
    pub options: Options,
    pub error: Option<String>,
}

fn read(root: &Path) -> io::Result<Option<String>> {
    let path = root.join(NAME);
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
        Ok(m) if !m.is_file() || m.len() > 1024 * 1024 => Err(io::Error::other(tr(
            "Ожидается обычный файл до 1 МиБ.",
            "Expected a regular file up to 1 MiB.",
        ))),
        Ok(_) => fs::read_to_string(path).map(Some),
    }
}
fn parse(raw: &str) -> io::Result<DocumentMut> {
    let doc = raw.parse::<DocumentMut>().map_err(io::Error::other)?;
    for (table, key) in [
        ("project", "main"),
        ("project", "playbook"),
        ("project", "playbook_attributes"),
        ("project", "cross_component_checks"),
        ("preview", "mode"),
    ] {
        if let Some(item) = doc.get(table) {
            let t = item.as_table_like().ok_or_else(|| {
                io::Error::other(ui_format!(
                    "Ожидается таблица [{table}]",
                    "Expected a [{table}] table"
                ))
            })?;
            if t.get(key).is_some_and(|v| !v.is_str()) {
                return Err(io::Error::other(ui_format!(
                    "{table}.{key} должен быть строкой",
                    "{table}.{key} must be a string"
                )));
            }
        }
    }
    Ok(doc)
}
fn relative(root: &Path, path: &Path) -> io::Result<String> {
    let name = path
        .strip_prefix(root)
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(invalid)?;
    Ok(name.replace(std::path::MAIN_SEPARATOR, "/"))
}
fn invalid() -> io::Error {
    io::Error::other(tr(
        "Выберите существующий документ AsciiDoc внутри папки проекта.",
        "Choose an existing AsciiDoc document inside the project folder.",
    ))
}
fn resolve(root: &Path, name: &str) -> io::Result<Option<PathBuf>> {
    if name.is_empty() {
        return Ok(None);
    }
    if name.contains([':', '\\'])
        || name.split('/').any(|p| matches!(p, "" | "." | ".."))
        || !Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(invalid());
    }
    let path = root.join(name);
    if !document(&path) || check_entry(root, &path, false).is_err() {
        return Err(invalid());
    }
    Ok(Some(path))
}
fn set(doc: &mut DocumentMut, section: &str, key: &str, v: Option<&str>) {
    if v.is_none() && !doc.contains_key(section) {
        return;
    }
    let table = doc
        .entry(section)
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .unwrap();
    if let Some(v) = v {
        let mut next = value(v);
        if let Some(old) = table.get(key).and_then(Item::as_value) {
            if old.as_str() == Some(v) {
                return;
            }
            *next.as_value_mut().unwrap().decor_mut() = old.decor().clone();
        }
        table.insert(key, next);
    } else {
        table.remove(key);
    }
}
impl Config {
    fn read_profiles(&mut self) -> io::Result<()> {
        if let Some(path) = &self.profile {
            self.profiles = match fs::read(path) {
                Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => Profiles::new(),
                Err(e) => return Err(e),
            };
        }
        Ok(())
    }

    fn store_local(&mut self, root: &Path, pref: Preference) -> io::Result<()> {
        self.read_profiles()?;
        let mut next = self.profiles.clone();
        next.insert(root.to_owned(), pref);
        if let Some(path) = &self.profile {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            files::write_atomic(path, &serde_json::to_vec_pretty(&next)?)?;
        }
        self.profiles = next;
        Ok(())
    }

    pub(super) fn configured(&self, root: &Path) -> bool {
        self.raw.is_some() || self.error.is_some() || self.profiles.contains_key(root)
    }
    pub(super) fn save(&mut self, root: &Path, main: Option<&Path>, local: bool) -> io::Result<()> {
        self.persist(root, main, local, false)
    }
    fn persist(
        &mut self,
        root: &Path,
        main: Option<&Path>,
        local: bool,
        create: bool,
    ) -> io::Result<()> {
        let name = main.map(|p| relative(root, p)).transpose()?;
        if let Some(name) = &name {
            resolve(root, name)?;
        }
        if read(root)? != self.raw || create && self.raw.is_some() {
            return Err(io::Error::other(tr(
                "Файл проекта изменился на диске. Откройте настройки заново.",
                "Project file changed on disk. Reopen project settings.",
            )));
        }
        if !create && self.raw.is_none() {
            self.store_local(
                root,
                Preference {
                    main: name,
                    document_preview: local,
                    antora: self.antora,
                    playbook: self.playbook.clone(),
                    options: self.options,
                },
            )?;
        } else {
            let mut doc = parse(self.raw.as_deref().unwrap_or_default())?;
            set(&mut doc, "project", "main", name.as_deref());
            set(
                &mut doc,
                "preview",
                "mode",
                Some(if local { "document" } else { "book" }),
            );
            set(
                &mut doc,
                "project",
                "antora",
                self.antora.map(|b| if b { "on" } else { "off" }),
            );
            set(&mut doc, "project", "playbook", self.playbook.as_deref());
            set(
                &mut doc,
                "project",
                "playbook_attributes",
                self.options.ignore_attributes.then_some("off"),
            );
            set(
                &mut doc,
                "project",
                "cross_component_checks",
                self.options.skip_cross.then_some("off"),
            );
            let next = doc.to_string();
            let path = root.join(NAME);
            if create {
                let mut temp = tempfile::NamedTempFile::new_in(root)?;
                temp.write_all(next.as_bytes())?;
                temp.as_file().sync_all()?;
                temp.persist_noclobber(path).map_err(|e| e.error)?;
            } else {
                files::write_atomic(&path, next.as_bytes())?;
            }
            self.raw = Some(next);
        }
        self.local = local;
        self.error = None;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    Path(String),
    Pick,
    Picked(PathBuf),
    Book(String),
    Attributes(bool),
    Cross(bool),
    BrowseBook,
    PickedBook(PathBuf),
    Local(bool),
    Antora(Option<bool>),
    Create,
    Apply,
}
pub(super) struct Dialog {
    shared: bool,
    creating: bool,
    antora: Option<bool>,
    playbook: String,
    options: Options,
    sources: Vec<String>,
    root: PathBuf,
    path: String,
    local: bool,
    error: Option<String>,
}
impl Dialog {
    pub(super) fn view(&self) -> Element<'_, Event> {
        if self.shared && self.creating {
            return container(
                container(
                    column![
                        text(tr(
                            "Файл проекта уже существует",
                            "The project file already exists"
                        ))
                        .size(21),
                        text(self.root.join(NAME).display().to_string()).size(14),
                        text(tr(
                            "Для изменения файла откройте настройки проекта.",
                            "Open project settings to edit this file."
                        )),
                        button(tr("Закрыть", "Close")).on_press(Event::DismissDialog)
                    ]
                    .spacing(12),
                )
                .max_width(560)
                .padding(22)
                .style(container::rounded_box),
            )
            .center(Length::Fill)
            .into();
        }
        let title = if self.creating {
            tr("Создать файл проекта", "Create project file")
        } else {
            tr("Настройки проекта", "Project settings")
        };
        let portable = self.shared || self.creating;
        let location = if portable {
            self.root.join(NAME)
        } else {
            self.root.clone()
        };
        let hint = if portable {
            tr(
                "В .adoctra.toml сохраняются главный документ и режим превью. Файл можно добавить в Git.",
                "The main document and preview mode are saved in .adoctra.toml. You can add this file to Git.",
            )
        } else {
            tr(
                "Настройки сохраняются в вашем профиле. Файлы в папке проекта не создаются.",
                "Settings are saved in your profile. No files are created in the project folder.",
            )
        };
        let mut form = column![
            text(title).size(22),
            text(location.display().to_string()).size(14),
            text(tr("Главный документ", "Main document")),
            row![
                text_input("book.adoc", &self.path)
                    .on_input(|s| Event::Config(Action::Path(s)))
                    .on_submit(Event::Config(Action::Apply))
                    .padding(8),
                button(tr("Обзор…", "Browse…")).on_press(Event::Config(Action::Pick))
            ]
            .spacing(8),
            text(tr(
                "Путь от папки проекта. Оставьте поле пустым, чтобы снять назначение.",
                "Relative to the project folder. Leave empty to unset the main document."
            ))
            .size(13),
            checkbox(!self.local)
                .label(tr(
                    "Показывать всю книгу при открытии главы",
                    "Preview the whole book when opening a chapter"
                ))
                .on_toggle(|v| Event::Config(Action::Local(!v))),
            row![
                text("Antora"),
                iced::widget::pick_list(
                    [
                        tr("Авто", "Auto"),
                        tr("Включено", "On"),
                        tr("Выключено", "Off")
                    ],
                    Some(match self.antora {
                        None => tr("Авто", "Auto"),
                        Some(true) => tr("Включено", "On"),
                        Some(false) => tr("Выключено", "Off"),
                    }),
                    |v| Event::Config(Action::Antora(
                        (v != tr("Авто", "Auto")).then_some(v == tr("Включено", "On"))
                    ))
                )
            ]
            .spacing(10),
            text("Antora playbook").size(14),
            row![
                text_input(
                    tr(
                        "Авто · antora-playbook.yml / .yaml",
                        "Auto · antora-playbook.yml / .yaml"
                    ),
                    &self.playbook
                )
                .on_input(|s| Event::Config(Action::Book(s)))
                .padding(7),
                button(tr("Обзор…", "Browse…")).on_press(Event::Config(Action::BrowseBook))
            ]
            .spacing(8),
            checkbox(!self.options.ignore_attributes)
                .label(tr("Учитывать атрибуты playbook", "Use playbook attributes"))
                .on_toggle(|v| Event::Config(Action::Attributes(v))),
            checkbox(!self.options.skip_cross)
                .label(tr(
                    "Проверять межкомпонентные ссылки",
                    "Check cross-component links"
                ))
                .on_toggle(|v| Event::Config(Action::Cross(v))),
            text(hint).size(14)
        ]
        .spacing(12);
        if !self.sources.is_empty() {
            form =
                form.push(text(tr("Текущие источники Antora", "Current Antora sources")).size(14));
            form = form.push(
                iced::widget::column(self.sources.iter().map(|s| text(s).size(13).into()))
                    .spacing(4),
            );
        }
        if let Some(error) = &self.error {
            form = form.push(text(error).size(14).color(crate::appearance::ERROR));
        }
        let mut actions = row![
            button(tr("Отмена", "Cancel"))
                .style(button::secondary)
                .on_press(Event::DismissDialog)
        ]
        .spacing(12);
        if !portable {
            actions = actions.push(
                button(tr("Создать файл проекта…", "Create project file…"))
                    .style(button::secondary)
                    .on_press(Event::Config(Action::Create)),
            );
        }
        let save = if self.creating {
            tr("Создать", "Create")
        } else if self.shared {
            tr("Сохранить", "Save")
        } else {
            tr("Сохранить локально", "Save locally")
        };
        form = form.push(actions.push(button(save).on_press(Event::Config(Action::Apply))));
        container(
            container(iced::widget::scrollable(form).height(Length::Shrink))
                .max_width(620)
                .padding(22)
                .style(container::rounded_box),
        )
        .center(Length::Fill)
        .into()
    }
}
impl Workspace {
    pub(super) fn read_config(&mut self) {
        self.config = Config {
            profile: self
                .state_path
                .as_ref()
                .map(|p| p.with_file_name("projects.json")),
            profiles: std::mem::take(&mut self.config.profiles),
            ..Default::default()
        };
        let Some(root) = self.project.root.as_deref() else {
            return;
        };
        let mut load = || -> io::Result<_> {
            self.config.raw = read(root)?;
            let Some(raw) = &self.config.raw else {
                self.config.read_profiles()?;
                if let Some(pref) = self.config.profiles.get(root) {
                    self.config.local = pref.document_preview;
                    self.config.antora = pref.antora;
                    self.config.playbook = pref.playbook.clone();
                    self.config.options = pref.options;
                    return resolve(root, pref.main.as_deref().unwrap_or(""));
                }
                return Ok(None);
            };
            let doc = parse(raw)?;
            let field = |section: &str, key: &str| doc.get(section)?.get(key)?.as_str();
            self.config.playbook = field("project", "playbook").map(String::from);
            self.config.options.ignore_attributes =
                field("project", "playbook_attributes") == Some("off");
            self.config.options.skip_cross =
                field("project", "cross_component_checks") == Some("off");
            self.config.antora = match field("project", "antora") {
                Some("on") => Some(true),
                Some("off") => Some(false),
                _ => None,
            };
            self.config.local = match field("preview", "mode") {
                None | Some("book") => false,
                Some("document") => true,
                _ => {
                    return Err(io::Error::other(tr(
                        "Для preview.mode укажите book или document.",
                        "Use book or document for preview.mode.",
                    )));
                }
            };
            resolve(root, field("project", "main").unwrap_or(""))
        };
        match load() {
            Ok(main) => self.project.main = main,
            Err(e) => {
                self.project.main = None;
                self.config.error = Some(e.to_string());
            }
        }
    }
    pub(super) fn reload_config(&mut self) {
        if let Some(root) = &self.project.root
            && (read(root).ok().as_ref() != Some(&self.config.raw) || self.config.error.is_some())
        {
            self.read_config();
        }
    }
    pub(super) fn show_config(&mut self) -> Task<Event> {
        let Some(root) = self.project.root.clone() else {
            return Task::none();
        };
        self.manage = None;
        self.reload_config();
        self.config_dialog = Some(Dialog {
            antora: self.config.antora,
            playbook: self.config.playbook.clone().unwrap_or_default(),
            options: self.config.options,
            sources: self
                .antora
                .catalog
                .iter()
                .flat_map(|cat| cat.sources.iter())
                .map(|src| {
                    let mut label = format!(
                        "{} · {}",
                        src.location,
                        if src.remote {
                            tr("удалённый, не загружен", "remote, offline").into()
                        } else {
                            format!(
                                "{} {}",
                                tr("локальных каталогов", "local directories"),
                                src.roots.len()
                            )
                        }
                    );
                    if !src.branches.is_empty() {
                        label.push_str(&format!(" · branches {}", src.branches.join(", ")))
                    }
                    if !src.tags.is_empty() {
                        label.push_str(&format!(" · tags {}", src.tags.join(", ")))
                    }
                    label
                })
                .collect(),
            path: self
                .project
                .main
                .as_deref()
                .and_then(|p| relative(&root, p).ok())
                .unwrap_or_default(),
            shared: self.config.raw.is_some(),
            creating: false,
            root,
            local: self.config.local,
            error: self.config.error.clone(),
        });
        Task::none()
    }
    pub(super) fn configure(&mut self, action: Action) -> Task<Event> {
        let Some(d) = self.config_dialog.as_mut() else {
            return Task::none();
        };
        d.error = None;
        match action {
            Action::Create => d.creating = true,
            Action::Path(name) => d.path = name,
            Action::Local(local) => d.local = local,
            Action::Antora(mode) => d.antora = mode,
            Action::Cross(v) => d.options.skip_cross = !v,
            Action::Attributes(v) => d.options.ignore_attributes = !v,
            Action::Book(name) => d.playbook = name,
            Action::BrowseBook => {
                let picker = rfd::AsyncFileDialog::new()
                    .set_directory(&d.root)
                    .add_filter("YAML", &["yml", "yaml"]);
                return self.pick(picker, |p| Event::Config(Action::PickedBook(p)));
            }
            Action::PickedBook(path) => match relative(&d.root, &path) {
                Ok(name) => d.playbook = name,
                Err(_) => {
                    d.error = Some(
                        tr(
                            "Выберите playbook внутри проекта.",
                            "Choose a playbook inside the project.",
                        )
                        .into(),
                    )
                }
            },
            Action::Pick => {
                let picker = rfd::AsyncFileDialog::new()
                    .set_directory(&d.root)
                    .add_filter("AsciiDoc", &["adoc", "asciidoc", "asc"]);
                return self.pick(picker, |path| Event::Config(Action::Picked(path)));
            }
            Action::Picked(path) => match relative(&d.root, &path) {
                Ok(name) => d.path = name,
                Err(e) => d.error = Some(e.to_string()),
            },
            Action::Apply => {
                let main = match resolve(&d.root, &d.path) {
                    Ok(path) => path,
                    Err(e) => {
                        d.error = Some(e.to_string());
                        return Task::none();
                    }
                };
                let book = d.playbook.trim();
                if !book.is_empty()
                    && (!book.ends_with(".yml") && !book.ends_with(".yaml")
                        || book.contains([':', '\\'])
                        || book.split('/').any(|p| matches!(p, "" | "." | ".."))
                        || check_entry(&d.root, &d.root.join(book), false).is_err())
                {
                    d.error = Some(
                        tr(
                            "Выберите файл .yml или .yaml внутри проекта.",
                            "Choose a .yml or .yaml file inside the project.",
                        )
                        .into(),
                    );
                    return Task::none();
                }
                let previous_options = std::mem::replace(&mut self.config.options, d.options);
                let previous_book = std::mem::replace(
                    &mut self.config.playbook,
                    (!book.is_empty()).then(|| book.to_owned()),
                );
                let previous = self.config.antora;
                self.config.antora = d.antora;
                if let Err(e) = self
                    .config
                    .persist(&d.root, main.as_deref(), d.local, d.creating)
                {
                    self.config.antora = previous;
                    self.config.playbook = previous_book;
                    self.config.options = previous_options;
                    d.error = Some(e.to_string());
                    return Task::none();
                }
                self.project.main = main;
                self.config_dialog = None;
                return self.project.update(project::Command::Refresh);
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{files::File, menu};
    fn open(root: &Path) -> Workspace {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let _ = w.set_folder(Some(root.into()));
        w
    }
    #[test]
    fn antora_playbook_selection_survives_local_and_shared_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("site");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("legacy.yaml"), "content: {}").unwrap();
        let launch = || {
            let mut w = Workspace::empty(true, false);
            w.state_path = Some(tmp.path().join("profile/session.json"));
            let _ = w.add(File::default());
            let _ = w.set_folder(Some(root.clone()));
            w
        };
        let mut w = launch();
        let _ = w.show_config();
        let _ = w.configure(Action::Book("../other.yml".into()));
        let _ = w.configure(Action::Apply);
        assert!(w.config_dialog.as_ref().unwrap().error.is_some());
        let _ = w.configure(Action::Cross(false));
        let _ = w.configure(Action::Attributes(false));
        let _ = w.configure(Action::PickedBook(root.join("legacy.yaml")));
        let _ = w.configure(Action::Apply);
        let mut w = launch();
        assert_eq!(w.config.playbook.as_deref(), Some("legacy.yaml"));
        let _ = w.show_config();
        let _ = w.configure(Action::Create);
        let _ = w.configure(Action::Apply);
        assert!(
            fs::read_to_string(root.join(NAME))
                .unwrap()
                .contains("legacy.yaml")
        );
        assert!(launch().config.options.skip_cross && launch().config.options.ignore_attributes);
        assert_eq!(launch().config.playbook.as_deref(), Some("legacy.yaml"));
    }

    #[test]
    fn project_config_local_save_survives_restart_without_session_and_creation_is_explicit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let file = root.join(NAME);
        let main = root.join("book.adoc");
        fs::write(&main, "Book").unwrap();
        let launch = || {
            let mut w = Workspace::empty(true, false);
            w.state_path = Some(dir.path().join("profile/session.json"));
            w.settings.restore = false;
            let _ = w.add(File::default());
            let _ = w.set_folder(Some(root.clone()));
            w
        };
        let mut w = launch();
        let _ = w.update(Event::Menu(menu::Action::ProjectSettings));
        let _ = w.update(Event::Config(Action::Path("book.adoc".into())));
        let _ = w.update(Event::Config(Action::Local(true)));
        let _ = w.update(Event::Config(Action::Apply));
        assert!(w.config_dialog.is_none());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert!(dir.path().join("profile/projects.json").is_file());
        let mut w = launch();
        assert_eq!(w.project.main.as_ref(), Some(&main));
        assert!(w.config.local);
        let _ = w.update(Event::Menu(menu::Action::CreateProjectFile));
        assert!(w.config_dialog.as_ref().unwrap().creating);
        let _ = w.update(Event::DismissDialog);
        assert!(!file.exists());
        let _ = w.update(Event::Menu(menu::Action::ProjectSettings));
        let _ = w.update(Event::Config(Action::Create));
        assert!(!file.exists());
        let _ = w.update(Event::Config(Action::Apply));
        let raw = fs::read_to_string(&file).unwrap();
        assert!(
            raw.contains("book.adoc")
                && raw.contains("document")
                && !raw.contains(root.to_str().unwrap())
        );
        fs::write(&file, "[preview]\nmode = 'book'").unwrap();
        let mut w = launch();
        assert!(w.project.main.is_none() && !w.config.local);
        let _ = w.update(Event::Menu(menu::Action::CreateProjectFile));
        let _ = w.update(Event::Config(Action::Apply));
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "[preview]\nmode = 'book'"
        );
    }

    #[test]
    fn project_config_creation_never_replaces_an_external_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = open(dir.path());
        let _ = w.update(Event::Menu(menu::Action::CreateProjectFile));
        let path = dir.path().join(NAME);
        fs::write(&path, "# external").unwrap();
        let _ = w.update(Event::Config(Action::Apply));
        assert!(w.config_dialog.as_ref().unwrap().error.is_some());
        assert_eq!(fs::read_to_string(path).unwrap(), "# external");
    }
    #[test]
    fn project_config_relative_paths_preview_and_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let main = root.join("книга/book.adoc");
        fs::create_dir(root.join("книга")).unwrap();
        fs::write(&main, "Book").unwrap();
        let path = root.join(NAME);
        let mut w = open(root);
        assert!(!path.exists());
        fs::write(
            &path,
            "# shared\n[project]\ntitle = 'Keep'\n[preview]\nmode = 'book' # default\n",
        )
        .unwrap();
        let _ = w.update(Event::Menu(menu::Action::ProjectSettings));
        let _ = w.update(Event::Config(Action::Path("книга/book.adoc".into())));
        let _ = w.update(Event::Config(Action::Local(true)));
        let _ = w.update(Event::Config(Action::Apply));
        assert!(w.config_dialog.is_none());
        assert_eq!(w.project.main.as_ref(), Some(&main));
        let toml = fs::read_to_string(&path).unwrap();
        assert!(
            toml.contains("# shared")
                && toml.contains("title = 'Keep'")
                && toml.contains("# default"),
            "{toml}"
        );
        assert!(toml.contains("книга/book.adoc") && !toml.contains(root.to_str().unwrap()));
        let mut next = open(root);
        assert_eq!(next.project.main.as_ref(), Some(&main));
        assert!(next.config.local);
        let chapter = root.join("книга/part.adoc");
        fs::write(&chapter, "Chapter").unwrap();
        let _ = next.update(Event::DropPath(chapter));
        assert!(next.current().local_preview);
        fs::write(&path, "[preview]\nmode = 'book'").unwrap();
        let _ = next.update(Event::Project(project::Command::Refresh));
        assert!(next.project.main.is_none() && !next.current().local_preview);
    }
    #[test]
    fn project_config_invalid_and_concurrent_changes_are_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join(NAME);
        for name in [
            "../book.adoc",
            "/book.adoc",
            "C:/book.adoc",
            "sub/../book.adoc",
            "missing.adoc",
        ] {
            assert!(resolve(root, name).is_err());
        }
        fs::write(&path, "[invalid").unwrap();
        let mut w = open(root);
        assert!(w.config.error.is_some());
        let _ = w.update(Event::Menu(menu::Action::ProjectSettings));
        let _ = w.update(Event::Config(Action::Apply));
        assert!(w.config_dialog.as_ref().unwrap().error.is_some());
        assert_eq!(fs::read_to_string(&path).unwrap(), "[invalid");
        let _ = w.update(Event::DismissDialog);
        fs::write(&path, "# old").unwrap();
        let _ = w.update(Event::Menu(menu::Action::ProjectSettings));
        fs::write(&path, "# external").unwrap();
        let _ = w.update(Event::Config(Action::Apply));
        assert!(w.config_dialog.as_ref().unwrap().error.is_some());
        assert_eq!(fs::read_to_string(path).unwrap(), "# external");
    }
    #[cfg(unix)]
    #[test]
    fn project_config_does_not_follow_links() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let file = dir.path().join("outside.adoc");
        fs::write(&file, "outside").unwrap();
        symlink(&file, root.join("link.adoc")).unwrap();
        assert!(resolve(&root, "link.adoc").is_err());
        symlink(&file, root.join(NAME)).unwrap();
        assert!(read(&root).is_err());
        assert!(Config::default().save(&root, None, false).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "outside");
    }
}
