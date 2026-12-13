//! Quick open shares one field for file names, :line[:column] and @headings.
use super::{App, Event, Workspace, project, tr};
use iced::{
    Element, Length, Subscription, Task, keyboard,
    widget::{button, column, container, operation, row, text, text_input},
};
use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

const FIELD: &str = "quick-open";
const LIMIT: usize = 20_000;

#[derive(Debug, Clone)]
pub enum Action {
    Query(String),
    Step(bool),
    Accept,
    Pick(Target),
    Loaded(Weak<()>, Arc<Scan>),
}

#[derive(Clone, Debug)]
pub enum Target {
    File(PathBuf),
    Tab(u64),
    Position(usize, usize),
}

#[derive(Default, Debug)]
pub struct Scan {
    paths: Vec<PathBuf>,
    incomplete: bool,
}

fn scan(root: PathBuf, owner: &Weak<()>) -> Scan {
    let mut result = Scan::default();
    let mut pending = VecDeque::from([root]);
    let mut visited = 0;
    while let Some(dir) = pending.pop_front() {
        if owner.strong_count() == 0 {
            break;
        }
        let Ok(entries) = project::read_except(&dir, None) else {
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

struct Candidate {
    label: String,
    key: String,
    target: Target,
}

impl Candidate {
    fn new(label: String, target: Target) -> Self {
        let key = label.to_lowercase().replace('\\', "/");
        Self { label, key, target }
    }
}

pub(super) struct Dialog {
    query: String,
    selected: usize,
    files: Vec<Candidate>,
    seen: HashSet<PathBuf>,
    matches: Vec<usize>,
    pending_root: Option<PathBuf>,
    loading: Option<Arc<()>>,
    incomplete: bool,
}

fn position(query: &str, lines: usize) -> Option<(usize, usize)> {
    let mut parts = query.split(':');
    let number = |s: &str| s.trim().parse::<usize>().ok()?.checked_sub(1);
    let line = number(parts.next()?)?;
    let col = number(parts.next().unwrap_or("1"))?;
    (line < lines && parts.next().is_none()).then_some((line, col))
}

fn line_count(app: &App) -> usize {
    app.document
        .as_ref()
        .map_or_else(|| app.text.split('\n').count(), |doc| doc.last_line() + 1)
}

impl Dialog {
    fn add(&mut self, path: &Path, root: Option<&Path>) {
        if self.seen.insert(path.to_owned()) {
            let name = root
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path);
            self.files.push(Candidate::new(
                name.to_string_lossy().into_owned(),
                Target::File(path.to_owned()),
            ));
        }
    }

    fn filter(&mut self) -> Task<Event> {
        self.selected = 0;
        self.matches.clear();
        if self.query.starts_with([':', '@']) {
            return Task::none();
        }
        let query = self.query.trim().to_lowercase().replace('\\', "/");
        let mut hits = Vec::new();
        for (i, item) in self.files.iter().enumerate() {
            if let Some(at) = item.key.find(&query) {
                let name = item.key.rsplit('/').next().unwrap();
                let rank = if query.is_empty() || name == query {
                    0
                } else if name.starts_with(&query) {
                    1
                } else if name.contains(&query) {
                    2
                } else {
                    3
                };
                hits.push((rank, if rank == 3 { at } else { 0 }, i));
            }
        }
        hits.sort_unstable();
        self.matches.extend(hits.into_iter().map(|(_, _, i)| i));
        if let Some(root) = self.pending_root.take() {
            let owner = Arc::new(());
            let token = Arc::downgrade(&owner);
            self.loading = Some(owner);
            return Task::perform(
                blocking::unblock(move || {
                    let result = scan(root, &token);
                    Action::Loaded(token, Arc::new(result))
                }),
                Event::Quick,
            );
        }
        Task::none()
    }

    fn results<'a>(
        &'a self,
        app: &'a App,
    ) -> Box<dyn ExactSizeIterator<Item = CandidateRef<'a>> + 'a> {
        if let Some(q) = self.query.strip_prefix(':') {
            return Box::new(
                position(q, line_count(app))
                    .map(|(line, col)| CandidateRef::Position(line, col, ""))
                    .into_iter(),
            );
        }
        if let Some(q) = self.query.strip_prefix('@') {
            if app.parsing {
                return Box::new(std::iter::empty());
            }
            let q = q.trim().to_lowercase();
            return Box::new(
                app.analysis
                    .outline
                    .iter()
                    .filter(|h| h.title.to_lowercase().contains(&q))
                    .map(|h| CandidateRef::Position(h.line, 0, &h.title))
                    .collect::<Vec<_>>()
                    .into_iter(),
            );
        }
        Box::new(
            self.matches
                .iter()
                .map(|&i| CandidateRef::File(&self.files[i])),
        )
    }

    pub(super) fn view<'a>(&'a self, app: &'a App, height: f32) -> Element<'a, Event> {
        let rows = self.results(app);
        let total = rows.len();
        let size = (((height - 180.) / 36.) as usize).clamp(1, 9);
        let start = self.selected / size * size;
        let hint = if self.query.starts_with(':') {
            ui_format!(
                "Строка от 1 до {}   ·   :строка:столбец",
                "Line from 1 to {}   ·   :line:column",
                line_count(app)
            )
        } else if self.query.starts_with('@') {
            if app.parsing {
                tr("Обновление структуры…", "Updating outline…")
            } else {
                tr("Заголовки документа", "Document headings")
            }
            .to_owned()
        } else if self.loading.is_some() {
            tr("Поиск файлов проекта…", "Scanning project…").to_owned()
        } else if self.incomplete {
            tr("Показана часть файлов проекта", "Partial project results").to_owned()
        } else {
            tr(
                "Файл   ·   :строка   ·   @заголовок",
                "File   ·   :line   ·   @heading",
            )
            .to_owned()
        };
        let field = text_input(tr("Быстрый переход", "Quick open"), &self.query)
            .id(FIELD)
            .padding(10)
            .on_input(|s| Event::Quick(Action::Query(s)))
            .on_submit(Event::Quick(Action::Accept));
        let mut body = column![
            row![
                text(hint).size(14).width(Length::Fill),
                text(format!("{} / {total}", (self.selected + 1).min(total))).size(14)
            ],
            field
        ]
        .spacing(6);
        for (i, entry) in rows.enumerate().skip(start).take(size) {
            let label = match &entry {
                CandidateRef::File(file) => file.label.clone(),
                CandidateRef::Position(l, c, "") => {
                    ui_format!("Строка {}, столбец {}", "Line {}, column {}", l + 1, c + 1)
                }
                CandidateRef::Position(l, _, title) => format!("{}    {title}", l + 1),
            };
            body = body.push(
                button(text(label).size(15).wrapping(text::Wrapping::None))
                    .clip(true)
                    .width(Length::Fill)
                    .padding([5, 10])
                    .style(if i == self.selected {
                        button::primary
                    } else {
                        button::text
                    })
                    .on_press(Event::Quick(Action::Pick(entry.target()))),
            );
        }
        if total == 0 && !self.query.starts_with(':') && self.loading.is_none() && !app.parsing {
            body = body.push(text(tr("Нет совпадений", "No matches")).size(15));
        }
        body = body.push(
            row![
                text(tr(
                    "↑ ↓  Выбор    Enter  Перейти",
                    "↑ ↓  Select    Enter  Open"
                ))
                .size(14)
                .width(Length::Fill),
                button(tr("Закрыть (Esc)", "Close (Esc)"))
                    .style(button::text)
                    .on_press(Event::DismissDialog)
            ]
            .align_y(iced::Alignment::Center),
        );
        container(
            container(body)
                .max_width(700)
                .padding(18)
                .style(container::rounded_box),
        )
        .center_x(Length::Fill)
        .padding(iced::Padding::default().top((height * 0.1).min(76.)))
        .into()
    }
}

enum CandidateRef<'a> {
    File(&'a Candidate),
    Position(usize, usize, &'a str),
}
impl CandidateRef<'_> {
    fn target(&self) -> Target {
        match self {
            Self::File(c) => c.target.clone(),
            Self::Position(line, col, _) => Target::Position(*line, *col),
        }
    }
}

impl Workspace {
    pub(super) fn show_quick(&mut self, prefix: &str) -> Task<Event> {
        let mut dialog = Dialog {
            query: prefix.into(),
            selected: 0,
            files: vec![],
            seen: HashSet::new(),
            matches: vec![],
            pending_root: self.project.root.clone(),
            loading: None,
            incomplete: false,
        };
        for t in self.tabs.iter().rev() {
            if let Some(path) = &t.file.path {
                dialog.add(path, self.project.root.as_deref())
            } else {
                dialog
                    .files
                    .push(Candidate::new(t.display_name(), Target::Tab(t.id)))
            }
        }
        if dialog.pending_root.is_none() {
            for path in self.history.documents() {
                dialog.add(path, self.project.root.as_deref())
            }
        }
        let scan = dialog.filter();
        self.quick = Some(dialog);
        Task::batch([
            scan,
            operation::focus(FIELD),
            operation::move_cursor_to_end(FIELD),
        ])
    }

    pub(super) fn quick_action(&mut self, action: Action) -> Task<Event> {
        let dialog = self.quick.as_mut().unwrap();
        let app = &self.tabs[self.active];
        let target = match action {
            Action::Query(q) => {
                dialog.query = q;
                return dialog.filter();
            }
            Action::Loaded(token, scan) => {
                if !dialog
                    .loading
                    .as_ref()
                    .is_some_and(|owner| Weak::ptr_eq(&token, &Arc::downgrade(owner)))
                {
                    return Task::none();
                }
                dialog.loading = None;
                dialog.incomplete = scan.incomplete;
                for path in &scan.paths {
                    dialog.add(path, self.project.root.as_deref())
                }
                // Keep a manually selected file when the scan adds better matches.
                let selected = (dialog.selected != 0)
                    .then(|| dialog.matches.get(dialog.selected).copied())
                    .flatten();
                if dialog.query.starts_with([':', '@']) {
                    return Task::none();
                }
                let task = dialog.filter();
                if let Some(selected) = selected {
                    dialog.selected = dialog
                        .matches
                        .iter()
                        .position(|&i| i == selected)
                        .unwrap_or(0);
                }
                return task;
            }
            Action::Step(back) => {
                let n = dialog.results(app).len();
                if n > 0 {
                    dialog.selected = (dialog.selected + if back { n - 1 } else { 1 }) % n
                }
                return Task::none();
            }
            Action::Accept => {
                let Some(t) = dialog
                    .results(app)
                    .nth(dialog.selected)
                    .map(|item| item.target())
                else {
                    return Task::none();
                };
                t
            }
            Action::Pick(t) => t,
        };
        self.quick = None;
        match target {
            Target::File(path) => self.open(path),
            Target::Tab(id) => {
                if let Some(i) = self.index(id) {
                    self.select(i)
                }
                Task::none()
            }
            Target::Position(line, col) => {
                let t = &mut self.tabs[self.active];
                super::route(t.id, t.go_to((line, col)))
            }
        }
    }
}

pub(super) fn keys() -> Subscription<Event> {
    iced::event::listen_with(|event, _, _| {
        use keyboard::{Key, key::Named};
        let iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(key),
            ..
        }) = event
        else {
            return None;
        };
        match key {
            Named::ArrowUp | Named::ArrowDown => {
                Some(Event::Quick(Action::Step(key == Named::ArrowUp)))
            }
            Named::Escape => Some(Event::DismissDialog),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, analysis, document::Input, files::File, menu};
    use std::fs;

    fn start(w: &mut Workspace, prefix: &'static str) {
        let _ = w.update(Event::Menu(menu::Action::Quick(prefix)));
    }
    fn send(w: &mut Workspace, a: Action) {
        let _ = w.update(Event::Quick(a));
    }

    #[test]
    fn line_and_column_are_one_based_and_check_bounds() {
        assert_eq!(position("3", 3), Some((2, 0)));
        assert_eq!(position(" 1:4", 3), Some((0, 3)));
        for input in [
            "",
            "0",
            "4",
            "1:0",
            "1:",
            "1:2:3",
            "-1",
            "18446744073709551616",
        ] {
            assert_eq!(position(input, 3), None);
        }
    }

    #[test]
    fn line_and_heading_navigation_preserve_text() {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let src = "= Книга\n\n== Глава 1\n\nПривет\n\n== Глава 2";
        let _ = w.update(Event::Tab(
            w.current().id,
            Message::Document(Input::Insert(src.into())),
        ));
        w.tabs[0].analysis = Arc::new(analysis::analyze(src));
        w.tabs[0].parsing = false;
        start(&mut w, ":");
        send(&mut w, Action::Query(":5:4".into()));
        send(&mut w, Action::Accept);
        assert_eq!(
            w.current().document.as_ref().unwrap().char_position(),
            (4, 3)
        );
        start(&mut w, "@");
        send(&mut w, Action::Query("@ГЛАВА".into()));
        send(&mut w, Action::Step(true));
        send(&mut w, Action::Accept);
        assert_eq!(
            w.current().document.as_ref().unwrap().char_position(),
            (6, 0)
        );
        assert_eq!(w.current().text, src);
        assert!(w.current().file.dirty);
    }

    #[test]
    fn nested_files_are_ranked_and_stale_results_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["Книга", ".git", "target"] {
            fs::create_dir(root.join(folder)).unwrap();
            fs::write(root.join(folder).join("глава.adoc"), "text").unwrap();
        }
        let book = root.join("Книга.adoc");
        fs::write(&book, "= T").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let _ = w.set_folder(Some(root.to_owned()));
        start(&mut w, "");
        let token =
            |w: &Workspace| Arc::downgrade(w.quick.as_ref().unwrap().loading.as_ref().unwrap());
        let old = token(&w);
        let data = Arc::new(scan(root.to_owned(), &old));
        assert_eq!(data.paths.len(), 2);
        let _ = w.update(Event::DismissDialog);
        start(&mut w, "");
        send(&mut w, Action::Loaded(old, data.clone()));
        assert_eq!(w.quick.as_ref().unwrap().files.len(), 1);
        let current = token(&w);
        send(&mut w, Action::Query("КНИГА".into()));
        send(&mut w, Action::Loaded(current, data));
        send(&mut w, Action::Accept);
        assert_eq!(w.current().file.path.as_ref(), Some(&book));
        let _ = w.update(Event::Tab(
            w.current().id,
            Message::Document(Input::Insert("edited".into())),
        ));
        let id = w.current().id;
        let _ = w.update(Event::Select(0));
        start(&mut w, "");
        send(&mut w, Action::Query("книга.adoc".into()));
        send(&mut w, Action::Accept);
        assert_eq!(w.current().id, id);
        assert!(w.current().file.dirty);
        assert_eq!(w.tabs.len(), 2);
    }
}
