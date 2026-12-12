//! Commands that address whole source lines, independently of visual wrapping.
use super::{Analysis, Document, Edit, format::protected, lists::Item};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Heading(u8),
    Bullets,
    Ordered,
    Tasks,
    Source,
    Quote,
    Note,
    Warning,
}

impl Block {
    // Existing prefix length, replacement, and whether the style is already set.
    fn prefix(self, line: &str) -> (usize, String, bool) {
        if let Self::Heading(level) = self {
            let equals = line.bytes().take_while(|&b| b == b'=').count();
            let rest = &line[equals..];
            let old = if (1..=6).contains(&equals) && rest.starts_with([' ', '\t']) {
                line.len() - rest.trim_start_matches([' ', '\t']).len()
            } else {
                0
            };
            let count = usize::from(level) + 1;
            return (
                old,
                format!("{} ", "=".repeat(count)),
                old > 0 && equals == count,
            );
        }
        let item = Item::parse(line);
        let depth = item.as_ref().map_or(1, |i| i.marker.len());
        let mark = if self == Self::Ordered { "." } else { "*" };
        let mut new = format!("{} ", mark.repeat(depth));
        if self == Self::Tasks {
            new.push_str("[ ] ");
        }
        let Some(item) = item else {
            return (0, new, false);
        };
        let same = if item.checkbox {
            self == Self::Tasks
        } else if item.marker.starts_with('.') {
            self == Self::Ordered
        } else {
            self == Self::Bullets
        };
        (item.prefix, new, same)
    }
}

pub(super) fn padding(text: &str, target: &Range<usize>) -> (&'static str, &'static str) {
    let before = &text[..target.start];
    let after = &text[target.end..];
    let lead = if before.is_empty() || before.ends_with("\n\n") {
        ""
    } else if before.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let tail = if after.len() > 1 && !after.starts_with("\n\n") {
        "\n"
    } else {
        ""
    };
    (lead, tail)
}

impl Document {
    pub(super) fn block_target(&self, text: &str, slash: bool) -> Range<usize> {
        let line = self.line();
        let start = self.starts[line];
        let end = self.starts.get(line + 1).map_or(text.len(), |i| i - 1);
        if slash || text[start..end].trim().is_empty() {
            start..end
        } else {
            end..end
        }
    }

    pub(super) fn apply_prefixes(
        &mut self,
        text: &str,
        edits: Vec<(Range<usize>, String)>,
    ) -> Option<String> {
        let range = self.range();
        // A single history entry for the selection. Map both endpoints
        // through marker replacements, keeping the active end of a drag.
        let start = edits.first()?.0.start;
        let mut prev = start;
        let mut replacement = String::new();
        let mut anchor = range.start;
        let mut head = range.end;
        for (old, new) in edits {
            replacement.push_str(&text[prev..old.start]);
            replacement.push_str(&new);
            for (pos, mapped) in [(range.start, &mut anchor), (range.end, &mut head)] {
                if pos >= old.start {
                    *mapped = start + replacement.len() + pos.saturating_sub(old.end);
                }
            }
            prev = old.end;
        }
        if self.byte(self.editor.cursor()) == range.start {
            std::mem::swap(&mut anchor, &mut head);
        }
        let result = self.change(text, start..prev, replacement)?;
        self.select_bytes(anchor, head);
        Some(result)
    }

    pub(super) fn block(
        &mut self,
        text: &str,
        analysis: &Analysis,
        cmd: Block,
        template: bool,
    ) -> Option<String> {
        let selection = self.range();
        let first = self.starts.partition_point(|&s| s <= selection.start) - 1;
        // A selection ending at column zero excludes that last line.
        let last = self
            .starts
            .partition_point(|&s| s < selection.end)
            .saturating_sub(1)
            .max(first);
        let bounds =
            |i: usize| self.starts[i]..self.starts.get(i + 1).map_or(text.len(), |s| s - 1);
        let protected_lines =
            || (first..=last).any(protected(text, &self.starts, analysis, self.current));
        let wrapper = match cmd {
            Block::Source => Some(("[source]", "----")),
            Block::Quote => Some(("[quote]", "____")),
            Block::Note => Some(("[NOTE]", "====")),
            Block::Warning => Some(("[WARNING]", "====")),
            _ => None,
        };
        if let Some((attribute, fence)) = wrapper {
            let range = bounds(first).start..bounds(last).end;
            let body = if template { "" } else { &text[range.clone()] };
            let opening = format!("{attribute}\n{fence}\n");
            let closing = format!("\n{fence}");
            let before = &text[..range.start];
            let after = &text[range.end..];
            if body.lines().any(|s| s.trim_end() == fence) {
                return None;
            }
            let (target, value, at) = if !template
                && before
                    .strip_suffix(&opening)
                    .is_some_and(|s| s.is_empty() || s.ends_with('\n'))
                && after
                    .strip_prefix(&closing)
                    .is_some_and(|s| s.is_empty() || s.starts_with('\n'))
            {
                // A source block protects its own body. Other delimiters
                // inside a listing are literal source, not a removable block.
                if cmd != Block::Source && protected_lines() {
                    return None;
                }
                let at = range.start - opening.len();
                (at..range.end + closing.len(), body.to_owned(), at)
            } else {
                if protected_lines() {
                    return None;
                }
                let (pad_before, pad_after) = padding(text, &range);
                let at = range.start + pad_before.len() + opening.len();
                (
                    range,
                    format!("{pad_before}{opening}{body}{closing}{pad_after}"),
                    at,
                )
            };
            let backward = self.byte(self.editor.cursor()) == selection.start;
            let result = self.change(text, target, value)?;
            if template {
                self.set_position(at);
            } else if selection.is_empty() {
                self.set_position(at + selection.start - before.len());
            } else if backward {
                self.select_bytes(at + body.len(), at);
            } else {
                self.select_bytes(at, at + body.len());
            }
            return Some(result);
        }
        if protected_lines() {
            return None;
        }
        if template {
            return self.change(text, bounds(first), cmd.prefix("").1);
        }
        let mut prefixes = Vec::new();
        for line in first..=last {
            let span = bounds(line);
            let s = &text[span.clone()];
            if first != last && s.trim().is_empty() {
                continue;
            }

            let (old, new, same) = cmd.prefix(s);
            prefixes.push((span.start..span.start + old, new, same));
        }
        let remove = prefixes.iter().all(|p| p.2);
        let edits = prefixes
            .into_iter()
            .filter_map(|(range, new, same)| {
                if remove {
                    Some((range, String::new()))
                } else if same {
                    None
                } else {
                    Some((range, new))
                }
            })
            .collect();
        self.apply_prefixes(text, edits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::analyze, document::Input};

    #[test]
    fn headings_change_level_and_toggle_at_the_caret() {
        let src = "Глава";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.set_position(src.len());
        let next = d.update(Input::Block(Block::Heading(1)), src, &a).unwrap();
        assert_eq!(next, "== Глава");
        assert_eq!(d.range().end, next.len());
        let deeper = d
            .update(Input::Block(Block::Heading(2)), &next, &a)
            .unwrap();
        assert_eq!(deeper, "=== Глава");
        assert_eq!(
            d.update(Input::Block(Block::Heading(2)), &deeper, &a)
                .unwrap(),
            src
        );
        assert_eq!(d.range().end, src.len());
    }

    #[test]
    fn list_conversion_keeps_depth_blank_lines_and_backward_selection() {
        let src = "* Один\n** [x] Два\n\nТри\nДалее";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        d.select_bytes(src.find("Далее").unwrap(), 0);
        let next = d.update(Input::Block(Block::Ordered), src, &a).unwrap();
        assert_eq!(next, ". Один\n.. Два\n\n. Три\nДалее");
        assert_eq!(d.byte(d.editor.cursor()), d.range().start);
        assert_eq!(d.range().end, next.find("Далее").unwrap());
        let plain = d.update(Input::Block(Block::Ordered), &next, &a).unwrap();
        assert_eq!(plain, "Один\nДва\n\nТри\nДалее");
        assert_eq!(d.update(Input::Undo(false), &plain, &a).unwrap(), next);
        assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), src);
    }

    #[test]
    fn task_conversion_preserves_existing_checks() {
        let src = "* [x] Готово\n.. Далее";
        let mut d = Document::new(src);
        d.select_bytes(0, src.len());
        assert_eq!(
            d.update(Input::Block(Block::Tasks), src, &analyze(src))
                .unwrap(),
            "* [x] Готово\n** [ ] Далее"
        );
    }

    #[test]
    fn wrappers_render_and_toggle_around_selected_lines() {
        let src = "Один\nДва";
        let a = analyze(src);
        for (cmd, html) in [
            (Block::Source, "<code>Один\nДва</code>"),
            (Block::Quote, "quoteblock"),
            (Block::Note, "data-type=\"note\""),
            (Block::Warning, "data-type=\"warning\""),
        ] {
            let mut d = Document::new(src);
            d.select_bytes("О".len(), src.len());
            let next = d.update(Input::Block(cmd), src, &a).unwrap();
            assert_eq!(&next[d.range()], src);
            let parsed = analyze(&next);
            assert!(parsed.body.contains(html), "{}", parsed.body);
            d.parsed();
            assert_eq!(d.update(Input::Block(cmd), &next, &parsed).unwrap(), src);
        }
    }

    #[test]
    fn code_is_separated_protected_and_undoable() {
        let src = "До\nlet n = 1;\nПосле";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.set_position(src.find('n').unwrap());
        let next = d.update(Input::Block(Block::Source), src, &a).unwrap();
        assert_eq!(next, "До\n\n[source]\n----\nlet n = 1;\n----\n\nПосле");
        assert_eq!(d.range().start, next.find('n').unwrap());
        assert!(d.update(Input::Block(Block::Bullets), &next, &a).is_none());
        assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), src);
    }
}
