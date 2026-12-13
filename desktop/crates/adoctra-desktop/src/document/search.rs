//! Search the unprojected source. The same UTF-8 byte ranges drive navigation,
//! highlighting and replacement, including matches inside folded sections.
use super::*;
use crate::{Message, i18n::tr};
use iced::{
    Element, Length,
    widget::{button, column, container, row, text, text_input, tooltip},
};
use regex::{Regex, RegexBuilder};

const HEIGHT: f32 = 44.;
pub const FIELD: &str = "find-source";
pub const REPLACEMENT: &str = "replace-source";

#[derive(Default)]
pub struct Search {
    pub open: bool,
    show_replacement: bool,
    pub focus: Option<&'static str>,
    query: String,
    replacement: String,
    ignore_case: bool,
    whole: bool,
    regex: bool,
    pattern: Option<Regex>,
    error: Option<String>,
    matches: Vec<Range<usize>>,
    // One-based, with zero meaning that no match is selected.
    index: usize,
}

#[derive(Clone, Debug)]
pub enum Find {
    Open,
    OpenReplacement,
    Tab { back: bool },
    Close,
    Query(String),
    Replacement(String),
    Case,
    Whole,
    Regex,
    Next(bool),
    Replace,
    ReplaceAll,
}

pub fn shortcut(key: iced::keyboard::Key<&str>, mods: iced::keyboard::Modifiers) -> Option<Find> {
    use iced::keyboard::{Key::*, key::Named as K};
    match key {
        Named(K::Tab) if mods.is_empty() || mods == iced::keyboard::Modifiers::SHIFT => {
            Some(Find::Tab { back: mods.shift() })
        }
        Character("h" | "р") if mods == iced::keyboard::Modifiers::COMMAND => {
            Some(Find::OpenReplacement)
        }
        Character("f" | "а") if mods == iced::keyboard::Modifiers::COMMAND => Some(Find::Open),
        Named(K::Escape) => Some(Find::Close),
        Named(K::F3) => Some(Find::Next(mods.shift())),
        _ => None,
    }
}

fn send(op: Find) -> Message {
    Message::Document(Input::Find(op))
}

fn toggle(
    label: &'static str,
    hint: &'static str,
    active: bool,
    action: Find,
) -> Element<'static, Message> {
    tooltip(
        button(text(label).size(14))
            .style(if active {
                button::primary
            } else {
                button::subtle
            })
            .on_press(send(action)),
        text(hint).size(13),
        tooltip::Position::Bottom,
    )
    .style(container::rounded_box)
    .into()
}

pub(crate) fn compile_pattern(
    query: &str,
    regex_mode: bool,
    whole: bool,
    ignore_case: bool,
) -> Result<Regex, regex::Error> {
    let mut source = if regex_mode {
        query.to_owned()
    } else {
        regex::escape(query)
    };
    if whole {
        source = format!(r"\b{{start-half}}(?:{source})\b{{end-half}}");
    }
    RegexBuilder::new(&source)
        .case_insensitive(ignore_case)
        .multi_line(true)
        .build()
}

impl Search {
    pub fn height(&self, width: f32) -> f32 {
        if !self.open {
            0.
        } else if self.show_replacement && width < 820. {
            HEIGHT * 2.
        } else {
            HEIGHT
        }
    }

    pub fn bar(&self, width: f32) -> Element<'_, Message> {
        let next = send(Find::Next(false));
        let replace = send(Find::Replace);
        let found = !self.matches.is_empty();
        let count: Element<'_, Message> = if let Some(error) = &self.error {
            tooltip(
                text(tr("Ошибка", "Invalid"))
                    .size(13)
                    .color(appearance::choose(
                        iced::Color::from_rgb8(178, 30, 45),
                        appearance::ERROR,
                    )),
                container(
                    text(format!(
                        "{}\n{error}",
                        tr("Некорректное выражение", "Invalid regular expression")
                    ))
                    .size(13),
                )
                .max_width(360),
                tooltip::Position::Bottom,
            )
            .style(container::rounded_box)
            .into()
        } else {
            text(format!("{} / {}", self.index, self.matches.len()))
                .size(13)
                .into()
        };
        let find = row![
            text_input(tr("Найти", "Find"), &self.query)
                .id(FIELD)
                .on_input(|s| send(Find::Query(s)))
                .on_submit(next.clone())
                .width(Length::Fill),
            toggle(
                "Aa",
                tr("Учитывать регистр", "Match case"),
                !self.ignore_case,
                Find::Case
            ),
            toggle(
                tr("Слово", "Word"),
                tr("Только целые слова", "Match whole words"),
                self.whole,
                Find::Whole
            ),
            toggle(
                ".*",
                tr("Регулярное выражение", "Regular expression"),
                self.regex,
                Find::Regex
            ),
            count,
            button("↑").on_press_maybe(found.then(|| send(Find::Next(true)))),
            button("↓").on_press_maybe(found.then_some(next)),
        ]
        .spacing(4)
        .align_y(iced::Alignment::Center)
        .width(Length::FillPortion(6));
        if !self.show_replacement {
            return row![
                find,
                button(tr("Заменить…", "Replace…")).on_press(send(Find::OpenReplacement)),
                button("×").on_press(send(Find::Close)),
            ]
            .spacing(6)
            .padding(5)
            .height(HEIGHT)
            .align_y(iced::Alignment::Center)
            .into();
        }
        let replace = row![
            text_input(
                if self.regex {
                    tr("Замена ($1, $2)", "Replace ($1, $2)")
                } else {
                    tr("Заменить на", "Replace with")
                },
                &self.replacement
            )
            .id(REPLACEMENT)
            .on_input(|s| send(Find::Replacement(s)))
            .on_submit(replace.clone())
            .width(Length::Fill),
            button(tr("Заменить", "Replace")).on_press_maybe((self.index > 0).then_some(replace)),
            button(tr("Все", "All")).on_press_maybe(found.then(|| send(Find::ReplaceAll))),
            button("×").on_press(send(Find::Close))
        ]
        .spacing(4)
        .align_y(iced::Alignment::Center)
        .width(Length::FillPortion(4));
        if self.height(width) > HEIGHT {
            column![find, replace]
                .spacing(6)
                .padding(5)
                .height(HEIGHT * 2.)
                .into()
        } else {
            row![find, replace]
                .spacing(6)
                .padding(5)
                .height(HEIGHT)
                .align_y(iced::Alignment::Center)
                .into()
        }
    }

    fn compile(&mut self, text: &str) {
        self.pattern = None;
        self.error = None;
        self.matches.clear();
        self.index = 0;
        if self.query.is_empty() {
            return;
        }
        match compile_pattern(&self.query, self.regex, self.whole, self.ignore_case) {
            Ok(pattern) => {
                self.pattern = Some(pattern);
                self.scan(text);
            }
            Err(error) => {
                let message = error.to_string();
                self.error = Some(message.lines().last().unwrap_or_default().to_owned());
            }
        }
    }

    pub(super) fn highlight(
        &self,
        run: &cosmic_text::LayoutRun<'_>,
        base: usize,
        mut paint: impl FnMut(i32, i32, u32, u32, Color),
    ) {
        if self.matches.is_empty() {
            return;
        }
        let fill = appearance::choose(Color::rgb(255, 230, 151), Color::rgb(104, 79, 36));
        let active = appearance::choose(Color::rgb(36, 104, 210), Color::rgb(137, 180, 250));
        let mut mark = |start, end, x: f32, width: f32| {
            let i = self
                .matches
                .partition_point(|m| m.end < start || (m.end == start && !m.is_empty()));
            let Some(m) = self.matches.get(i) else { return };
            if m.start >= end {
                return;
            }
            let point = m.is_empty() || width == 0.;
            let color = if point && self.index == i + 1 {
                active
            } else {
                fill
            };
            paint(
                x.floor() as i32,
                run.line_top.floor() as i32,
                if point { 2 } else { width.ceil() as u32 },
                run.line_height.ceil() as u32,
                color,
            );
        };
        for glyph in run.glyphs {
            mark(base + glyph.start, base + glyph.end, glyph.x, glyph.w);
        }
        // Newline matches and zero-width assertions at the end of a line.
        if run.glyphs.iter().any(|g| g.end == run.text.len()) || run.text.is_empty() {
            let end = base + run.text.len();
            mark(end, end + 1, run.line_w, 0.);
        }
    }

    pub(super) fn scan(&mut self, text: &str) {
        self.index = 0;
        self.matches.clear();
        if let Some(re) = &self.pattern {
            self.matches.extend(re.find_iter(text).map(|m| m.range()));
        }
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.focus = None;
        self.pattern = None;
        self.matches = Vec::new();
        self.index = 0;
    }

    fn replacement_for(&self, text: &str, range: &Range<usize>) -> Option<String> {
        if !self.regex {
            return Some(self.replacement.clone());
        }
        // Keep the surrounding text for anchors and word boundaries.
        let groups = self.pattern.as_ref()?.captures_at(text, range.start)?;
        let mut result = String::new();
        groups.expand(&self.replacement, &mut result);
        Some(result)
    }
}

impl Document {
    fn find_from(&mut self, text: &str, at: usize, back: bool) {
        let s = &mut self.search;
        let count = s.matches.len();
        if count == 0 {
            self.editor.set_selection(Selection::None);
            return;
        }
        let mut i = s.matches.partition_point(|m| m.start < at);
        if back {
            i = (i + count - 1) % count;
        }
        i %= count;
        s.index = i + 1;
        let range = s.matches[i].clone();
        if !self.folds.is_empty() {
            self.folds.clear();
            self.project(text);
        }
        self.select_bytes(range.start, range.end);
        self.reveal = true;
    }

    pub(super) fn find(&mut self, op: Find, text: &str) -> Option<String> {
        let range = self.range();
        let s = &mut self.search;
        match op {
            Find::Close => {
                s.close();
                return None;
            }
            Find::Open | Find::OpenReplacement => {
                // An open panel owns the selection (the current match).
                // Changing mode must not replace a pattern with its result.
                if !s.open && !range.is_empty() && !text[range.clone()].contains('\n') {
                    let selected = &text[range.clone()];
                    s.query = if s.regex {
                        regex::escape(selected)
                    } else {
                        selected.to_owned()
                    };
                }
                s.show_replacement = matches!(op, Find::OpenReplacement);
                s.focus = Some(if s.show_replacement && !s.query.is_empty() {
                    REPLACEMENT
                } else {
                    FIELD
                });
                if s.open {
                    return None;
                }
                s.open = true;
            }
            Find::Tab { back } => {
                if !back {
                    s.show_replacement = true;
                }
                s.focus = Some(if back { FIELD } else { REPLACEMENT });
                return None;
            }
            Find::Query(query) => s.query = query,
            Find::Case => s.ignore_case = !s.ignore_case,
            Find::Whole => s.whole = !s.whole,
            Find::Regex => s.regex = !s.regex,
            Find::Replacement(value) => {
                s.replacement = value;
                return None;
            }
            Find::Next(back) => {
                let at = if back {
                    range.start
                } else {
                    range.end + usize::from(range.is_empty() && s.index != 0)
                };
                self.find_from(text, at, back);
                return None;
            }
            Find::ReplaceAll | Find::Replace => {
                if s.matches.is_empty() {
                    return None;
                }
                let (target, value, at) = if matches!(op, Find::ReplaceAll) {
                    let pattern = s.pattern.as_ref()?;
                    let next = if s.regex {
                        pattern.replace_all(text, s.replacement.as_str())
                    } else {
                        pattern.replace_all(text, regex::NoExpand(&s.replacement))
                    };
                    (0..text.len(), next.into_owned(), 0)
                } else {
                    if s.matches.get(s.index.checked_sub(1)?)? != &range {
                        return None;
                    }
                    let value = s.replacement_for(text, &range)?;
                    let at = range.start + value.len() + usize::from(range.is_empty());
                    (range, value, at)
                };
                let changed = self.change(text, target, value);
                let next = changed.as_deref().unwrap_or(text);
                self.search.scan(next);
                self.find_from(next, at, false);
                return changed;
            }
        }
        self.search.compile(text);
        self.find_from(text, range.start, false);
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replacement_focus_depends_on_query_and_selection() {
        let src = "Кот и кот";
        let mut d = Document::new(src);
        d.find(Find::OpenReplacement, src);
        assert!(d.search.show_replacement);
        assert_eq!(d.search.focus, Some(FIELD));
        d.find(Find::Query("кот".into()), src);
        d.find(Find::Open, src);
        assert!(!d.search.show_replacement);
        assert_eq!(d.search.focus, Some(FIELD));
        d.find(Find::OpenReplacement, src);
        assert_eq!(d.search.focus, Some(REPLACEMENT));
        d.find(Find::Close, src);
        d.select_bytes(0, "Кот".len());
        d.find(Find::OpenReplacement, src);
        assert_eq!(d.search.query, "Кот");
        assert_eq!(d.search.focus, Some(REPLACEMENT));
    }

    #[test]
    fn tab_reveals_replacement_without_changing_the_pattern_or_match() {
        let src = "a1 a2";
        let mut d = Document::new(src);
        d.find(Find::Open, src);
        d.find(Find::Regex, src);
        d.find(Find::Query(r"a\d".into()), src);
        d.find(Find::Next(false), src);
        d.find(Find::Tab { back: false }, src);
        assert!(d.search.show_replacement);
        assert_eq!(d.search.focus, Some(REPLACEMENT));
        d.find(Find::Tab { back: true }, src);
        assert!(d.search.show_replacement);
        assert_eq!(d.search.focus, Some(FIELD));
        assert_eq!(d.search.query, r"a\d");
        assert_eq!(d.search.index, 2);
        assert_eq!(&src[d.range()], "a2");
    }

    #[test]
    fn search_navigation_leaves_tab_switching_to_the_workspace() {
        use iced::keyboard::{Key::*, Modifiers as M, key::Named as K};
        let tab = || Named(K::Tab);
        assert!(matches!(
            shortcut(tab(), M::empty()),
            Some(Find::Tab { back: false })
        ));
        assert!(matches!(
            shortcut(tab(), M::SHIFT),
            Some(Find::Tab { back: true })
        ));
        assert!(shortcut(tab(), M::COMMAND).is_none());
        assert!(shortcut(tab(), M::COMMAND | M::SHIFT).is_none());
        for key in ["h", "р"] {
            assert!(matches!(
                shortcut(Character(key), M::COMMAND),
                Some(Find::OpenReplacement)
            ));
        }
        for key in ["f", "а"] {
            assert!(matches!(
                shortcut(Character(key), M::COMMAND),
                Some(Find::Open)
            ));
        }
    }

    #[test]
    fn russian_and_english_words_and_case() {
        let src = "Кот кот КОТ котик кот_2 скот cat cats CAT e\u{301}";
        let mut d = Document::new(src);
        d.find(Find::Open, src);
        d.find(Find::Query("кот".into()), src);
        assert_eq!(d.search.matches.len(), 4);
        d.find(Find::Whole, src);
        assert_eq!(d.search.matches.len(), 1);
        d.find(Find::Case, src);
        assert_eq!(d.search.matches.len(), 3);
        d.find(Find::Query("cat".into()), src);
        assert_eq!(d.search.matches.len(), 2);
        d.find(Find::Query("e".into()), src);
        assert!(
            d.search.matches.is_empty(),
            "combining mark continues a word"
        );
        d.find(Find::Query("кот".into()), src);
        d.find(Find::Replacement("$1".into()), src);
        assert_eq!(
            d.find(Find::ReplaceAll, src).unwrap(),
            "$1 $1 $1 котик кот_2 скот cat cats CAT e\u{301}"
        );
    }

    #[test]
    fn regex_replaces_named_and_numbered_groups_in_context() {
        let src = "== Введение\nТекст\n=== Code\n== End";
        let mut d = Document::new(src);
        d.find(Find::Open, src);
        d.find(Find::Regex, src);
        d.find(Find::Query(r"^(={2,}) (?P<title>.+)$".into()), src);
        assert_eq!(d.search.matches.len(), 3);
        d.find(Find::Next(false), src);
        assert_eq!(&src[d.range()], "=== Code");
        d.find(Find::Replacement("$1 [${title}] $$".into()), src);
        let once = d.find(Find::Replace, src).unwrap();
        assert_eq!(once, "== Введение\nТекст\n=== [Code] $\n== End");
        assert_eq!(&once[d.range()], "== End");
        d.find(Find::Replacement("${title}".into()), &once);
        let all = d.find(Find::ReplaceAll, &once).unwrap();
        assert_eq!(all, "Введение\nТекст\n[Code] $\nEnd");
        let undo = d
            .update(Input::Undo(false), &all, &Analysis::default())
            .unwrap();
        assert_eq!(undo, once);
        assert_eq!(d.search.matches.len(), 3);
        let redo = d
            .update(Input::Undo(true), &undo, &Analysis::default())
            .unwrap();
        assert_eq!(redo, all);
        assert!(d.search.matches.is_empty());
    }

    #[test]
    fn invalid_pattern_clears_matches_and_literal_mode_recovers() {
        let src = "a(b";
        let mut d = Document::new(src);
        d.find(Find::Open, src);
        d.find(Find::Query("(".into()), src);
        assert_eq!(&src[d.range()], "(");
        d.find(Find::Regex, src);
        assert!(d.search.error.is_some());
        assert_eq!(d.search.index, 0);
        assert!(d.find(Find::Replace, src).is_none());
        assert!(d.find(Find::ReplaceAll, src).is_none());
        d.find(Find::Regex, src);
        assert!(d.search.error.is_none());
        assert_eq!(&src[d.range()], "(");
        d.find(Find::Close, src);
        assert!(d.search.matches.is_empty());
    }

    #[test]
    fn empty_matches_advance_across_unicode_and_wrap() {
        let src = "Я\n🦀";
        let mut d = Document::new(src);
        d.find(Find::Open, src);
        d.find(Find::Regex, src);
        d.find(Find::Query("^".into()), src);
        assert_eq!(d.range(), 0..0);
        d.find(Find::Next(false), src);
        assert_eq!(d.range(), 3..3);
        d.find(Find::Next(false), src);
        assert_eq!(d.range(), 0..0);
        d.find(Find::Next(true), src);
        assert_eq!(d.range(), 3..3);
        d.find(Find::Replacement("> ".into()), src);
        assert_eq!(d.find(Find::ReplaceAll, src).unwrap(), "> Я\n> 🦀");
    }

    #[test]
    fn all_visible_occurrences_are_highlighted_across_wraps() {
        let src = "one xxx one\none";
        let mut d = Document::new(src);
        d.find(Find::Open, src);
        d.find(Find::Query("one".into()), src);
        d.render(Size::new(54., 260.), &Analysis::default());
        let mut rows = std::collections::BTreeSet::new();
        d.editor.with_buffer(|buf| {
            for run in buf.layout_runs() {
                d.search
                    .highlight(&run, d.starts[run.line_i], |_, y, _, _, _| {
                        rows.insert(y);
                    });
            }
        });
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn search_wraps_across_folds_and_replacement_is_undoable() {
        let src = "= T\n\n== Section\n\nЯблоко Яблоко\n";
        let a = analysis::analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        d.update(Input::Fold(2), src, &a);
        assert!(!d.rows.contains(&4));
        d.find(Find::Open, src);
        d.find(Find::Query("Яблоко".into()), src);
        assert!(d.rows.contains(&4));
        assert_eq!(&src[d.range()], "Яблоко");
        assert_eq!((d.search.index, d.search.matches.len()), (1, 2));
        d.find(Find::Next(true), src);
        assert_eq!(d.search.index, 2);
        d.find(Find::Next(false), src);
        assert_eq!(d.search.index, 1);
        d.find(Find::Replacement("🍏".into()), src);
        let one = d.find(Find::Replace, src).unwrap();
        assert_eq!(one, src.replacen("Яблоко", "🍏", 1));
        assert_eq!(&one[d.range()], "Яблоко");
        let all = d.find(Find::ReplaceAll, &one).unwrap();
        assert_eq!(all, src.replace("Яблоко", "🍏"));
        assert_eq!(d.search.matches.len(), 0);
        assert_eq!(d.update(Input::Undo(false), &all, &a).unwrap(), one);
    }
}
