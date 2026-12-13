//! Literal search in the unprojected source, including folded sections.
use super::*;
use crate::Message;
use crate::i18n::tr;
use iced::{
    Element, Length,
    widget::{button, row, text, text_input},
};

pub const HEIGHT: f32 = 44.;
pub const FIELD: &str = "find-source";

#[derive(Default)]
pub struct Search {
    pub open: bool,
    query: String,
    replacement: String,
    count: usize,
    index: usize,
}

#[derive(Clone, Debug)]
pub enum Find {
    Open,
    Close,
    Query(String),
    Replacement(String),
    Next(bool),
    Replace,
    ReplaceAll,
}

impl Search {
    pub fn bar(&self) -> Element<'_, Message> {
        let send = |op| Message::Document(Input::Find(op));
        let next = send(Find::Next(false));
        let replace = send(Find::Replace);
        let matched = self.index > 0;
        row![
            text_input(tr("Найти", "Find"), &self.query)
                .id(FIELD)
                .on_input(|s| Message::Document(Input::Find(Find::Query(s))))
                .on_submit(next.clone())
                .width(Length::FillPortion(1)),
            text(format!("{} / {}", self.index, self.count)).size(13),
            button("↑").on_press(send(Find::Next(true))),
            button("↓").on_press(next),
            text_input(tr("Заменить на", "Replace with"), &self.replacement)
                .on_input(|s| Message::Document(Input::Find(Find::Replacement(s))))
                .on_submit(replace.clone())
                .width(Length::FillPortion(1)),
            button(tr("Заменить", "Replace")).on_press_maybe(matched.then_some(replace)),
            button(tr("Все", "All")).on_press_maybe(matched.then(|| send(Find::ReplaceAll))),
            button("×").on_press(send(Find::Close))
        ]
        .spacing(6)
        .padding(5)
        .height(HEIGHT)
        .align_y(iced::Alignment::Center)
        .into()
    }
}

impl Document {
    fn find_from(&mut self, text: &str, at: usize, back: bool) {
        let s = &mut self.search;
        s.index = 0;
        s.count = 0;
        if s.query.is_empty() {
            return;
        }
        let mut target = None;
        let mut wrap = None;
        // Count and choose the wrapped match in a single pass without
        // allocating an offset for every occurrence in a large document.
        for (i, _) in text.match_indices(&s.query) {
            s.count += 1;
            if back || wrap.is_none() {
                wrap = Some((i, s.count));
            }
            if back && i < at || !back && i >= at && target.is_none() {
                target = Some((i, s.count));
            }
        }
        let Some((from, n)) = target.or(wrap) else {
            self.editor.set_selection(Selection::None);
            return;
        };
        s.index = n;
        let to = from + s.query.len();
        if !self.folds.is_empty() {
            self.folds.clear();
            self.project(text);
        }
        self.set_position(from);
        let anchor = self.editor.cursor();
        self.set_position(to);
        self.editor.set_selection(Selection::Normal(anchor));
        self.reveal = true;
    }

    pub(super) fn find(&mut self, op: Find, text: &str) -> Option<String> {
        let range = self.range();
        match op {
            Find::Close => self.search.open = false,
            Find::Open => {
                self.search.open = true;
                if !range.is_empty() && range.len() <= 1024 && !text[range.clone()].contains('\n') {
                    self.search.query = text[range.clone()].to_owned();
                }
                self.find_from(text, range.start, false);
            }
            Find::Query(s) => {
                self.search.query = s;
                self.find_from(text, range.start, false);
            }
            Find::Replacement(s) => self.search.replacement = s,
            Find::Next(back) => {
                self.find_from(text, if back { range.start } else { range.end }, back)
            }
            Find::ReplaceAll if !self.search.query.is_empty() => {
                let next = text.replace(&self.search.query, &self.search.replacement);
                let changed = self.change(text, 0..text.len(), next);
                self.find_from(changed.as_deref().unwrap_or(text), 0, false);
                return changed;
            }
            Find::Replace
                if !self.search.query.is_empty() && text[range.clone()] == self.search.query =>
            {
                let at = range.start + self.search.replacement.len();
                let changed = self.change(text, range, self.search.replacement.clone());
                self.find_from(changed.as_deref().unwrap_or(text), at, false);
                return changed;
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!((d.search.index, d.search.count), (1, 2));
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
        assert_eq!(d.search.count, 0);
        assert_eq!(d.update(Input::Undo(false), &all, &a).unwrap(), one);
    }
}
