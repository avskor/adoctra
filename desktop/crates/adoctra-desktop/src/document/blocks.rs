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
    Definition,
    Tip,
    Important,
    Caution,
    Listing,
    Literal,
    Verse,
    Example,
    Sidebar,
    Open,
    Collapsible,
    Pass,
    Video,
    Toc,
    AttributeEntry,
    Comment,
    Rule,
    PageBreak,
}

impl Block {
    // Prefix, replaceable field and suffix for stand-alone insertions.
    fn insertion(self, english: bool) -> Option<(&'static str, &'static str, &'static str)> {
        let local = |ru, en| if english { en } else { ru };
        match self {
            Block::Definition => Some((
                "",
                local("Термин", "Term"),
                local(":: Определение", ":: Description"),
            )),
            Block::Video => Some(("video::", "file.mp4", "[]")),
            Block::Toc => Some(("toc::[]", "", "")),
            Block::AttributeEntry => Some((":", "name", local(": значение", ": value"))),
            Block::Comment => Some(("// ", local("комментарий", "comment"), "")),
            Block::Rule => Some(("'''", "", "")),
            Block::PageBreak => Some(("<<<", "", "")),
            _ => None,
        }
    }

    fn wrapper(self, english: bool) -> Option<(&'static str, &'static str)> {
        match self {
            Block::Source => Some(("[source]", "----")),
            Block::Quote => Some(("[quote]", "____")),
            Block::Note => Some(("[NOTE]", "====")),
            Block::Warning => Some(("[WARNING]", "====")),
            Block::Tip => Some(("[TIP]", "====")),
            Block::Important => Some(("[IMPORTANT]", "====")),
            Block::Caution => Some(("[CAUTION]", "====")),
            Block::Listing => Some(("", "----")),
            Block::Literal => Some(("", "....")),
            Block::Verse => Some(("[verse]", "____")),
            Block::Example => Some(("", "====")),
            Block::Sidebar => Some(("", "****")),
            Block::Open => Some(("", "--")),
            Block::Collapsible => Some((
                if english {
                    ".Details\n[%collapsible]"
                } else {
                    ".Подробности\n[%collapsible]"
                },
                "====",
            )),
            Block::Pass => Some(("", "++++")),
            _ => None,
        }
    }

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
        debug_assert!(matches!(self, Self::Bullets | Self::Ordered | Self::Tasks));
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
        if let Some((prefix, field, suffix)) = cmd.insertion(self.english_templates) {
            if protected_lines() {
                return None;
            }
            let target = self.block_target(text, template);
            let (lead, tail) = if matches!(cmd, Block::Comment | Block::AttributeEntry) {
                (
                    if target.is_empty() && target.start > self.starts[self.line()] {
                        "\n"
                    } else {
                        ""
                    },
                    "",
                )
            } else {
                padding(text, &target)
            };
            let at = target.start + lead.len() + prefix.len();
            let result =
                self.change(text, target, format!("{lead}{prefix}{field}{suffix}{tail}"))?;
            self.select_bytes(at, at + field.len());
            return Some(result);
        }
        if let Some((attribute, fence)) = cmd.wrapper(self.english_templates) {
            let range = bounds(first).start..bounds(last).end;
            let body = if template { "" } else { &text[range.clone()] };
            let before = &text[..range.start];
            // Match either default title even after the language changes.
            // Leave a user-written title in place when removing the wrapper.
            let attribute = if cmd == Block::Collapsible
                && !template
                && let Some(prefix) = before.strip_suffix("[%collapsible]\n====\n")
            {
                let other = cmd.wrapper(!self.english_templates)?.0;
                match prefix.lines().next_back() {
                    Some(title) if Some(title) == attribute.lines().next() => attribute,
                    Some(title) if Some(title) == other.lines().next() => other,
                    _ => "[%collapsible]",
                }
            } else {
                attribute
            };
            let opening = if attribute.is_empty() {
                format!("{fence}\n")
            } else {
                format!("{attribute}\n{fence}\n")
            };
            let closing = format!("\n{fence}");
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
                if attribute.is_empty()
                    && before[..before.len() - opening.len()]
                        .lines()
                        .next_back()
                        .is_some_and(|s| s.starts_with('[') && s.ends_with(']'))
                {
                    return None;
                }
                if !matches!(
                    cmd,
                    Block::Source | Block::Listing | Block::Literal | Block::Pass
                ) && protected_lines()
                {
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
            (Block::Example, "exampleblock"),
            (Block::Sidebar, "sidebarblock"),
            (Block::Collapsible, "<details"),
            (Block::Tip, "data-type=\"tip\""),
            (Block::Listing, "<pre"),
            (Block::Literal, "<pre"),
            (Block::Verse, "verseblock"),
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
    fn disclosure_titles_survive_language_switch_and_customization() {
        for (title, expected) in [("Details", "Text"), ("Custom", ".Custom\nText")] {
            let src = format!(".{title}\n[%collapsible]\n====\nText\n====");
            let mut d = Document::new(&src);
            d.set_position(src.find("Text").unwrap());
            let next = d
                .update(Input::Block(Block::Collapsible), &src, &analyze(&src))
                .unwrap();
            assert_eq!(next, expected);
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
