use super::*;

#[derive(Clone, Copy, Debug)]
pub enum Lines {
    Up,
    Down,
    Duplicate,
}

impl Document {
    pub(super) fn lines(&mut self, text: &str, op: Lines) -> Option<String> {
        let selection = self.range();
        let backward = self.byte(self.editor.cursor()) == selection.start;
        let first = self.starts.partition_point(|&s| s <= selection.start) - 1;
        // A selection ending at column zero excludes the following line.
        let last = self
            .starts
            .partition_point(|&s| s < selection.end)
            .saturating_sub(1)
            .max(first);
        let end = |i: usize| {
            self.starts.get(i + 1).map_or(text.len(), |s| {
                let at = s - 1;
                at - usize::from(text[..at].ends_with('\r'))
            })
        };
        let start = self.starts[first];
        let stop = end(last);
        let block = &text[start..stop];
        let (range, replacement, target) = match op {
            Lines::Up => {
                let prev = first.checked_sub(1)?;
                let a = self.starts[prev];
                let b = end(prev);
                (
                    a..stop,
                    format!("{block}{}{}", &text[b..start], &text[a..b]),
                    a,
                )
            }
            Lines::Down => {
                let next = *self.starts.get(last + 1)?;
                if next == text.len() {
                    return None;
                }
                let b = end(last + 1);
                (
                    start..b,
                    format!("{}{}{block}", &text[next..b], &text[stop..next]),
                    start + b - stop,
                )
            }
            Lines::Duplicate => {
                let sep = if let Some(&next) = self.starts.get(last + 1) {
                    &text[stop..next]
                } else if last > 0 {
                    &text[end(last - 1)..self.starts[last]]
                } else {
                    "\n"
                };
                (stop..stop, format!("{sep}{block}"), stop + sep.len())
            }
        };
        let result = self.change(text, range, replacement);
        let a = target + (selection.start - start);
        let b = if selection.end > stop {
            self.starts
                .iter()
                .copied()
                .find(|&s| s > target + block.len())
                .unwrap_or_else(|| result.as_deref().unwrap_or(text).len())
        } else {
            target + (selection.end - start)
        };
        if backward {
            self.select_bytes(b, a);
        } else {
            self.select_bytes(a, b);
        }
        self.reveal = true;
        result
    }

    // Track only generated delimiters. Typing next to pre-existing punctuation
    // must not silently consume it.
    pub(super) fn adjust_pairs(&mut self, range: Range<usize>, len: usize) {
        self.pairs.retain_mut(|(left, right)| {
            if range.contains(left) || range.contains(right) {
                return false;
            }
            for at in [left, right] {
                if *at >= range.end {
                    *at = *at - range.len() + len;
                }
            }
            true
        });
    }

    pub(super) fn pair(&mut self, text: &str, key: &str) -> Option<Option<String>> {
        let r = self.range();
        let at = r.start;
        if r.is_empty()
            && text[at..].starts_with(key)
            && let Some(i) = self.pairs.iter().position(|&(_, end)| end == at)
            && key.chars().count() == 1
        {
            self.pairs.swap_remove(i);
            self.set_position(at + key.len());
            self.completion = None;
            return Some(None);
        }
        let close = match key {
            "(" => ")",
            "[" => "]",
            "{" => "}",
            "\"" => "\"",
            "«" => "»",
            _ => return None,
        };
        if text[..at].ends_with('\\')
            || (r.is_empty()
                && (text[at..].starts_with(char::is_alphanumeric)
                    || (key == "\"" && text[..at].ends_with(char::is_alphanumeric))))
        {
            return None;
        }
        let backward = self.byte(self.editor.cursor()) == at;
        let end = r.end + key.len();
        let insert = format!("{key}{}{close}", &text[r.clone()]);
        let result = self.change(text, r, insert)?;
        self.pairs.push((at, end));
        let start = at + key.len();
        if backward {
            self.select_bytes(end, start);
        } else {
            self.select_bytes(start, end);
        }
        Some(Some(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_selection_without_the_next_line_and_keeps_direction() {
        let s = "я\r\nаб\r\nв\r\nlast";
        let a = Analysis::default();
        let mut d = Document::new(s);
        d.select_bytes(d.starts[3], d.starts[1]);
        let moved = d.update(Input::Lines(Lines::Up), s, &a).unwrap();
        assert_eq!(moved, "аб\r\nв\r\nя\r\nlast");
        assert_eq!(&moved[d.range()], "аб\r\nв\r\n");
        assert_eq!(d.byte(d.editor.cursor()), 0);
        assert!(d.update(Input::Lines(Lines::Up), &moved, &a).is_none());
        assert_eq!(d.update(Input::Undo(false), &moved, &a).unwrap(), s);
    }

    #[test]
    fn move_and_duplicate_preserve_final_newline_and_caret() {
        for suffix in ["", "\n"] {
            let s = format!("тут\n2{suffix}");
            let a = Analysis::default();
            let mut d = Document::new(&s);
            d.set_position(2);
            let moved = d.update(Input::Lines(Lines::Down), &s, &a).unwrap();
            assert_eq!(moved, format!("2\nтут{suffix}"));
            assert_eq!(d.range(), 4..4);
            assert!(d.update(Input::Lines(Lines::Down), &moved, &a).is_none());
            let dup = d
                .update(Input::Lines(Lines::Duplicate), &moved, &a)
                .unwrap();
            assert_eq!(dup, format!("2\nтут\nтут{suffix}"));
            assert_eq!(d.range(), 11..11);
            assert_eq!(d.update(Input::Undo(false), &dup, &a).unwrap(), moved);
        }
    }

    #[test]
    fn generated_pairs_nest_skip_and_delete_together() {
        let a = Analysis::default();
        let mut d = Document::new("");
        let key = |k: &str| Input::Type(k.into());
        let s = d.update(key("«"), "", &a).unwrap();
        assert_eq!(s, "«»");
        let s = d.update(key("["), &s, &a).unwrap();
        assert_eq!(s, "«[]»");
        let s = d.update(Input::Delete(true), &s, &a).unwrap();
        assert_eq!(s, "«»");
        let s = d.update(key("текст"), &s, &a).unwrap();
        assert!(d.update(key("»"), &s, &a).is_none());
        assert_eq!(d.range().end, s.len());
        d.set_position(s.len() - 2);
        assert_eq!(d.update(key("»"), &s, &a).unwrap(), "«текст»»");
    }

    #[test]
    fn wraps_selection_but_leaves_escaped_input_and_paste_literal() {
        let a = Analysis::default();
        let mut d = Document::new("ёж");
        d.update(Input::All, "ёж", &a);
        let s = d.update(Input::Type("(".into()), "ёж", &a).unwrap();
        assert_eq!(s, "(ёж)");
        assert_eq!(&s[d.range()], "ёж");
        let mut d = Document::new("\\");
        d.set_position(1);
        let s = d.update(Input::Type("[".into()), "\\", &a).unwrap();
        assert_eq!(s, "\\[");
        assert_eq!(d.update(Input::Insert("{".into()), &s, &a).unwrap(), "\\[{");
    }

    #[test]
    fn whitespace_is_view_only_and_counts_use_unicode() {
        let s = "Ёж e\u{301}\t👩‍💻\n";
        let a = analysis::analyze(s);
        assert_eq!((a.words, a.characters), (2, 7));
        let mut d = Document::new(s);
        d.set_position(2);
        assert!(d.update(Input::Whitespace, s, &a).is_none());
        d.render(Size::new(300., 100.), &a);
        assert!(d.whitespace && d.undo.is_empty());
        assert_eq!(d.range(), 2..2);
    }
}
