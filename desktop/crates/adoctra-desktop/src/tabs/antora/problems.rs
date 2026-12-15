use super::{Catalog, Edit, Event, Section, Workspace, manage, route, tr};
use crate::tabs::diagnostics::index::antora::{Finding, Kind, Level, Report};
use iced::{
    Element, Length, Task,
    widget::{button, column, pick_list, row, text, text_input},
};
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Group {
    #[default]
    Module,
    Type,
}
impl std::fmt::Display for Group {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Module => tr("По модулям", "By module"),
            Self::Type => tr("По типам", "By type"),
        })
    }
}
#[derive(Debug, Clone, Copy)]
pub enum Command {
    Open,
    Create,
    Add,
    Edit,
    Apply,
}
#[derive(Debug, Clone)]
pub enum Action {
    Start(Weak<()>),
    Ready(Weak<()>, Option<Arc<Report>>),
    Level(Level),
    Group(Group),
    Run(u64, usize, Command),
    Input(String),
    Cancel,
}
fn event(a: Action) -> Event {
    Event::Antora(super::Action::Problems(a))
}
#[derive(Default)]
pub(super) struct State {
    report: Arc<Report>,
    ready: bool,
    owner: Option<Arc<()>>,
    revision: u64,
    drafts: Vec<(u64, u64)>,
    english: Option<bool>,
    level: Level,
    group: Group,
    edit: Option<(usize, String)>,
}
impl State {
    pub(super) fn invalidate(&mut self) {
        self.owner = None;
        self.english = None;
        self.edit = None;
        self.revision += 1;
    }
    fn current(&self, token: &Weak<()>) -> bool {
        self.owner
            .as_ref()
            .is_some_and(|o| Weak::ptr_eq(token, &Arc::downgrade(o)))
    }
    pub(super) fn count(&self, c: &Catalog) -> usize {
        if !self.ready {
            c.warnings.len()
        } else {
            self.report.findings.len()
        }
    }
    pub(super) fn controls(&self) -> Element<'static, Event> {
        row![
            pick_list(
                [Level::All, Level::Error, Level::Warning, Level::Info],
                Some(self.level),
                |v| event(Action::Level(v))
            )
            .width(Length::FillPortion(3))
            .text_size(13),
            pick_list([Group::Module, Group::Type], Some(self.group), |v| event(
                Action::Group(v)
            ))
            .width(Length::FillPortion(2))
            .text_size(13)
        ]
        .spacing(4)
        .into()
    }
}
fn address(raw: &str) -> Option<(&str, &str)> {
    let (kind, rest) = raw.split_once(':')?;
    if !matches!(kind, "include" | "image" | "xref") {
        return None;
    }
    let id = if kind == "xref" {
        rest
    } else {
        rest.strip_prefix(':').unwrap_or(rest)
    }
    .split_once('[')?
    .0;
    Some((kind, id))
}
fn create_path(c: &Catalog, issue: &Finding) -> Option<PathBuf> {
    let (kind, id) = address(issue.raw.as_ref()?)?;
    if kind == "image" || issue.kind == Kind::Anchor {
        return None;
    }
    c.missing_page(&issue.path, id)
}

fn replace_id(text: &str, issue: &Finding, value: &str) -> Option<String> {
    let raw = issue.raw.as_deref()?;
    let (_, old) = address(raw)?;
    if value.trim().is_empty() || value.contains(['[', ']', '\n', '\r']) {
        return None;
    }
    let (line, col) = issue.point;
    let offset = text
        .split_inclusive('\n')
        .take(line)
        .map(str::len)
        .sum::<usize>();
    let start = offset
        + text
            .get(offset..)?
            .lines()
            .next()?
            .char_indices()
            .nth(col)?
            .0;
    if !text.get(start..)?.starts_with(raw) {
        return None;
    }
    let at = start + raw.find('[')? - old.len();
    let mut next = text.to_owned();
    next.replace_range(at..at + old.len(), value);
    Some(next)
}

impl Workspace {
    pub(super) fn sync_antora_problems(&mut self) -> Task<Event> {
        let Some(cat) = &self.antora.catalog else {
            if self.antora.problems.english.is_some() {
                self.antora.problems = State::default();
            }
            return Task::none();
        };
        let state = &mut self.antora.problems;
        let drafts = || {
            self.tabs
                .iter()
                .filter(|t| {
                    t.file.dirty
                        && t.file
                            .path
                            .as_ref()
                            .is_some_and(|p| cat.items.contains_key(p))
                })
                .map(|t| (t.id, t.text_revision))
        };
        let english = crate::i18n::english();
        if state.english == Some(english) && drafts().eq(state.drafts.iter().copied()) {
            return Task::none();
        }
        state.english = Some(english);
        state.drafts = drafts().collect();
        state.edit = None;
        state.revision += 1;
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        state.owner = Some(owner);
        Task::perform(
            async move {
                async_io::Timer::after(Duration::from_millis(400)).await;
                Action::Start(token)
            },
            event,
        )
    }

    pub(super) fn antora_problem_action(&mut self, action: Action) -> Task<Event> {
        let Some(cat) = self.antora.catalog.clone() else {
            return Task::none();
        };
        let state = &mut self.antora.problems;
        match action {
            Action::Start(token) if state.current(&token) => {
                let Some(root) = self.project.root.clone() else {
                    return Task::none();
                };
                let buffers = self
                    .tabs
                    .iter()
                    .filter_map(|t| {
                        let p = t.file.path.as_ref()?;
                        (t.file.dirty && cat.items.contains_key(p))
                            .then(|| (p.clone(), ((t.id, t.text_revision), t.text.clone())))
                    })
                    .collect();
                let previous = state.report.clone();
                return Task::perform(
                    blocking::unblock(move || {
                        let result = previous.check(cat, &root, buffers, &token).map(Arc::new);
                        Action::Ready(token, result)
                    }),
                    event,
                );
            }
            Action::Ready(token, Some(report)) if state.current(&token) => {
                state.owner = None;
                if matches!(self.antora.section, Section::Issues(_)) {
                    self.antora.section = Section::Issues(report.findings.len());
                }
                state.ready = true;
                state.revision += 1;
                state.report = report;
            }
            Action::Level(l) => state.level = l,
            Action::Group(g) => state.group = g,
            Action::Input(s) => {
                if let Some((_, value)) = &mut state.edit {
                    *value = s
                }
            }
            Action::Cancel => state.edit = None,
            Action::Run(revision, i, command)
                if revision == state.revision
                    && (state.owner.is_none() || matches!(command, Command::Open)) =>
            {
                let Some(issue) = state.report.findings.get(i).cloned() else {
                    return Task::none();
                };
                let path = issue.path.clone();
                if !self
                    .project
                    .root
                    .as_ref()
                    .is_some_and(|root| manage::check_entry(root, &path, false).is_ok())
                {
                    return Task::none();
                }
                match command {
                    Command::Add => return self.antora_edit(Edit::Add(path)),
                    Command::Create => {
                        if let Some(dest) = create_path(&cat, &issue)
                            && let Some(parent) = dest.parent()
                            && let Some(name) = dest.file_name()
                        {
                            let task = if parent.ends_with("pages")
                                && let Some(module) = parent.parent()
                            {
                                self.start_creation(module.into(), "pages")
                            } else {
                                let _ =
                                    self.manage_action(manage::Action::Open(parent.into(), true));
                                self.manage_action(manage::Action::Choose(manage::Operation::File))
                            };
                            if cat
                                .items
                                .get(&path)
                                .is_some_and(|item| item.family == "nav")
                            {
                                let _ = self.manage_action(manage::Action::AddNav(false));
                            }
                            let _ = self.manage_action(manage::Action::Name(
                                name.to_string_lossy().into_owned(),
                            ));
                            return task;
                        }
                    }
                    Command::Edit => {
                        if let Some((_, id)) = issue.raw.as_deref().and_then(address) {
                            state.edit = Some((i, id.into()));
                        }
                    }
                    Command::Open | Command::Apply => {
                        if crate::files::is_image(&path) {
                            self.picture = Some(path);
                            return Task::none();
                        }
                        if cat
                            .items
                            .get(&path)
                            .is_some_and(|item| item.family == "attachment")
                        {
                            return self.suggest_references(&path, &path, false);
                        }
                        let value = if matches!(command, Command::Apply) {
                            state
                                .edit
                                .take()
                                .filter(|(index, _)| *index == i)
                                .map(|(_, s)| s)
                        } else {
                            None
                        };
                        let open = self.open(path.clone());
                        let tab = &mut self.tabs[self.active];
                        if tab.file.path.as_ref() != Some(&path) || tab.prompting() {
                            return open;
                        }
                        let mut tasks = vec![open];
                        if let Some(value) = value {
                            if tab.document.is_some()
                                && let Some(next) = replace_id(&tab.text, &issue, &value)
                            {
                                tasks.push(route(
                                    tab.id,
                                    tab.update(crate::Message::Document(
                                        crate::document::Input::ProjectReplace(next),
                                    )),
                                ));
                            } else {
                                tab.file.error = Some(
                                    tr(
                                        "Проверьте адрес и обновите результаты проверки.",
                                        "Check the address and refresh the results.",
                                    )
                                    .into(),
                                );
                            }
                        }
                        tasks.push(route(tab.id, tab.go_to(issue.point)));
                        return Task::batch(tasks);
                    }
                }
            }
            _ => {}
        }
        Task::none()
    }

    pub(super) fn antora_findings(&self, query: &str) -> Element<'_, Event> {
        let state = &self.antora.problems;
        let cat = self.antora.catalog.as_ref().unwrap();
        if !state.ready {
            return text(tr("Проверка Antora…", "Checking Antora…"))
                .size(14)
                .into();
        }
        let mut rows = column![].spacing(3);
        if state.report.partial {
            rows = rows.push(text(tr("Проверка неполная", "Partial check")).size(13));
        }
        let mut entries: Vec<_> = state
            .report
            .findings
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                self.antora.selected.as_ref().is_none_or(|root| {
                    cat.items
                        .get(&f.path)
                        .is_none_or(|item| &cat.components[item.component].root == root)
                }) && (state.level == Level::All || state.level == f.level)
                    && (query.is_empty()
                        || [
                            &f.module,
                            &f.message,
                            f.kind.label(),
                            &f.path.to_string_lossy(),
                        ]
                        .iter()
                        .any(|s| s.to_lowercase().contains(query)))
            })
            .collect();
        if state.group == Group::Type {
            entries.sort_by_key(|(_, f)| f.kind);
        }
        if entries.is_empty() {
            rows = rows.push(
                text(if state.report.findings.is_empty() {
                    tr("Проблем нет", "No issues")
                } else {
                    tr("Нет совпадений", "No matches")
                })
                .size(14),
            );
        }
        let mut last = None;
        for (i, f) in entries.iter().take(400).copied() {
            let heading = if state.group == Group::Module {
                format!("{} · {}", f.module, f.kind.label())
            } else {
                format!("{} · {}", f.kind.label(), f.module)
            };
            if last.as_ref() != Some(&heading) {
                rows = rows.push(text(heading.clone()).size(14));
                last = Some(heading);
            }
            let run = |cmd| event(Action::Run(state.revision, i, cmd));
            let (sign, color) = match f.level {
                Level::Error => ("!", crate::appearance::ERROR),
                Level::Warning => ("⚠", iced::color!(0xb87a10)),
                _ => ("i", iced::color!(0x5086c2)),
            };
            let name = cat
                .items
                .get(&f.path)
                .map(|item| item.file.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    f.path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                });
            rows = rows.push(
                button(
                    row![
                        text(sign).color(color).width(18),
                        column![
                            text(format!("{name} · {}", f.point.0 + 1)).size(13),
                            text(&f.message).size(13)
                        ]
                    ]
                    .spacing(3),
                )
                .style(button::text)
                .width(Length::Fill)
                .on_press(run(Command::Open)),
            );
            let small = |label: &'static str, cmd| {
                button(text(label).size(12))
                    .padding([3, 6])
                    .style(button::subtle)
                    .on_press_maybe(state.owner.is_none().then(|| run(cmd)))
            };
            if f.kind == Kind::Outside
                && cat
                    .items
                    .get(&f.path)
                    .is_some_and(|item| !cat.components[item.component].nav.is_empty())
            {
                rows = rows.push(small(tr("Добавить в меню", "Add to menu"), Command::Add));
            } else if f.raw.as_deref().and_then(address).is_some() {
                if let Some((id, value)) = &state.edit
                    && *id == i
                {
                    rows = rows.push(
                        row![
                            text_input("ID", value)
                                .size(13)
                                .on_input(|s| event(Action::Input(s)))
                                .on_submit(run(Command::Apply)),
                            small("✓", Command::Apply),
                            button("×").on_press(event(Action::Cancel))
                        ]
                        .spacing(3),
                    );
                } else {
                    let mut fixes =
                        row![small(tr("Заменить…", "Replace…"), Command::Edit)].spacing(4);
                    if create_path(cat, f).is_some() {
                        fixes = fixes.push(small(
                            tr("Создать страницу…", "Create page…"),
                            Command::Create,
                        ));
                    }
                    rows = rows.push(fixes);
                }
            }
        }
        if entries.len() > 400 {
            rows = rows.push(
                text(tr(
                    "Показано 400. Уточните поиск.",
                    "Showing 400. Refine the search.",
                ))
                .size(13),
            );
        }
        rows.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn antora_problem_navigation_keeps_results_scroll_and_filters() {
        use crate::{Message, document::Input, files::File, tabs::antora::Action as Panel};
        let tmp = tempfile::tempdir().unwrap();
        let root = adoctra_host::canonicalize(tmp.path()).unwrap();
        let pages = root.join("modules/ROOT/pages");
        std::fs::create_dir_all(&pages).unwrap();
        std::fs::write(root.join("antora.yml"), "name: demo\nversion: ~").unwrap();
        let a = pages.join("a.adoc");
        let b = pages.join("b.adoc");
        let src = "= Test\n\nimage::lost.svg[]";
        std::fs::write(&a, src).unwrap();
        std::fs::write(&b, src).unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::read(a.clone()).unwrap());
        let _ = w.set_folder(Some(root.clone()));
        let _ = w.sync_antora(false);
        let cat = Arc::new(Catalog::discover(&root).unwrap());
        let _ = w.update(Event::Antora(Panel::Loaded(
            w.antora.generation,
            Some(cat.clone()),
        )));
        let draft = format!("{src}\n\nDraft");
        let _ = w.update(Event::Tab(
            w.current().id,
            Message::Document(Input::ProjectReplace(draft.clone())),
        ));
        let token = Arc::downgrade(w.antora.problems.owner.as_ref().unwrap());
        let buffers = std::collections::BTreeMap::from([(
            a.clone(),
            ((w.current().id, w.current().text_revision), draft),
        )]);
        let report = Arc::new(
            Report::default()
                .check(cat.clone(), &root, buffers, &token)
                .unwrap(),
        );
        let _ = w.update(event(Action::Ready(token, Some(report.clone()))));
        let _ = w.update(Event::Antora(Panel::Select(Section::Issues(
            report.findings.len(),
        ))));
        let _ = w.update(Event::Antora(Panel::Search("lost".into())));
        let _ = w.update(event(Action::Level(Level::Error)));
        let _ = w.update(Event::Antora(Panel::Scrolled(224.)));
        let revision = w.antora.problems.revision;
        for path in [&b, &a, &b] {
            let i = report
                .findings
                .iter()
                .position(|f| f.path == *path && f.kind == Kind::Link)
                .unwrap();
            let _ = w.update(event(Action::Run(revision, i, Command::Open)));
            let _ = w.update(Event::Disk(Arc::new(cat.directories.clone())));
            assert_eq!(w.current().file.path.as_ref(), Some(path));
            assert_eq!(w.antora.problems.revision, revision);
            assert!(w.antora.problems.owner.is_none());
            assert_eq!(w.antora.problems.level, Level::Error);
            assert_eq!(w.antora.search, "lost");
            assert_eq!(w.antora.offset, 224.);
            assert!(Arc::ptr_eq(&w.antora.problems.report, &report));
        }
        let _ = w.update(Event::Tab(
            w.current().id,
            Message::Document(Input::ProjectReplace("= Fixed".into())),
        ));
        assert!(w.antora.problems.owner.is_some() && w.antora.problems.ready);
        assert_eq!(w.antora.problems.count(&cat), report.findings.len());
    }

    #[test]
    fn antora_fix_only_edits_the_selected_macro() {
        let issue = Finding {
            path: "index.adoc".into(),
            point: (1, 7),
            module: "ROOT".into(),
            kind: Kind::Link,
            level: Level::Error,
            message: String::new(),
            raw: Some("xref:oops.adoc#s[Тема]".into()),
        };
        let source = "= Тест\nНачало xref:oops.adoc#s[Тема] xref:oops.adoc#s[Тема]";
        assert_eq!(
            replace_id(source, &issue, "admin:page.adoc#s").unwrap(),
            "= Тест\nНачало xref:admin:page.adoc#s[Тема] xref:oops.adoc#s[Тема]"
        );
        assert!(replace_id("= Тест\nДругое", &issue, "other.adoc").is_none());
        assert!(replace_id(source, &issue, "file[]").is_none());
    }
    #[test]
    fn antora_creates_only_local_page_targets() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../examples/antora")
            .canonicalize()
            .unwrap();
        let cat = Catalog::discover(&root).unwrap();
        let page = root.join("modules/ROOT/pages/index.adoc");
        assert_eq!(
            cat.missing_page(&page, "admin:new.adoc#start"),
            Some(root.join("modules/admin/pages/new.adoc"))
        );
        for id in [
            "admin:settings.adoc",
            "../test.adoc",
            "partial$test.adoc",
            "remote:topic.adoc",
            "{file}.adoc",
        ] {
            assert!(cat.missing_page(&page, id).is_none());
        }
    }
}
