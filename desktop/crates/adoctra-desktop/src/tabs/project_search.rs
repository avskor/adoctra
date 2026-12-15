//! Search a snapshot of open tabs and the remaining project files off the UI thread.
mod anchors;
mod filters;
mod rename;
pub(super) use rename::{document, image_base};
mod replace;
use super::{Event, File, Workspace, project, route, tr};
use crate::{
    Message,
    document::{Input, search::compile_pattern},
};
use filters::Filters;
use iced::{
    Element, Length, Task,
    widget::{
        button, checkbox, column, container, operation, rich_text, row, span, text, text_input,
        tooltip,
    },
};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};

const REPLACEMENT: &str = "project-replacement";
const FIELD: &str = "project-search";
const MAX_HITS: usize = 1000;
pub(super) const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub enum Action {
    Query(String),
    AnchorName(String),
    AnchorPreview,
    ReferenceEnter,
    Replacement(String),
    Tab(bool),
    Include(String),
    Exclude(String),
    ClearFolder,
    Mode(bool),
    Toggle(usize),
    All(bool),
    Review,
    Cancel,
    Apply,
    Applied(Arc<replace::Report>),
    Case,
    Whole,
    Regex,
    Start(Weak<()>),
    Finished(Weak<()>, Arc<Results>),
    Step(bool),
    Pick(usize),
    Accept,
    Refresh,
}

#[derive(Debug)]
struct Hit {
    path: PathBuf,
    label: String,
    excerpt: String,
    highlight: Range<usize>,
    range: Range<usize>,
    fingerprint: u64,
    groups: Option<replace::Groups>,
    new_name: Option<String>,
    open: bool,
}

#[derive(Default, Debug)]
pub struct Results {
    hits: Vec<Hit>,
    root: PathBuf,
    canonical_root: Option<PathBuf>,
    files: usize,
    skipped: usize,
    limited: bool,
    incomplete: bool,
    failure: Option<String>,
    anchor_rename: bool,
}

fn fingerprint(source: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    hash.finish()
}

fn run(
    root: PathBuf,
    buffers: HashMap<PathBuf, String>,
    pattern: Regex,
    capture: bool,
    filters: Filters,
    token: &Weak<()>,
) -> Results {
    scan(root, buffers, Query::Text(pattern, capture), filters, token)
}

enum Query {
    Text(Regex, bool),
    Rename(rename::Rename),
    Anchor(anchors::Anchor),
}

fn scan(
    root: PathBuf,
    mut buffers: HashMap<PathBuf, String>,
    query: Query,
    filters: Filters,
    token: &Weak<()>,
) -> Results {
    let captures = match &query {
        Query::Text(pattern, true) => Some((
            pattern,
            Arc::new(
                pattern
                    .capture_names()
                    .enumerate()
                    .filter_map(|(i, name)| Some((name?.to_owned(), i)))
                    .collect::<HashMap<_, _>>(),
            ),
        )),
        _ => None,
    };
    let mut captured = 0;
    let canonical_root = root.canonicalize().ok();
    let mut scan = match &query {
        Query::Anchor(a) if !a.project => {
            let mut paths = buffers.keys().cloned().collect::<Vec<_>>();
            paths.sort();
            project::Scan {
                paths,
                incomplete: false,
            }
        }
        _ => project::scan_filtered(root.clone(), token, |path, dir| filters.accepts(path, dir)),
    };
    if let Query::Anchor(a) = &query {
        scan.paths.retain(|p| p != &a.file && rename::document(p));
        scan.paths.insert(0, a.file.clone());
    }
    let mut results = Results {
        root: root.clone(),
        canonical_root,
        incomplete: scan.incomplete,
        anchor_rename: matches!(&query, Query::Anchor(a) if a.new.is_some()),
        ..Default::default()
    };
    'files: for path in scan.paths {
        if token.strong_count() == 0 {
            break;
        }
        if matches!(&query, Query::Rename(_)) && !rename::document(&path) {
            continue;
        }
        let buffer = buffers.remove(&path);
        let open = buffer.is_some();
        let source = if let Some(source) = buffer {
            source
        } else {
            if !path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES)
            {
                results.skipped += 1;
                continue;
            }
            let Ok(file) = File::read(path.clone()) else {
                results.skipped += 1;
                continue;
            };
            file.saved
        };
        let mut line = 1;
        let mut column = 1;
        let mut offset = 0;
        let mut stamp = None;
        let matches: Box<dyn Iterator<Item = (Range<usize>, Option<String>)> + '_> = match &query {
            Query::Text(pattern, _) => {
                Box::new(pattern.find_iter(&source).map(|m| (m.range(), None)))
            }
            Query::Anchor(a) => match a.matches(&path, &source) {
                Ok(found) => Box::new(found.into_iter()),
                Err(error) => {
                    results.failure = Some(error);
                    return results;
                }
            },
            Query::Rename(rename) => Box::new(
                rename
                    .edits(&path, &source)
                    .into_iter()
                    .map(|(range, name)| (range, Some(name))),
            ),
        };
        for (range, new_name) in matches {
            if results.hits.len() == MAX_HITS {
                results.limited = true;
                break 'files;
            }
            if token.strong_count() == 0 {
                return results;
            }
            let fingerprint = *stamp.get_or_insert_with(|| {
                results.files += 1;
                fingerprint(&source)
            });
            for c in source[offset..range.start].chars() {
                if c == '\n' {
                    line += 1;
                    column = 1
                } else {
                    column += 1
                }
            }
            offset = range.start;
            let start = source[..offset]
                .char_indices()
                .rev()
                .take(32)
                .take_while(|(_, c)| *c != '\n')
                .last()
                .map_or(offset, |(i, _)| i);
            let excerpt = source[start..]
                .chars()
                .take_while(|&c| c != '\n')
                .take(135)
                .collect::<String>()
                .replace('\t', " ");
            let relative = path.strip_prefix(&root).unwrap_or(&path);
            let groups = if let Some((pattern, names)) = &captures {
                captured += range.len()
                    + pattern.captures_len() * std::mem::size_of::<Option<Range<usize>>>();
                if captured > 32 * 1024 * 1024 {
                    results.limited = true;
                    return results;
                }
                let caps = pattern
                    .captures_at(&source, range.start)
                    .expect("same match in the same source");
                Some(replace::Groups {
                    text: source[range.clone()].to_owned(),
                    ranges: caps
                        .iter()
                        .map(|g| g.map(|g| g.start() - offset..g.end() - offset))
                        .collect(),
                    names: names.clone(),
                })
            } else {
                None
            };
            results.hits.push(Hit {
                groups,
                open,
                path: path.clone(),
                label: if path.as_os_str().is_empty() {
                    format!("{}  ·  {line}:{column}", tr("Без имени", "Untitled"))
                } else {
                    format!("{}  ·  {line}:{column}", relative.display())
                },
                highlight: offset - start..(range.end - start).min(excerpt.len()),
                excerpt,
                range,
                new_name,
                fingerprint,
            });
        }
    }
    if results.anchor_rename && (results.skipped != 0 || results.incomplete || results.limited) {
        results.failure=Some(tr("Поиск неполный. Проверьте доступность и размер файлов проекта перед переименованием.","Search incomplete. Check project file access and sizes before renaming.").into());
    }
    results
}

#[derive(Default)]
pub(super) struct Dialog {
    pub open: bool,
    pub(super) busy: bool,
    replacing: bool,
    renamed: Option<String>,
    anchor: Option<anchors::Anchor>,
    replacement: String,
    excluded: HashSet<usize>,
    confirming: bool,
    report: Option<String>,
    query: String,
    folder: Option<PathBuf>,
    include: String,
    exclude: String,
    ignore_case: bool,
    whole: bool,
    regex: bool,
    selected: usize,
    pending: Option<Arc<()>>,
    results: Option<Arc<Results>>,
    error: Option<String>,
}

fn event(action: Action) -> Event {
    Event::SearchProject(action)
}

impl Dialog {
    fn reset(&mut self) {
        self.confirming = false;
        self.report = None;
        self.pending = None;
        self.results = None;
        self.error = None;
        self.selected = 0;
    }
    pub(super) fn close(&mut self) {
        self.reset();
        self.open = false;
        self.renamed = None;
        self.anchor = None;
        self.folder = None;
        self.excluded.clear();
    }
    fn schedule(&mut self, delay: bool) -> Task<Event> {
        self.reset();
        if self.query.is_empty() {
            return Task::none();
        }
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        self.pending = Some(owner);
        Task::perform(
            async move {
                if delay {
                    async_io::Timer::after(Duration::from_millis(250)).await;
                }
                Action::Start(token)
            },
            event,
        )
    }
    fn current(&self, token: &Weak<()>) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| Weak::ptr_eq(&Arc::downgrade(p), token))
    }

    fn controls(&self, height: f32) -> (iced::widget::Column<'_, Event>, f32) {
        if let Some(anchor) = &self.anchor {
            return (anchor.controls(self.report.is_some()), height);
        }
        if let Some(title) = &self.renamed {
            let close = if !self.replacing || self.report.is_some() {
                tr("Закрыть", "Close")
            } else {
                tr("Оставить ссылки как есть", "Keep links unchanged")
            };
            return (
                column![
                    row![
                        text(if self.replacing {
                            tr("Обновление ссылок", "Update references")
                        } else {
                            tr("Использования ресурса", "Resource usages")
                        })
                        .size(20)
                        .width(Length::Fill),
                        button(close)
                            .style(button::text)
                            .on_press(Event::DismissDialog)
                    ]
                    .align_y(iced::Alignment::Center),
                    text(title).size(15),
                ]
                .spacing(8),
                height + 52.,
            );
        }
        let toggle = |label: &'static str, hint: &'static str, active: bool, action| {
            tooltip(
                button(text(label).size(14))
                    .style(if active {
                        button::primary
                    } else {
                        button::subtle
                    })
                    .on_press(event(action)),
                text(hint).size(13),
                tooltip::Position::Bottom,
            )
            .style(container::rounded_box)
        };
        let mut body = column![
            row![
                text(if self.replacing {
                    tr("Замена по проекту", "Replace in project")
                } else {
                    tr("Поиск по проекту", "Find in project")
                })
                .size(20)
                .width(Length::Fill),
                button(if self.replacing {
                    tr("Только поиск", "Find only")
                } else {
                    tr("Заменить…", "Replace…")
                })
                .style(button::text)
                .on_press(event(Action::Mode(!self.replacing))),
                button(tr("Закрыть (Esc)", "Close (Esc)"))
                    .style(button::text)
                    .on_press(Event::DismissDialog)
            ]
            .align_y(iced::Alignment::Center),
            row![
                text_input(tr("Найти", "Find"), &self.query)
                    .id(FIELD)
                    .on_input(|s| event(Action::Query(s)))
                    .on_submit(event(Action::Accept))
                    .padding(8),
                toggle(
                    "Aa",
                    tr("Учитывать регистр", "Match case"),
                    !self.ignore_case,
                    Action::Case
                ),
                toggle(
                    tr("Слово", "Word"),
                    tr("Только целые слова", "Match whole words"),
                    self.whole,
                    Action::Whole
                ),
                toggle(
                    ".*",
                    tr("Регулярное выражение", "Regular expression"),
                    self.regex,
                    Action::Regex
                ),
                button(tr("Обновить", "Refresh"))
                    .on_press_maybe((!self.query.is_empty()).then(|| event(Action::Refresh)))
            ]
            .spacing(5)
            .align_y(iced::Alignment::Center),
        ]
        .spacing(6);
        if self.replacing {
            body = body.push(
                text_input(
                    if self.regex {
                        tr("Заменить на ($1, $2)", "Replace with ($1, $2)")
                    } else {
                        tr("Заменить на", "Replace with")
                    },
                    &self.replacement,
                )
                .id(REPLACEMENT)
                .on_input(|s| event(Action::Replacement(s)))
                .padding(8),
            );
        }
        body = body.push(
            row![
                text(tr("Включить", "Include")).size(14),
                text_input("*.adoc, *.asciidoc", &self.include)
                    .on_input(|s| event(Action::Include(s)))
                    .on_submit(event(Action::Refresh))
                    .padding(6)
                    .size(14),
                text(tr("Исключить", "Exclude")).size(14),
                text_input("build/**, generated/**", &self.exclude)
                    .on_input(|s| event(Action::Exclude(s)))
                    .on_submit(event(Action::Refresh))
                    .padding(6)
                    .size(14)
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
        );
        let height = height - 42. - if self.folder.is_some() { 40. } else { 0. };
        if let Some(folder) = &self.folder {
            body = body.push(
                row![
                    text(ui_format!("Папка — {}", "Folder — {}", folder.display()))
                        .size(14)
                        .width(Length::Fill)
                        .wrapping(text::Wrapping::None),
                    button(tr("Весь проект", "Entire project"))
                        .style(button::text)
                        .on_press(event(Action::ClearFolder))
                ]
                .align_y(iced::Alignment::Center),
            );
        }
        (body, height)
    }

    pub(super) fn view(&self, height: f32) -> Element<'_, Event> {
        if self.busy || self.confirming {
            return self.confirmation();
        }
        let (mut body, height) = self.controls(height);
        if let Some(report) = &self.report {
            body = body.push(
                iced::widget::scrollable(text(report).size(15)).height((height - 190.).max(60.)),
            );
        } else if let Some(error) = &self.error {
            body = body.push(text(error));
        } else if let Some(results) = &self.results {
            let count = results.hits.len();
            let mut status = ui_format!(
                "Совпадений {} · Файлов {}",
                "Matches {} · Files {}",
                count,
                results.files
            );
            if results.skipped > 0 {
                status.push_str(&ui_format!(
                    " · Пропущено {}",
                    " · {} skipped",
                    results.skipped
                ))
            }
            if results.limited || results.incomplete {
                status.push_str(tr(" · Неполные результаты", " · Partial results"))
            }
            let step = |back| {
                button(if back { "↑" } else { "↓" })
                    .on_press_maybe((count > 1).then(|| event(Action::Step(back))))
            };
            body = body.push(
                row![
                    text(status).size(14).width(Length::Fill),
                    text(format!("{} / {count}", (self.selected + 1).min(count))).size(14),
                    step(true),
                    step(false)
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            );
            if self.anchor.is_some() && self.replacing && count > 0 {
                body = body.push(
                    button(tr(
                        "Переименовать якорь и обновить ссылки…",
                        "Rename anchor and update references…",
                    ))
                    .on_press(event(Action::Review)),
                );
            } else if self.replacing && count > 0 {
                let n = count - self.excluded.len();
                body = body.push(
                    row![
                        checkbox(n == count)
                            .label(tr("Выбрать все", "Select all"))
                            .on_toggle(|v| event(Action::All(v))),
                        text(ui_format!("Выбрано {n}", "Selected {n}")).width(Length::Fill),
                        button(if self.renamed.is_some() {
                            tr("Обновить ссылки…", "Update references…")
                        } else {
                            tr("Заменить выбранные…", "Replace selected…")
                        })
                        .on_press_maybe((n > 0).then(|| event(Action::Review)))
                    ]
                    .align_y(iced::Alignment::Center)
                    .spacing(14),
                );
            }
            let size = (if self.replacing {
                (height - 258.) / 80.
            } else {
                (height - 172.) / 58.
            } as usize)
                .clamp(1, 12);
            let start = self.selected / size * size;
            for (i, hit) in results.hits.iter().enumerate().skip(start).take(size) {
                let mut lines = column![
                    text(if self.replacing && hit.open {
                        format!("{} · {}", hit.label, tr("вкладка", "tab"))
                    } else {
                        hit.label.clone()
                    })
                    .size(13)
                    .wrapping(text::Wrapping::None),
                    rich_text([
                        span::<(), _>(&hit.excerpt[..hit.highlight.start]),
                        span(if hit.highlight.is_empty() {
                            "│"
                        } else {
                            &hit.excerpt[hit.highlight.clone()]
                        })
                        .background(iced::color!(0xffdf88))
                        .color(iced::color!(0x242424)),
                        span(&hit.excerpt[hit.highlight.end..])
                    ])
                    .size(15)
                    .wrapping(text::Wrapping::None)
                ];
                if self.replacing {
                    let value = hit.replacement(&self.replacement, 512);
                    let value = if value.is_empty() {
                        tr("⟨удалить⟩", "⟨delete⟩").to_owned()
                    } else {
                        value
                            .chars()
                            .take(135)
                            .collect::<String>()
                            .replace('\n', "↵")
                    };
                    lines = lines.push(
                        rich_text([
                            span::<(), _>(&hit.excerpt[..hit.highlight.start]),
                            span(value)
                                .background(iced::color!(0xb3edc5))
                                .color(iced::color!(0x18251e)),
                            span(&hit.excerpt[hit.highlight.end..]),
                        ])
                        .size(15)
                        .wrapping(text::Wrapping::None),
                    );
                }
                let item = button(lines)
                    .width(Length::Fill)
                    .clip(true)
                    .style(if i == self.selected {
                        button::primary
                    } else {
                        button::text
                    })
                    .on_press(event(if self.renamed.is_some() && self.replacing {
                        Action::Toggle(i)
                    } else {
                        Action::Pick(i)
                    }));
                let mut line = row![].align_y(iced::Alignment::Center).spacing(8);
                if self.replacing && self.anchor.is_none() {
                    line = line.push(
                        checkbox(!self.excluded.contains(&i))
                            .on_toggle(move |_| event(Action::Toggle(i))),
                    );
                }
                body = body.push(line.push(item));
            }
        } else {
            let hint = if self.pending.is_some() {
                tr("Поиск…", "Searching…")
            } else if self.anchor.is_some() {
                tr(
                    "Введите новый идентификатор и нажмите Enter для предпросмотра.",
                    "Enter a new ID and press Enter to preview.",
                )
            } else {
                tr(
                    "Введите запрос. Стрелки выбирают результат, Enter открывает его.",
                    "Type to search. Use the arrow keys to select a result and Enter to open it.",
                )
            };
            body = body.push(text(hint).size(14));
        }
        container(
            container(body)
                .max_width(880)
                .padding(16)
                .style(container::rounded_box),
        )
        .center_x(Length::Fill)
        .padding(iced::Padding::default().top(16))
        .into()
    }
}

impl Workspace {
    pub(super) fn show_project_search(
        &mut self,
        replacing: bool,
        folder: Option<PathBuf>,
    ) -> Task<Event> {
        let tab = self.current();
        let selection = tab
            .document
            .as_ref()
            .map(|d| &tab.text[d.range()])
            .filter(|s| !s.is_empty() && !s.contains('\n'))
            .map(str::to_owned);
        let dialog = &mut self.project_search;
        dialog.open = true;
        dialog.folder = folder;
        dialog.replacing = replacing;
        if let Some(query) = selection {
            dialog.query = if dialog.regex {
                regex::escape(&query)
            } else {
                query
            };
        }
        let focus = if replacing && !dialog.query.is_empty() {
            REPLACEMENT
        } else {
            FIELD
        };
        Task::batch([
            dialog.schedule(false),
            operation::focus(focus),
            operation::select_all(focus),
        ])
    }

    pub(super) fn search_project(&mut self, action: Action) -> Task<Event> {
        let d = &mut self.project_search;
        if d.busy {
            if let Action::Applied(report) = action {
                return self.finish_replacement(&report);
            }
            return Task::none();
        }
        if d.confirming {
            match action {
                Action::Apply => return self.apply_replacement(),
                Action::Cancel => d.confirming = false,
                _ => {}
            }
            return Task::none();
        }
        let action = match action {
            Action::ReferenceEnter if d.anchor.is_some() && !d.replacing => Action::Accept,
            other => other,
        };
        if d.anchor.is_some()
            && !matches!(
                action,
                Action::AnchorName(_)
                    | Action::AnchorPreview
                    | Action::Finished(..)
                    | Action::Review
                    | Action::Step(_)
                    | Action::Accept
                    | Action::Pick(_)
            )
        {
            return Task::none();
        }
        if d.renamed.is_some()
            && (d.replacing || !matches!(action, Action::Pick(_) | Action::Accept))
            && !matches!(
                action,
                Action::Finished(..)
                    | Action::Toggle(_)
                    | Action::All(_)
                    | Action::Review
                    | Action::Step(_)
            )
        {
            return Task::none();
        }
        match action {
            Action::AnchorName(name) => {
                if let Some(anchor) = &mut d.anchor
                    && anchor.new.is_some()
                {
                    anchor.new = Some(name);
                    d.reset();
                }
                return Task::none();
            }
            Action::AnchorPreview => return self.preview_anchor(),
            Action::Tab(back) => {
                return if back {
                    operation::focus_previous()
                } else {
                    operation::focus_next()
                };
            }
            Action::Include(value) => d.include = value,
            Action::Exclude(value) => d.exclude = value,
            Action::ClearFolder => d.folder = None,
            Action::Mode(replacing) => {
                let search = if d.replacing != replacing {
                    d.replacing = replacing;
                    d.excluded.clear();
                    d.schedule(false)
                } else {
                    Task::none()
                };
                let focus = if d.replacing && !d.query.is_empty() {
                    REPLACEMENT
                } else {
                    FIELD
                };
                return Task::batch([
                    search,
                    operation::focus(focus),
                    operation::select_all(focus),
                ]);
            }
            Action::Replacement(value) if d.replacing => {
                d.replacement = value;
                return Task::none();
            }
            Action::Toggle(i) if d.replacing => {
                if d.results.as_ref().is_some_and(|r| i < r.hits.len()) && !d.excluded.remove(&i) {
                    d.excluded.insert(i);
                }
                return Task::none();
            }
            Action::All(all) if d.replacing => {
                if let Some(r) = &d.results {
                    d.excluded.clear();
                    if !all {
                        d.excluded.extend(0..r.hits.len());
                    }
                }
                return Task::none();
            }
            Action::Review if d.replacing => {
                d.confirming = d
                    .results
                    .as_ref()
                    .is_some_and(|r| r.hits.len() > d.excluded.len());
                return Task::none();
            }
            Action::ReferenceEnter
            | Action::Apply
            | Action::Applied(_)
            | Action::Review
            | Action::Cancel
            | Action::Replacement(_)
            | Action::All(_)
            | Action::Toggle(_) => return Task::none(),
            Action::Query(q) => d.query = q,
            Action::Case => d.ignore_case = !d.ignore_case,
            Action::Whole => d.whole = !d.whole,
            Action::Regex => d.regex = !d.regex,
            Action::Refresh => {
                d.excluded.clear();
                return d.schedule(false);
            }
            Action::Start(token) => {
                if !d.current(&token) {
                    return Task::none();
                }
                let Some(root) = self.project.root.clone() else {
                    d.close();
                    return Task::none();
                };
                let pattern = match compile_pattern(&d.query, d.regex, d.whole, d.ignore_case) {
                    Ok(p) => p,
                    Err(e) => {
                        d.pending = None;
                        let detail = e.to_string();
                        d.error = Some(ui_format!(
                            "Ошибка в выражении. {}",
                            "Invalid pattern. {}",
                            detail.lines().last().unwrap_or_default()
                        ));
                        return Task::none();
                    }
                };
                let filters = match Filters::new(d.folder.clone(), &d.include, &d.exclude) {
                    Ok(filters) => filters,
                    Err(error) => {
                        d.pending = None;
                        d.error = Some(error);
                        return Task::none();
                    }
                };
                let capture = d.replacing && d.regex;
                let buffers = self
                    .tabs
                    .iter()
                    .filter_map(|t| {
                        let path = t.file.path.as_ref()?;
                        filters
                            .accepts(path.strip_prefix(&root).ok()?, false)
                            .then(|| (path.clone(), t.text.clone()))
                    })
                    .collect();
                return Task::perform(
                    blocking::unblock(move || {
                        let result = run(root, buffers, pattern, capture, filters, &token);
                        Action::Finished(token, Arc::new(result))
                    }),
                    event,
                );
            }
            Action::Finished(token, results) => {
                if d.current(&token) {
                    if let Some(error) = &results.failure {
                        d.error = Some(error.clone());
                        d.pending = None;
                        return Task::none();
                    }
                    if d.renamed.is_some()
                        && d.replacing
                        && results.hits.is_empty()
                        && results.skipped == 0
                        && !results.incomplete
                    {
                        d.close();
                        return Task::none();
                    }
                    d.excluded.retain(|i| *i < results.hits.len());
                    d.results = Some(results);
                    d.pending = None;
                }
                return Task::none();
            }
            Action::Step(back) => {
                let count = d.results.as_ref().map_or(0, |r| r.hits.len());
                if count > 0 {
                    d.selected = (d.selected + if back { count - 1 } else { 1 }) % count;
                }
                return Task::none();
            }
            Action::Accept | Action::Pick(_) => {
                let i = if let Action::Pick(i) = action {
                    i
                } else {
                    d.selected
                };
                let Some(results) = d.results.clone() else {
                    return Task::none();
                };
                let Some(hit) = results.hits.get(i) else {
                    return Task::none();
                };
                d.close();
                let open = if hit.path.as_os_str().is_empty() {
                    Task::none()
                } else {
                    self.open(hit.path.clone())
                };
                let tab = &mut self.tabs[self.active];
                if tab.file.error.is_some() {
                    return open;
                }
                if fingerprint(&tab.text) != hit.fingerprint {
                    tab.file.error = Some(
                        tr(
                            "Файл изменился. Повторите поиск по проекту.",
                            "File changed. Run the project search again.",
                        )
                        .to_owned(),
                    );
                    return open;
                }
                let select = route(
                    tab.id,
                    tab.update(Message::Document(Input::SelectMatch(hit.range.clone()))),
                );
                return Task::batch([open, select]);
            }
        }
        d.excluded.clear();
        d.schedule(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu;
    use std::fs;

    #[test]
    fn search_counts_unicode_columns_and_uses_open_text_and_disk_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let open = root.join("a.adoc");
        fs::write(&open, "Нет совпадения").unwrap();
        let folder = root.join("Главы");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("part.adoc"), [0xca, 0xee, 0xf2, b'\r', b'\n']).unwrap();
        fs::write(root.join("binary.dat"), [0, 1, 2]).unwrap();
        fs::write(root.join("cat.png"), "Кот").unwrap();
        let owner = Arc::new(());
        let pattern = compile_pattern("кот", false, true, true).unwrap();
        let source = "Начало\n🐱 Кот и кот, котёнок.";
        let results = run(
            root.into(),
            HashMap::from([(open, source.into())]),
            pattern,
            false,
            Default::default(),
            &Arc::downgrade(&owner),
        );
        assert_eq!(results.files, 2);
        assert_eq!(results.skipped, 1);
        assert_eq!(results.hits.len(), 3);
        assert!(results.hits[0].label.ends_with("2:3"));
        assert!(results.hits[1].label.ends_with("2:9"));
        for hit in &results.hits[..2] {
            assert_eq!(
                hit.excerpt[hit.highlight.clone()],
                source[hit.range.clone()]
            );
        }
        assert!(results.hits[2].label.ends_with("1:1"));
    }

    #[test]
    fn limited_results_and_zero_width_regex_are_safe() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.adoc"), "я\n".repeat(MAX_HITS + 1)).unwrap();
        let owner = Arc::new(());
        let results = run(
            dir.path().into(),
            HashMap::new(),
            compile_pattern("^", true, false, false).unwrap(),
            false,
            Default::default(),
            &Arc::downgrade(&owner),
        );
        assert!(results.limited);
        assert_eq!(results.hits.len(), MAX_HITS);
        assert!(results.hits[1].highlight.is_empty());
    }

    #[test]
    fn stale_requests_and_invalid_patterns_cannot_select_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let _ = w.set_folder(Some(dir.path().into()));
        let _ = w.update(Event::Menu(menu::Action::ProjectSearch));
        let _ = w.update(event(Action::Query("old".into())));
        let old = Arc::downgrade(w.project_search.pending.as_ref().unwrap());
        let _ = w.update(event(Action::Regex));
        let _ = w.update(event(Action::Query("(".into())));
        let _ = w.update(event(Action::Finished(old, Arc::new(Results::default()))));
        assert!(w.project_search.results.is_none());
        let current = Arc::downgrade(w.project_search.pending.as_ref().unwrap());
        let _ = w.update(event(Action::Start(current)));
        assert!(w.project_search.error.is_some());
        let _ = w.update(event(Action::Accept));
        assert!(w.project_search.open);
        let _ = w.update(Event::DismissDialog);
        assert!(!w.project_search.open);
    }

    #[test]
    fn reopening_a_hit_selects_unsaved_text_and_rejects_changed_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.adoc");
        fs::write(&path, "body").unwrap();
        let other = dir.path().join("b.adoc");
        fs::write(&other, "Кот").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.set_folder(Some(dir.path().into()));
        let _ = w.open(path.clone());
        let _ = w.update(Event::Tab(
            w.current().id,
            Message::Document(Input::Insert("Кот ".into())),
        ));
        let _ = w.add(File::default());
        let owner = Arc::new(());
        let results = Arc::new(run(
            dir.path().into(),
            HashMap::from([(path, w.tabs[0].text.clone())]),
            compile_pattern("Кот", false, false, false).unwrap(),
            false,
            Default::default(),
            &Arc::downgrade(&owner),
        ));
        let _ = w.update(Event::Menu(menu::Action::ProjectSearch));
        w.project_search.results = Some(results.clone());
        let _ = w.update(event(Action::Accept));
        assert_eq!(w.active, 0);
        assert!(w.current().file.dirty);
        assert_eq!(
            w.current().document.as_ref().unwrap().range(),
            0.."Кот".len()
        );
        let _ = w.update(Event::Menu(menu::Action::ProjectSearch));
        assert_eq!(w.project_search.query, "Кот");
        w.project_search.results = Some(results);
        fs::write(&other, "x").unwrap();
        let _ = w.update(Event::ResultStep(false));
        let _ = w.update(event(Action::Accept));
        assert_eq!(w.current().file.path.as_ref(), Some(&other));
        assert!(w.current().file.error.is_some());
        assert!(w.current().document.as_ref().unwrap().range().is_empty());
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;
    use crate::tabs::manage;
    use std::fs;

    #[test]
    fn folder_action_switches_modes_and_invalidates_old_selections() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("sub, [1]");
        fs::create_dir(&folder).unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let _ = w.set_folder(Some(dir.path().into()));
        let _ = w.update(Workspace::item_actions(&folder, true));
        let _ = w.update(Event::Manage(manage::Action::Search));
        assert!(w.manage.is_none() && w.project_search.open);
        assert_eq!(w.project_search.folder, Some("sub, [1]".into()));
        for action in [
            Action::Query("text".into()),
            Action::Include("*.adoc".into()),
            Action::Mode(true),
        ] {
            let _ = w.update(event(action));
        }
        assert!(w.project_search.replacing);
        assert_eq!(w.project_search.include, "*.adoc");
        assert_eq!(w.project_search.folder, Some("sub, [1]".into()));
        let old = Arc::downgrade(w.project_search.pending.as_ref().unwrap());
        w.project_search.excluded.insert(1);
        let _ = w.update(event(Action::Exclude("[bad".into())));
        assert!(w.project_search.excluded.is_empty());
        let _ = w.update(event(Action::Finished(old, Arc::default())));
        assert!(w.project_search.results.is_none());
        let token = Arc::downgrade(w.project_search.pending.as_ref().unwrap());
        let _ = w.update(event(Action::Start(token)));
        assert!(w.project_search.error.is_some() && w.project_search.pending.is_none());
        let _ = w.update(event(Action::ClearFolder));
        assert!(w.project_search.folder.is_none());
        assert_eq!(w.project_search.include, "*.adoc");
    }
}
