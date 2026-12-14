//! Source operations that must work even before background analysis finishes.
use super::{Document, lists::Item};
use adoctra_core::editor_view::block_terminator;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy)]
pub(crate) struct SelectionCounts {
    start: usize,
    end: usize,
    pub lines: usize,
    pub words: usize,
    pub characters: usize,
}

// Compound blocks can contain other delimiters. In verbatim blocks and
// tables only the exact closing line matters.
#[derive(Default)]
struct Blocks(Vec<String>);

impl Blocks {
    fn accepts(&self, line: &str) -> bool {
        self.0
            .last()
            .is_none_or(|end| end != line && (end == "--" || end.starts_with(['=', '*', '_'])))
    }

    fn protected(&mut self, line: &str) -> bool {
        let line = line.trim_end();
        if self.0.last().is_some_and(|end| end == line) {
            self.0.pop();
            return true;
        }
        if self.accepts(line)
            && let Some(end) = block_terminator(line)
        {
            self.0.push(end);
        }
        !self.0.is_empty()
    }
}

pub(super) fn closing(text: &str, start: usize, at: usize) -> Option<(&'static str, String)> {
    let tail = &text[at..];
    if !tail.is_empty() && !tail.starts_with('\n') && !tail.starts_with("\r\n") {
        return None;
    }
    let line = text[start..at].trim_end();
    let end = block_terminator(line)?;
    let mut blocks = Blocks::default();
    for previous in text[..start].lines() {
        blocks.protected(previous);
    }
    if !blocks.accepts(line) || tail.lines().any(|s| s.trim_end() == end) {
        return None;
    }
    let crlf = tail.starts_with("\r\n") || (tail.is_empty() && text[..start].ends_with("\r\n"));
    Some((if crlf { "\r\n" } else { "\n" }, end))
}

impl Document {
    pub(crate) fn selection_counts(&self, text: &str) -> Option<SelectionCounts> {
        let range = self.range();
        if range.is_empty() {
            return None;
        }
        if let Some(counts) = self.counts.get()
            && (counts.start, counts.end) == (range.start, range.end)
        {
            return Some(counts);
        }
        let selected = &text[range.clone()];
        let counts = SelectionCounts {
            start: range.start,
            end: range.end,
            lines: selected.lines().count(),
            words: selected.unicode_words().count(),
            characters: selected.graphemes(true).count(),
        };
        self.counts.set(Some(counts));
        Some(counts)
    }

    pub(super) fn reformat(&mut self, text: &str, selection: bool) -> Option<String> {
        let scope = if selection {
            self.range()
        } else {
            0..text.len()
        };
        if scope.is_empty() {
            return None;
        }
        let mut blocks = Blocks::default();
        let mut edits = Vec::new();
        for (&start, line) in self.starts.iter().zip(text.lines()) {
            if start >= scope.end {
                break;
            }
            if blocks.protected(line)
                || start + line.len() <= scope.start
                || line.starts_with([' ', '\t', '[', ':', '/'])
                || line.contains("::")
            {
                continue;
            }
            let body = line.trim_end_matches([' ', '\t']);
            if body.bytes().all(|b| matches!(b, b'=' | b'*' | b'.' | b'-')) {
                continue;
            }
            let level = body.bytes().take_while(|&b| b == b'=').count();
            let marker = if (1..=6).contains(&level) {
                level
            } else {
                Item::parse(body).map_or(0, |item| item.marker.len())
            };
            if marker > 0 {
                let content = body[marker..].trim_start_matches([' ', '\t']);
                let gap = start + marker..start + body.len() - content.len();
                if gap.start >= scope.start
                    && gap.end <= scope.end
                    && !gap.is_empty()
                    && !content.is_empty()
                    && &text[gap.clone()] != " "
                {
                    edits.push((gap, " ".to_owned()));
                }
            }
            let trailing = start + body.len()..start + line.len();
            if !trailing.is_empty() && trailing.start >= scope.start && trailing.end <= scope.end {
                edits.push((trailing, String::new()));
            }
        }
        self.apply_prefixes(text, edits)
    }
}

#[cfg(test)]
mod tests {
    use super::closing;
    use crate::document::{Analysis, Document, Input};

    #[test]
    fn enter_closes_at_the_correct_depth_and_undo_removes_both_lines() {
        let a = Analysis::default();
        for (src, end, newline) in [
            ("[source,rust]\n----", "----", "\n"),
            ("====\n.....", ".....", "\n"),
            ("|===", "|===", "\n"),
            ("--", "--", "\n"),
            ("[listing]\r\n```rust", "```", "\r\n"),
        ] {
            let mut d = Document::new(src);
            d.set_position(src.len());
            let next = d.update(Input::Enter, src, &a).unwrap();
            assert_eq!(next, format!("{src}{newline}{newline}{end}"));
            assert_eq!(d.range().start, src.len() + newline.len());
            assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), src);
        }
    }

    #[test]
    fn enter_skips_existing_closers_and_literal_content() {
        for src in [
            "----\nx\n----",
            "----\n====",
            "|===\n----",
            "////\n....",
            " ---",
            "***",
        ] {
            assert!(closing(src, src.rfind('\n').map_or(0, |i| i + 1), src.len()).is_none());
        }
        assert!(closing("----\nx\n----", 0, 4).is_none());
        assert!(closing("----tail", 0, 4).is_none());
    }

    #[test]
    fn formatting_is_idempotent_and_preserves_verbatim_content() {
        let a = Analysis::default();
        let protected = "[source,rust]\r\n----\r\n==   x  \r\n----\r\n|===\r\n|a  \r\n|===\r\n  indented  \r\n// comment  \r\n:attr: x  \r\n* ";
        let src = format!("==   Раздел  \r\n*\t [x] текст +  \r\n{protected}");
        let mut d = Document::new(&src);
        d.set_position("==   Раз".len());
        let next = d
            .update(Input::Reformat { selection: false }, &src, &a)
            .unwrap();
        assert_eq!(next, format!("== Раздел\r\n* [x] текст +\r\n{protected}"));
        assert_eq!(d.range().start, "== Раз".len());
        assert!(
            d.update(Input::Reformat { selection: false }, &next, &a)
                .is_none()
        );
        assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), src);
    }

    #[test]
    fn format_only_inside_a_backwards_selection() {
        let src = "==   до  \n**   слово  \nза  ";
        let mut d = Document::new(src);
        let a = Analysis::default();
        assert!(
            d.update(Input::Reformat { selection: true }, src, &a)
                .is_none()
        );
        d.select_bytes(src.find("  \nза").unwrap(), src.find("до").unwrap());
        let next = d
            .update(Input::Reformat { selection: true }, src, &a)
            .unwrap();
        assert_eq!(next, "==   до\n** слово  \nза  ");
        assert_eq!(&next[d.range()], "до\n** слово");
        assert_eq!(d.position().0, 1);
    }

    #[test]
    fn selection_counts_graphemes_and_invalidates_after_same_length_edit() {
        let src = "Я\r\n👩‍💻\r\n";
        let mut d = Document::new(src);
        assert!(d.selection_counts(src).is_none());
        d.select_bytes(src.len(), 0);
        let counts = d.selection_counts(src).unwrap();
        assert_eq!((counts.lines, counts.words, counts.characters), (2, 1, 4));
        let next = d.change(src, 0..2, "..".into()).unwrap();
        d.select_bytes(0, next.len());
        assert_eq!(d.selection_counts(&next).unwrap().words, 0);
    }
}
