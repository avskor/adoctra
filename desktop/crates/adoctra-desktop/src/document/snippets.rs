use super::{Action, Document, Input};
use std::{ops::Range, sync::Arc};

pub(super) struct Fields {
    stops: Vec<Range<usize>>,
    active: usize,
    end: usize,
}

// Keep AsciiDoc attributes such as {author} literal. Placeholders are
// independent, in source order, even when their default values coincide.
fn expand(mut body: &str, start: usize) -> (String, Fields) {
    let mut value = String::new();
    let mut stops = vec![];
    while let Some((before, rest)) = body.split_once("${") {
        let Some((field, after)) = rest.split_once('}') else {
            break;
        };
        value.push_str(before);
        let at = start + value.len();
        value.push_str(field);
        stops.push(at..at + field.len());
        body = after;
    }
    value.push_str(body);
    let end = start + value.len();
    (
        value,
        Fields {
            stops,
            active: 0,
            end,
        },
    )
}

impl Document {
    pub fn set_snippets(&mut self, snippets: Arc<Vec<(String, String)>>) {
        self.snippets = snippets;
        self.slash = None;
    }

    pub(super) fn insert_snippet(&mut self, text: &str, index: usize) -> Option<String> {
        let mut target = self.block_target(text, true);
        if text[target.clone()].ends_with('\r') {
            target.end -= 1;
        }
        let (body, fields) = expand(&self.snippets.get(index)?.1, target.start);
        let result = self.change(text, target, body)?;
        if let Some(first) = fields.stops.first() {
            self.select_bytes(first.start, first.end);
            self.fields = Some(fields);
        }
        Some(result)
    }

    pub(super) fn adjust_fields(&mut self, edit: &Range<usize>, len: usize) {
        let Some(fields) = &mut self.fields else {
            return;
        };
        let active = &mut fields.stops[fields.active];
        if edit.start < active.start || edit.end > active.end {
            self.fields = None;
            return;
        }
        active.end = active.end - edit.len() + len;
        for stop in &mut fields.stops[fields.active + 1..] {
            stop.start = stop.start - edit.len() + len;
            stop.end = stop.end - edit.len() + len;
        }
        fields.end = fields.end - edit.len() + len;
    }

    pub(super) fn field_input(&mut self, input: &Input) -> bool {
        let Some(mut fields) = self.fields.take() else {
            return false;
        };
        let current = &fields.stops[fields.active];
        let range = self.range();
        if range.start < current.start || range.end > current.end {
            return false;
        }
        match input {
            Input::Tab { outdent } => {
                self.completion = None;
                self.typed = None;
                fields.active = if *outdent {
                    fields.active.saturating_sub(1)
                } else {
                    fields.active + 1
                };
                if let Some(stop) = fields.stops.get(fields.active) {
                    self.select_bytes(stop.start, stop.end);
                    self.fields = Some(fields);
                } else {
                    self.set_position(fields.end);
                }
                self.reveal = true;
                true
            }
            Input::Action(Action::Escape) => {
                self.completion = None;
                self.set_position(range.end);
                true
            }
            Input::Undo(_) | Input::GoTo(..) | Input::Find(_) | Input::All => false,
            _ => {
                self.fields = Some(fields);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Analysis;

    #[test]
    fn tab_tracks_unicode_edits_and_exits_after_the_last_field() {
        let a = Analysis::default();
        let mut d = Document::new("");
        d.set_snippets(Arc::new(vec![(
            "note".into(),
            "== ${Тема}\n\n${текст} {author}".into(),
        )]));
        let mut s = String::new();
        for ch in "/note".chars() {
            s = d.update(Input::Type(ch.to_string()), &s, &a).unwrap();
        }
        let s = d.update(Input::Enter, &s, &a).unwrap();
        assert_eq!(s, "== Тема\n\nтекст {author}");
        assert_eq!(&s[d.range()], "Тема");
        let s = d.update(Input::Type("Ё".into()), &s, &a).unwrap();
        let s = d.update(Input::Type("ж".into()), &s, &a).unwrap();
        for (outdent, expected) in [(false, "текст"), (true, "Ёж"), (false, "текст")] {
            assert!(d.update(Input::Tab { outdent }, &s, &a).is_none());
            assert_eq!(&s[d.range()], expected);
        }
        let s = d.update(Input::Insert("A\nB".into()), &s, &a).unwrap();
        d.update(Input::Tab { outdent: false }, &s, &a);
        assert!(d.fields.is_none());
        assert_eq!(d.range().start, s.len());
    }

    #[test]
    fn escape_and_undo_end_field_navigation() {
        let a = Analysis::default();
        let mut d = Document::new("/x");
        d.set_snippets(Arc::new(vec![("x".into(), "a${}b".into())]));
        let s = d.insert_snippet("/x", 0).unwrap();
        assert_eq!(d.range(), 1..1);
        d.update(Input::Action(Action::Escape), &s, &a);
        assert!(d.fields.is_none());
        assert_eq!(d.update(Input::Undo(false), &s, &a).unwrap(), "/x");
    }
}
