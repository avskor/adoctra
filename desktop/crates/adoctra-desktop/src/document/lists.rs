//! AsciiDoc list editing, following editor-core/src/assist/lists.ts.
use super::{Analysis, Document};

pub(super) struct Item<'a> {
    pub prefix: usize,
    indent: &'a str,
    pub marker: &'a str,
    pub checkbox: bool,
    empty: bool,
}

impl<'a> Item<'a> {
    pub fn parse(line: &'a str) -> Option<Self> {
        let body = line.trim_start_matches([' ', '\t']);
        let n = match body.as_bytes().first()? {
            b'-' => 1,
            ch @ (b'*' | b'.') => body.bytes().take_while(|b| b == ch).count(),
            _ => return None,
        };
        let (marker, rest) = body.split_at(n);
        if !rest.starts_with([' ', '\t']) {
            return None;
        }
        let rest = rest.trim_start_matches([' ', '\t']);
        let task = ["[ ]", "[x]", "[*]"]
            .iter()
            .find_map(|prefix| rest.strip_prefix(prefix))
            .filter(|s| s.is_empty() || s.starts_with([' ', '\t']));
        let content = task.unwrap_or(rest).trim_start_matches([' ', '\t']);
        Some(Self {
            prefix: line.len() - content.len(),
            indent: &line[..line.len() - body.len()],
            marker,
            checkbox: task.is_some(),
            empty: task.unwrap_or(rest).trim().is_empty(),
        })
    }

    fn shift(&self, outdent: bool) -> Option<String> {
        let level = if outdent {
            self.marker.len() - 1
        } else {
            self.marker.len() + 1
        };
        (1..=5).contains(&level).then(|| {
            if self.marker == "-" {
                "**".to_owned()
            } else {
                self.marker[..1].repeat(level)
            }
        })
    }
}

fn items<'a>(
    text: &'a str,
    starts: &'a [usize],
    analysis: &'a Analysis,
    current: bool,
    lines: std::ops::RangeInclusive<usize>,
) -> impl Iterator<Item = (usize, Item<'a>)> {
    let mut protected = super::format::protected(text, starts, analysis, current);
    lines.filter_map(move |line| {
        let start = starts[line];
        let end = starts.get(line + 1).map_or(text.len(), |i| i - 1);
        let item = Item::parse(&text[start..end])?;
        if protected(line) {
            return None;
        }
        Some((start, item))
    })
}

impl Document {
    pub(super) fn enter(&mut self, text: &str, analysis: &Analysis) -> Option<String> {
        let mut range = self.range();
        let line = self.line();
        if range.is_empty()
            && let Some((ending, close)) =
                super::source::closing(text, self.starts[line], range.end)
        {
            let at = range.end + ending.len();
            let result = self.change(text, range, format!("{ending}{ending}{close}"))?;
            self.set_position(at);
            return Some(result);
        }
        let mut insert = "\n".to_owned();
        if range.is_empty()
            && (range.end == text.len() || text.as_bytes()[range.end] == b'\n')
            && let Some((start, item)) =
                items(text, &self.starts, analysis, self.current, line..=line).next()
        {
            let checkbox = if item.checkbox { "[ ] " } else { "" };
            if item.empty {
                range.start = start;
                if let Some(marker) = item.shift(true) {
                    insert = format!("{}{marker} {checkbox}", item.indent);
                }
            } else {
                insert = format!("\n{}{} {checkbox}", item.indent, item.marker);
            }
        }
        self.change(text, range, insert)
    }

    pub(super) fn tab(&mut self, text: &str, analysis: &Analysis, outdent: bool) -> Option<String> {
        let range = self.range();
        let first = self.starts.partition_point(|&s| s <= range.start) - 1;
        let last = self.starts.partition_point(|&s| s <= range.end) - 1;
        let mut found = false;
        let mut edits = Vec::new();
        for (start, item) in items(text, &self.starts, analysis, self.current, first..=last) {
            found = true;
            if let Some(marker) = item.shift(outdent) {
                let at = start + item.indent.len();
                edits.push((at..at + item.marker.len(), marker));
            }
        }
        if !found {
            return self.change(text, range, "\t".into());
        }
        self.apply_prefixes(text, edits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::analyze, document::Input};

    #[test]
    fn continue_task_then_leave_one_level_at_a_time() {
        let src = "* Один\n** [x] Два";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        d.set_position(src.len());
        let next = d.update(Input::Enter, src, &a).unwrap();
        assert_eq!(next, format!("{src}\n** [ ] "));
        assert_eq!(d.range().end, next.len());
        let top = d.update(Input::Enter, &next, &a).unwrap();
        assert_eq!(top, format!("{src}\n* [ ] "));
        d.parsed();
        let end = d.update(Input::Enter, &top, &analyze(&top)).unwrap();
        assert_eq!(end, format!("{src}\n\n"));
        assert_eq!(d.update(Input::Undo(false), &end, &a).unwrap(), top);
    }

    #[test]
    fn change_selected_markers_as_one_edit() {
        let src = "* пункт\nтекст\n. номер\n- [*] готово\n***** пять";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        d.update(Input::All, src, &a);
        let next = d.update(Input::Tab { outdent: false }, src, &a).unwrap();
        assert_eq!(next, "** пункт\nтекст\n.. номер\n** [*] готово\n***** пять");
        assert_eq!(d.range().end, next.len());
        assert_eq!(
            d.update(Input::Tab { outdent: true }, &next, &a).unwrap(),
            "* пункт\nтекст\n. номер\n* [*] готово\n**** пять"
        );
        assert_eq!(
            d.update(
                Input::Undo(false),
                "* пункт\nтекст\n. номер\n* [*] готово\n**** пять",
                &a
            )
            .unwrap(),
            next
        );
        assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), src);
    }

    #[test]
    fn code_and_comments_are_protected_even_before_analysis() {
        for fence in ["----", "....", "++++", "////"] {
            let src = format!("{fence}\n* x\n{fence}\n\n. пункт");
            let a = analyze(&src);
            for current in [false, true] {
                let mut d = Document::new(&src);
                d.current = current;
                d.set_position(8);
                assert_eq!(
                    d.update(Input::Enter, &src, &a).unwrap(),
                    src.replace("* x", "* x\n")
                );
                d = Document::new(&src);
                d.current = current;
                d.update(Input::All, &src, &a);
                assert_eq!(
                    d.update(Input::Tab { outdent: false }, &src, &a).unwrap(),
                    src.replace(". пункт", ".. пункт")
                );
            }
        }
    }

    #[test]
    fn only_enter_at_end_continues_an_item() {
        let src = ". два";
        let a = analyze(src);
        for (at, input, expected) in [
            (src.len(), Input::Enter, ". два\n. "),
            (4, Input::Enter, ". д\nва"),
            (src.len(), Input::Insert("\n".into()), ". два\n"),
        ] {
            let mut d = Document::new(src);
            d.set_position(at);
            assert_eq!(d.update(input, src, &a).unwrap(), expected);
        }
    }
}
