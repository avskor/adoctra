//! A request belongs to one occurrence. A late reply cannot reopen a closed
//! popup or replace another occurrence of the same word.
use super::{Analysis, Document};
use crate::{Message, spelling::Checker};
use iced::{Rectangle, Task};
use std::{ops::Range, sync::Arc};

pub(super) struct Popup {
    pub request: Arc<()>,
    range: Range<usize>,
    word: String,
    pub project: bool,
    pub occurrences: usize,
    pub all: bool,
    pub area: Rectangle,
    pub selected: usize,
    pub words: Option<Vec<String>>,
}

impl Document {
    pub fn take_word(&mut self, request: &Arc<()>, text: &str) -> Option<String> {
        let menu = self.correction.as_ref()?;
        if !self.current
            || !Arc::ptr_eq(&menu.request, request)
            || text.get(menu.range.clone())? != menu.word
        {
            return None;
        }
        self.correction.take().map(|m| m.word)
    }
    pub fn close_correction(&mut self) {
        self.correction = None;
    }

    pub fn suggest(
        &mut self,
        index: usize,
        area: Rectangle,
        text: &str,
        analysis: &Analysis,
        checker: &Checker,
    ) -> Task<Message> {
        if !self.current || self.search.open || self.formula.is_some() || self.picker.is_some() {
            return Task::none();
        }
        let Some(mark) = analysis.marks.get(index).filter(|m| m.spelling) else {
            return Task::none();
        };
        let Some(word) = text.get(mark.bytes.clone()) else {
            return Task::none();
        };
        self.finish_typing();
        self.completion = None;
        self.slash = None;
        let request = Arc::new(());
        let word = word.to_owned();
        self.correction = Some(Popup {
            request: request.clone(),
            range: mark.bytes.clone(),
            word: word.clone(),
            occurrences: analysis
                .marks
                .iter()
                .filter(|m| m.spelling && text.get(m.bytes.clone()) == Some(&word))
                .count(),
            all: false,
            project: checker.terms.project.is_some(),
            area,
            selected: 0,
            words: None,
        });
        let checker = checker.clone();
        Task::perform(
            blocking::unblock(move || checker.suggestions(&word)),
            move |words| Message::Suggestions(request.clone(), words),
        )
    }

    pub fn suggestions(&mut self, request: Arc<()>, words: Vec<String>) {
        if let Some(menu) = self.correction.as_mut()
            && Arc::ptr_eq(&menu.request, &request)
        {
            menu.words = Some(words);
        }
    }

    pub(super) fn step_correction(&mut self, back: bool) {
        if let Some(menu) = self.correction.as_mut()
            && let Some(words) = &menu.words
            && !words.is_empty()
        {
            let count = words.len();
            menu.selected = (menu.selected + if back { count - 1 } else { 1 }) % count;
        }
    }

    pub(super) fn apply_correction(
        &mut self,
        text: &str,
        analysis: &Analysis,
        index: Option<usize>,
    ) -> Option<String> {
        let menu = self.correction.take()?;
        if !self.current || text.get(menu.range.clone())? != menu.word {
            return None;
        }
        let value = menu.words?.get(index.unwrap_or(menu.selected))?.clone();
        if !menu.all {
            return self.change(text, menu.range, value);
        }
        let mut next = String::with_capacity(text.len());
        let mut from = 0;
        let mut selected = None;
        let mut count = 0;
        for mark in analysis
            .marks
            .iter()
            .filter(|m| m.spelling && text.get(m.bytes.clone()) == Some(&menu.word))
        {
            next.push_str(text.get(from..mark.bytes.start)?);
            if mark.bytes == menu.range {
                selected = Some(next.len());
            }
            next.push_str(&value);
            from = mark.bytes.end;
            count += 1;
        }
        let start = selected?;
        if count != menu.occurrences {
            return None;
        }
        next.push_str(&text[from..]);
        let result = self.change(text, 0..text.len(), next)?;
        self.select_bytes(start, start + value.len());
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::analyze,
        document::{Action, Input, Motion},
        spelling::Config,
    };
    use std::fs;

    const TEXT: &str = "ошибкаа *ошибкаа*";

    fn source() -> (Document, Analysis, Checker) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ru.dic");
        fs::write(&path, "1\nошибка\n").unwrap();
        fs::write(path.with_extension("aff"), "SET UTF-8\nTRY ошибка\n").unwrap();
        let mut config = Config::default();
        config.add(path).unwrap();
        let checker = Checker::new(config);
        let mut analysis = analyze(TEXT);
        checker.check(TEXT, &mut analysis);
        let mut doc = Document::new(TEXT);
        doc.parsed();
        (doc, analysis, checker)
    }

    fn open(doc: &mut Document, a: &Analysis, checker: &Checker, index: usize) -> Arc<()> {
        let _ = doc.suggest(index, Rectangle::default(), TEXT, a, checker);
        doc.correction.as_ref().unwrap().request.clone()
    }

    #[test]
    fn correct_all_changes_only_marked_occurrences_in_one_undo() {
        let (_, _, checker) = source();
        let text = "ошибкаа *ошибкаа* `ошибкаа` https://example.com/ошибкаа Ошибкаа";
        let mut a = analyze(text);
        checker.check(text, &mut a);
        let mut doc = Document::new(text);
        doc.parsed();
        let _ = doc.suggest(1, Rectangle::default(), text, &a, &checker);
        let popup = doc.correction.as_ref().unwrap();
        assert_eq!(popup.occurrences, 2);
        let request = popup.request.clone();
        doc.suggestions(request.clone(), vec!["ошибка".into()]);
        let _ = doc.update(Input::CorrectAll(request, true), text, &a);
        let next = doc.update(Input::Choose(0), text, &a).unwrap();
        assert_eq!(
            next,
            "ошибка *ошибка* `ошибкаа` https://example.com/ошибкаа Ошибкаа"
        );
        assert_eq!(doc.update(Input::Undo(false), &next, &a).unwrap(), text);
    }
    #[test]
    fn term_selection_requires_current_word_and_is_consumed_once() {
        let (mut doc, a, checker) = source();
        let stale = open(&mut doc, &a, &checker, 1);
        let id = open(&mut doc, &a, &checker, 1);
        assert!(doc.take_word(&stale, TEXT).is_none());
        assert!(doc.take_word(&id, "другой").is_none());
        assert_eq!(doc.take_word(&id, TEXT).as_deref(), Some("ошибкаа"));
        assert!(doc.take_word(&id, TEXT).is_none());
    }
    #[test]
    fn correction_changes_only_the_clicked_occurrence_and_undo_restores_it() {
        let (mut doc, a, checker) = source();
        let request = open(&mut doc, &a, &checker, 1);
        let words = checker.suggestions("ошибкаа");
        let index = words.iter().position(|v| v == "ошибка").unwrap();
        doc.suggestions(request, words);
        let edited = doc.update(Input::Choose(index), TEXT, &a).unwrap();
        assert_eq!(edited, "ошибкаа *ошибка*");
        assert!(doc.correction.is_none());
        assert_eq!(doc.update(Input::Undo(false), &edited, &a).unwrap(), TEXT);
    }

    #[test]
    fn newer_click_and_escape_invalidate_pending_results() {
        let (mut doc, a, checker) = source();
        let first = open(&mut doc, &a, &checker, 0);
        let next = open(&mut doc, &a, &checker, 1);
        doc.suggestions(first, vec!["ignored".into()]);
        assert!(doc.correction.as_ref().unwrap().words.is_none());
        assert!(
            doc.update(Input::Action(Action::Escape), TEXT, &a)
                .is_none()
        );
        doc.suggestions(next, vec!["ignored".into()]);
        assert!(doc.correction.is_none());
        assert!(doc.undo.is_empty());
    }

    #[test]
    fn keyboard_choice_and_empty_list_do_not_insert_a_newline() {
        let (mut doc, a, checker) = source();
        let request = open(&mut doc, &a, &checker, 0);
        doc.suggestions(request, vec![]);
        assert!(doc.update(Input::Enter, TEXT, &a).is_none());
        let request = open(&mut doc, &a, &checker, 0);
        doc.suggestions(request, vec!["ошибки".into(), "ошибка".into()]);
        doc.update(Input::Move(Motion::Down, false), TEXT, &a);
        assert_eq!(
            doc.update(Input::Enter, TEXT, &a).unwrap(),
            "ошибка *ошибкаа*"
        );
    }
}
