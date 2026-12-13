//! Search a snapshot of open tabs and the remaining project files off the UI thread.
use super::{Event, File, Workspace, project, route, tr};
use crate::{
    Message,
    document::{Input, search::compile_pattern},
};
use iced::{
    Element, Length, Task,
    widget::{
        button, column, container, operation, rich_text, row, span, text, text_input, tooltip,
    },
};
use regex::Regex;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};

const FIELD: &str = "project-search";
const MAX_HITS: usize = 1000;
const MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug)]
pub enum Action {
    Query(String),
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
}

#[derive(Default, Debug)]
pub struct Results {
    hits: Vec<Hit>,
    files: usize,
    skipped: usize,
    limited: bool,
    incomplete: bool,
}

fn fingerprint(source: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    hash.finish()
}

fn run(
    root: PathBuf,
    mut buffers: HashMap<PathBuf, String>,
    pattern: Regex,
    token: &Weak<()>,
) -> Results {
    let scan = project::scan(root.clone(), token);
    let mut results = Results {
        incomplete: scan.incomplete,
        ..Default::default()
    };
    for path in scan.paths {
        if token.strong_count() == 0 {
            break;
        }
        let source = if let Some(source) = buffers.remove(&path) {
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
        for m in pattern.find_iter(&source) {
            if results.hits.len() == MAX_HITS {
                results.limited = true;
                return results;
            }
            if token.strong_count() == 0 {
                return results;
            }
            let fingerprint = *stamp.get_or_insert_with(|| {
                results.files += 1;
                fingerprint(&source)
            });
            for c in source[offset..m.start()].chars() {
                if c == '\n' {
                    line += 1;
                    column = 1
                } else {
                    column += 1
                }
            }
            offset = m.start();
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
            results.hits.push(Hit {
                path: path.clone(),
                label: format!("{}  ·  {line}:{column}", relative.display()),
                highlight: offset - start..(m.end() - start).min(excerpt.len()),
                excerpt,
                range: m.range(),
                fingerprint,
            });
        }
    }
    results
}

#[derive(Default)]
pub(super) struct Dialog {
    pub open: bool,
    query: String,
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
        self.pending = None;
        self.results = None;
        self.error = None;
        self.selected = 0;
    }
    pub(super) fn close(&mut self) {
        self.reset();
        self.open = false;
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

    pub(super) fn view(&self, height: f32) -> Element<'_, Event> {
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
                text(tr("Поиск по проекту", "Find in project"))
                    .size(20)
                    .width(Length::Fill),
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
        if let Some(error) = &self.error {
            body = body.push(text(ui_format!(
                "Ошибка в выражении. {error}",
                "Invalid pattern. {error}"
            )));
        } else if let Some(results) = &self.results {
            let count = results.hits.len();
            let mut status = ui_format!(
                "Совпадений {} · Файлов {}",
                "{} matches · {} files",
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
            let size = (((height - 172.) / 58.) as usize).clamp(1, 12);
            let start = self.selected / size * size;
            for (i, hit) in results.hits.iter().enumerate().skip(start).take(size) {
                body = body.push(
                    button(column![
                        text(&hit.label).size(13).wrapping(text::Wrapping::None),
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
                    ])
                    .width(Length::Fill)
                    .clip(true)
                    .style(if i == self.selected {
                        button::primary
                    } else {
                        button::text
                    })
                    .on_press(event(Action::Pick(i))),
                );
            }
        } else {
            let hint = if self.pending.is_some() {
                tr("Поиск…", "Searching…")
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
    pub(super) fn show_project_search(&mut self) -> Task<Event> {
        let tab = self.current();
        let selection = tab
            .document
            .as_ref()
            .map(|d| &tab.text[d.range()])
            .filter(|s| !s.is_empty() && !s.contains('\n'))
            .map(str::to_owned);
        let dialog = &mut self.project_search;
        dialog.open = true;
        if let Some(query) = selection {
            dialog.query = if dialog.regex {
                regex::escape(&query)
            } else {
                query
            };
        }
        Task::batch([
            dialog.schedule(false),
            operation::focus(FIELD),
            operation::select_all(FIELD),
        ])
    }

    pub(super) fn search_project(&mut self, action: Action) -> Task<Event> {
        let d = &mut self.project_search;
        match action {
            Action::Query(q) => d.query = q,
            Action::Case => d.ignore_case = !d.ignore_case,
            Action::Whole => d.whole = !d.whole,
            Action::Regex => d.regex = !d.regex,
            Action::Refresh => return d.schedule(false),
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
                        d.error = Some(e.to_string().lines().last().unwrap_or_default().to_owned());
                        return Task::none();
                    }
                };
                let buffers = self
                    .tabs
                    .iter()
                    .filter_map(|t| {
                        let path = t.file.path.as_ref()?;
                        path.starts_with(&root)
                            .then(|| (path.clone(), t.text.clone()))
                    })
                    .collect();
                return Task::perform(
                    blocking::unblock(move || {
                        let result = run(root, buffers, pattern, &token);
                        Action::Finished(token, Arc::new(result))
                    }),
                    event,
                );
            }
            Action::Finished(token, results) => {
                if d.current(&token) {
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
                let open = self.open(hit.path.clone());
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
