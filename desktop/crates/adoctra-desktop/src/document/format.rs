//! Inline AsciiDoc commands shared by the keyboard and both menus.
use super::{Analysis, Document, Edit, Selection};
use adoctra_core::TokenKind;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Bold,
    Italic,
    Code,
    Underline,
    Strike,
    Highlight,
    Superscript,
    Subscript,
    Passthrough,
    Image,
    Keyboard,
    Button,
    Menu,
    LineBreak,
    Link,
    Xref,
    Footnote,
    Attribute,
}

impl Format {
    pub(super) fn shortcut(key: &str, shift: bool) -> Option<Self> {
        Some(match (key, shift) {
            ("b" | "и", false) => Self::Bold,
            ("i" | "ш", false) => Self::Italic,
            ("e" | "у", false) => Self::Code,
            ("u" | "г", false) => Self::Underline,
            ("x" | "ч", true) => Self::Strike,
            ("k" | "л", false) => Self::Link,
            _ => return None,
        })
    }

    fn marks(self, double: bool) -> (&'static str, &'static str) {
        match (self, double) {
            (Self::Bold, false) => ("*", "*"),
            (Self::Bold, true) => ("**", "**"),
            (Self::Italic, false) => ("_", "_"),
            (Self::Italic, true) => ("__", "__"),
            (Self::Code, false) => ("`", "`"),
            (Self::Code, true) => ("``", "``"),
            (Self::Underline, false) => ("[.underline]#", "#"),
            (Self::Underline, true) => ("[.underline]##", "##"),
            (Self::Strike, false) => ("[.line-through]#", "#"),
            (Self::Strike, true) => ("[.line-through]##", "##"),
            (Self::Highlight, false) => ("#", "#"),
            (Self::Highlight, true) => ("##", "##"),
            (Self::Superscript, _) => ("^", "^"),
            (Self::Subscript, _) => ("~", "~"),
            (Self::Passthrough, false) => ("+", "+"),
            (Self::Passthrough, true) => ("++", "++"),
            _ => {
                unreachable!("macros use templates")
            }
        }
    }
}

// Called in ascending line order. While parsing, scan intervening fences
// only once, using the edited source rather than stale token positions.
pub(super) fn protected<'a>(
    text: &'a str,
    starts: &'a [usize],
    analysis: &'a Analysis,
    current: bool,
) -> impl FnMut(usize) -> bool + 'a {
    let mut fence = None;
    let mut scanned = 0;
    move |line| {
        // Empty rows have no paint runs, even inside a listing.
        if current
            && text
                .as_bytes()
                .get(starts[line])
                .is_some_and(|&b| b != b'\n')
        {
            let runs = &analysis.runs;
            let at = runs.partition_point(|r| r.line < line);
            return runs[at..].iter().take_while(|r| r.line == line).any(|r| {
                matches!(
                    r.kind,
                    TokenKind::ListingText
                        | TokenKind::LiteralText
                        | TokenKind::PassthroughText
                        | TokenKind::StemText
                        | TokenKind::ListingDelimiter
                        | TokenKind::LiteralDelimiter
                        | TokenKind::PassthroughDelimiter
                        | TokenKind::StemDelimiter
                        | TokenKind::Comment
                        | TokenKind::Inactive
                )
            });
        }
        let end = starts.get(line + 1).copied().unwrap_or(text.len());
        let mut closing = false;
        for s in text[scanned..end].split_terminator('\n').map(str::trim_end) {
            closing = fence == Some(s);
            if closing {
                fence = None;
            } else if fence.is_none()
                && s.len() >= 4
                && s.starts_with(['-', '.', '+', '/'])
                && s.bytes().all(|b| b == s.as_bytes()[0])
            {
                fence = Some(s);
            }
        }
        scanned = end;
        fence.is_some() || closing
    }
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

struct Replacement {
    range: Range<usize>,
    value: String,
    selection: Range<usize>,
}

impl Format {
    pub(super) fn template(self, english: bool) -> (String, Range<usize>) {
        let edit = self
            .replacement("", 0..0, english)
            .expect("empty inline template");
        (edit.value, edit.selection)
    }

    fn replacement(
        self,
        text: &str,
        mut range: Range<usize>,
        english: bool,
    ) -> Option<Replacement> {
        let selected = &text[range.clone()];
        if !selected.is_empty() {
            let trimmed = selected.trim();
            if trimmed.is_empty() {
                return None;
            }
            range.start += selected.len() - selected.trim_start().len();
            range.end = range.start + trimmed.len();
        }
        let selected = &text[range.clone()];
        if selected.contains('\n') {
            return None;
        }
        let start = range.start;
        let local = |ru, en| if english { en } else { ru };
        let field = |prefix: &str, value: &str, suffix: &str| {
            let at = start + prefix.len();
            Some(Replacement {
                range: range.clone(),
                value: format!("{prefix}{value}{suffix}"),
                selection: at..at + value.len(),
            })
        };
        let label = |default: &str| {
            if selected.is_empty() {
                default.to_owned()
            } else {
                selected.replace(']', "\\]")
            }
        };
        match self {
            Self::Link => {
                return field(
                    "",
                    "https://example.com",
                    &format!("[{}]", label(local("текст ссылки", "link text"))),
                );
            }
            Self::Image => {
                return field(
                    "image:",
                    "image.png",
                    &format!("[{}]", label(local("описание", "alt text"))),
                );
            }
            Self::Xref => {
                return field(
                    "<<",
                    "id",
                    &if selected.is_empty() {
                        ">>".to_owned()
                    } else {
                        format!(",{selected}>>")
                    },
                );
            }
            Self::Attribute => {
                return field(
                    "{",
                    if selected.is_empty() {
                        "attribute"
                    } else {
                        selected
                    },
                    "}",
                );
            }
            Self::Footnote => {
                return field(
                    "footnote:[",
                    &label(local("текст сноски", "note text")),
                    "]",
                );
            }
            Self::Keyboard => return field("kbd:[", &label("Ctrl+C"), "]"),
            Self::Button => return field("btn:[", &label("OK"), "]"),
            Self::Menu => {
                return field(
                    "menu:",
                    local("Файл", "File"),
                    &format!("[{}]", label(local("Сохранить", "Save"))),
                );
            }
            Self::LineBreak => {
                let value = format!("{selected} +\n");
                let end = start + value.len();
                return Some(Replacement {
                    range,
                    value,
                    selection: end..end,
                });
            }
            _ => {}
        }
        let before = &text[..start];
        let after = &text[range.end..];
        for double in [true, false] {
            let (left, right) = self.marks(double);
            if before.ends_with(left) && after.starts_with(right) {
                let at = start - left.len();
                return Some(Replacement {
                    range: at..range.end + right.len(),
                    value: selected.into(),
                    selection: at..at + selected.len(),
                });
            }
            if let Some(inner) = selected
                .strip_prefix(left)
                .and_then(|s| s.strip_suffix(right))
                && !inner.starts_with(char::is_whitespace)
                && !inner.ends_with(char::is_whitespace)
                && !inner.contains(right)
            {
                return Some(Replacement {
                    range,
                    value: inner.into(),
                    selection: start..start + inner.len(),
                });
            }
        }
        let double = before.ends_with(word)
            || after.starts_with(word)
            || before.ends_with([':', ';', '}', '"']);
        let (left, right) = self.marks(double);
        let at = start + left.len();
        Some(Replacement {
            range,
            value: format!("{left}{selected}{right}"),
            selection: at..at + selected.len(),
        })
    }
}

impl Document {
    pub(super) fn select_bytes(&mut self, anchor: usize, head: usize) {
        self.set_position(anchor);
        let cursor = self.editor.cursor();
        self.set_position(head);
        if anchor != head {
            self.editor.set_selection(Selection::Normal(cursor));
        }
    }

    pub(super) fn format(
        &mut self,
        text: &str,
        analysis: &Analysis,
        cmd: Format,
    ) -> Option<String> {
        let range = self.range();
        let backward = !range.is_empty() && self.byte(self.editor.cursor()) == range.start;
        let edit = cmd.replacement(text, range, self.english_templates)?;
        let line = self.starts.partition_point(|&s| s <= edit.range.start) - 1;
        if protected(text, &self.starts, analysis, self.current)(line) {
            return None;
        }
        let result = self.change(text, edit.range, edit.value)?;
        let s = edit.selection;
        if backward {
            self.select_bytes(s.end, s.start);
        } else {
            self.select_bytes(s.start, s.end);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::analyze, document::Input};

    #[test]
    fn inline_commands_render_and_toggle_with_a_backward_selection() {
        let src = "Привет мир!";
        let start = "Привет ".len();
        let end = src.len() - 1;
        let a = analyze(src);
        for (cmd, wrap, html) in [
            (Format::Highlight, "#мир#", "<mark>мир</mark>"),
            (Format::Superscript, "^мир^", "<sup>мир</sup>"),
            (Format::Subscript, "~мир~", "<sub>мир</sub>"),
            (Format::Bold, "*мир*", "<strong>мир</strong>"),
            (Format::Italic, "_мир_", "<em>мир</em>"),
            (Format::Code, "`мир`", "<code>мир</code>"),
            (
                Format::Underline,
                "[.underline]#мир#",
                "class=\"underline\"",
            ),
            (
                Format::Strike,
                "[.line-through]#мир#",
                "class=\"line-through\"",
            ),
        ] {
            let mut d = Document::new(src);
            d.parsed();
            d.select_bytes(end, start);
            let result = d.update(Input::Format(cmd), src, &a).unwrap();
            assert_eq!(result, format!("Привет {wrap}!"));
            let body = analyze(&result).body;
            assert!(body.contains(html), "{body}");
            assert_eq!(&result[d.range()], "мир");
            assert_eq!(d.byte(d.editor.cursor()), d.range().start);
            assert_eq!(d.update(Input::Format(cmd), &result, &a).unwrap(), src);
            assert_eq!(d.range(), start..end);
            assert_eq!(d.update(Input::Undo(false), src, &a).unwrap(), result);
        }
    }

    #[test]
    fn intraword_marks_and_whitespace() {
        let src = "настройка";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.select_bytes("на".len(), "настрой".len());
        let next = d.update(Input::Format(Format::Bold), src, &a).unwrap();
        assert_eq!(next, "на**строй**ка");
        assert!(analyze(&next).body.contains("на<strong>строй</strong>ка"));
        assert_eq!(
            d.update(Input::Format(Format::Bold), &next, &a).unwrap(),
            src
        );
        let edit = Format::Italic
            .replacement(" текст ", 0.." текст ".len(), false)
            .unwrap();
        assert_eq!(edit.value, "_текст_");
        assert_eq!(edit.range, 1..11);
        assert_eq!(
            Format::Bold.replacement("*ok*", 0..4, false).unwrap().value,
            "ok"
        );
    }

    #[test]
    fn placeholders_have_a_caret_or_a_replaceable_url() {
        let a = analyze("");
        let mut d = Document::new("");
        let s = d.update(Input::Format(Format::Italic), "", &a).unwrap();
        assert_eq!(d.range(), 1..1);
        assert_eq!(
            d.update(Input::Type("пример".into()), &s, &a).unwrap(),
            "_пример_"
        );
        let s = "сайт";
        let mut d = Document::new(s);
        d.select_bytes(0, s.len());
        let link = d.update(Input::Format(Format::Link), s, &a).unwrap();
        assert_eq!(&link[d.range()], "https://example.com");
        assert_eq!(
            d.update(Input::Insert("https://example.org".into()), &link, &a)
                .unwrap(),
            "https://example.org[сайт]"
        );
    }

    #[test]
    fn empty_code_rows_have_no_paint_runs() {
        let src = "----\n\n----";
        let mut d = Document::new(src);
        d.parsed();
        d.set_position(5);
        assert!(
            d.update(Input::Format(Format::Bold), src, &analyze(src))
                .is_none()
        );
    }

    #[test]
    fn leave_code_and_multiline_selections_untouched() {
        let src = "----\ncode\n----\n\nnext";
        let a = analyze(src);
        for current in [false, true] {
            let mut d = Document::new(src);
            d.current = current;
            for r in [5..9, 0..4, 5..src.len()] {
                d.select_bytes(r.start, r.end);
                assert!(d.update(Input::Format(Format::Bold), src, &a).is_none());
                assert_eq!(d.range(), r);
            }
        }
    }
}
