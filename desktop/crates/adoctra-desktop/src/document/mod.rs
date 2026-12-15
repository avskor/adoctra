//! An editable, wrapped projection of the source. Only source bytes enter
//! history and the parser. Cosmic cursors address rows in the projection.
pub mod search;
use search::{Find, Search};
mod blocks;
pub use blocks::Block;
mod completion;
mod corrections;
mod diagnostics;
mod editing;
pub use editing::{Bookmark, Lines, Swap};
mod format;
mod formula;
pub use format::Format;
mod lists;
mod resource;
mod source;
pub use resource::Resource;
mod slash;
mod snippets;
mod style;
mod table;
pub use table::Table;
mod widget;

use super::analysis::{self, Analysis};
use crate::appearance;
use cosmic_text::{
    Action, Attrs, AttrsList, Buffer, BufferLine, Color, Cursor, Edit, Editor, FontSystem,
    LineEnding, Metrics, Motion, Selection, Shaping, SwashCache,
};
use iced::Size;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug)]
pub enum Input {
    Action(Action),
    Type(String),
    Zoom(i8),
    Numbers,
    Whitespace,
    Lines(Lines),
    Bookmark(Bookmark),
    Snippet(usize),
    Jump(f32),
    GoTo(usize, usize),
    SelectMatch(Range<usize>),
    ProjectReplace(String),
    Section {
        range: Range<usize>,
        value: String,
        cursor: usize,
        swap: Option<Swap>,
    },
    Extend {
        x: i32,
        y: i32,
        pixels: f32,
    },
    Find(Find),
    Move(Motion, bool),
    All,
    Format(Format),
    Reformat {
        selection: bool,
    },
    Block(Block),
    Complete,
    Choose(usize),
    CorrectAll(std::sync::Arc<()>, bool),
    Formula,
    FormulaOption(formula::OptionChange),
    Table(Table),
    CellMenu(usize),
    TablePaste(String, bool),
    Resource(Resource, Option<String>),
    Enter,
    Tab {
        outdent: bool,
    },
    Insert(String),
    PasteImage,
    Delete(bool),
    Cut,
    Undo(bool),
    Fold(usize),
}

impl Input {
    pub fn paste(text: Option<String>) -> Self {
        match text.filter(|s| !s.is_empty()) {
            Some(s) if s.contains('\t') || (s.contains('\n') && s.contains([',', ';'])) => {
                Self::TablePaste(s, false)
            }
            Some(s) => Self::Insert(s),
            None => Self::PasteImage,
        }
    }
}

enum LineOrder {
    Swap(Swap),
    Rows { first: usize, order: Vec<usize> },
}

struct Change {
    at: usize,
    old: String,
    new: String,
    order: Option<LineOrder>,
}

pub struct Document {
    pub git: std::sync::Arc<adoctra_git::Changes>,
    pub branch: String,
    editor: Editor<'static>,
    fonts: FontSystem,
    pub source_style: crate::typography::TextStyle,
    cache: SwashCache,
    // Source byte offsets and visible row -> source line.
    starts: Vec<usize>,
    rows: Vec<usize>,
    folds: Vec<(usize, usize)>,
    undo: Vec<Change>,
    redo: Vec<Change>,
    frame: Option<crate::raster::Raster>,
    current: bool,
    hits: Vec<(usize, iced::Rectangle)>,
    pub search: Search,
    pub numbers: bool,
    pub whitespace: bool,
    counts: std::cell::Cell<Option<source::SelectionCounts>>,
    pub bookmarks: std::collections::BTreeSet<usize>,
    snippets: std::sync::Arc<Vec<(String, String)>>,
    fields: Option<snippets::Fields>,
    pairs: Vec<(usize, usize)>,
    pub english_templates: bool,
    zoom: i8,
    reveal: bool,
    formula: Option<formula::Picker>,
    picker: Option<table::Picker>,
    cell_menu: Option<usize>,
    table_notice: Option<crate::i18n::Label>,
    completion: Option<completion::Popup>,
    correction: Option<corrections::Popup>,
    slash: Option<slash::Palette>,
    typed: Option<std::time::Instant>,
}

// Glyph origins are signed and can lie outside the viewport. Clip before
// indexing pixels, even if the rectangle would cross i32::MAX.
fn clipped_axis(start: i32, extent: u32, limit: u32) -> Range<u32> {
    let end = start.saturating_add_unsigned(extent);
    start.max(0) as u32..(end.max(0) as u32).min(limit)
}

fn starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

fn buffer_line(
    text: &str,
    starts: &[usize],
    line: usize,
    face: crate::typography::Face,
) -> BufferLine {
    let end = starts.get(line + 1).map_or(text.len(), |i| i - 1);
    let s = &text[starts[line]..end];
    BufferLine::new(
        s.strip_suffix('\r').unwrap_or(s),
        LineEnding::Lf,
        AttrsList::new(&style::body(face)),
        Shaping::Advanced,
    )
}

impl Document {
    pub fn new(text: &str) -> Self {
        let starts = starts(text);
        let source_style = crate::typography::TextStyle::SOURCE;
        let mut buffer = Buffer::new_empty(source_style.metrics(0));
        buffer.lines = (0..starts.len())
            .map(|i| buffer_line(text, &starts, i, source_style.face))
            .collect();
        Self {
            git: Default::default(),
            branch: String::new(),
            editor: Editor::new(buffer),
            fonts: crate::typography::source_fonts(),
            source_style,
            cache: SwashCache::new(),
            rows: (0..starts.len()).collect(),
            starts,
            folds: vec![],
            undo: vec![],
            redo: vec![],
            frame: None,
            current: false,
            hits: vec![],
            search: Search::default(),
            numbers: false,
            whitespace: false,
            counts: Default::default(),
            bookmarks: Default::default(),
            snippets: Default::default(),
            fields: None,
            pairs: vec![],
            english_templates: false,
            zoom: 0,
            reveal: false,
            formula: None,
            picker: None,
            cell_menu: None,
            table_notice: None,
            completion: None,
            correction: None,
            slash: None,
            typed: None,
        }
    }

    /// Undo must be able to return to the exact saved revision, even if the
    /// next keypress falls within the current typing group.
    pub fn finish_typing(&mut self) {
        self.close_correction();
        self.typed = None;
    }

    pub fn restore_tools(&mut self, old: Self) {
        self.snippets = old.snippets;
        self.bookmarks = old
            .bookmarks
            .into_iter()
            .filter(|&n| n <= self.last_line())
            .collect();
    }

    pub fn last_line(&self) -> usize {
        self.starts.len() - 1
    }

    pub fn zoom(&self) -> i8 {
        self.zoom
    }

    pub fn set_source_style(&mut self, style: crate::typography::TextStyle) {
        if self.source_style == style {
            return;
        }
        self.source_style = style;
        // Reset off-screen spans too, so newly revealed rows wrap at the correct width.
        self.editor.with_buffer_mut(|b| {
            let attrs = AttrsList::new(&style::body(style.face));
            for line in &mut b.lines {
                line.set_attrs_list(attrs.clone());
            }
        });
        self.set_view(self.numbers, self.zoom);
        self.reveal = true;
    }

    pub fn set_view(&mut self, numbers: bool, zoom: i8) {
        self.numbers = numbers;
        self.zoom = zoom.clamp(-4, 16);
        let metrics = self.metrics();
        self.editor
            .with_buffer_mut(|b| b.set_metrics(&mut self.fonts, metrics));
    }

    pub fn position(&self) -> (usize, usize, u32) {
        let c = self.editor.cursor();
        let col = self
            .editor
            .with_buffer(|b| b.lines[c.line].text()[..c.index].graphemes(true).count());
        (
            self.line() + 1,
            col + 1,
            self.source_style.zoom_percent(self.zoom),
        )
    }

    pub fn gutter(&self) -> f32 {
        if self.numbers {
            crate::GUTTER + 12. + 8. * (self.starts.len().ilog10() + 1).max(3) as f32
        } else {
            crate::GUTTER
        }
    }

    fn metrics(&self) -> Metrics {
        self.source_style.metrics(self.zoom)
    }

    pub fn char_position(&self) -> (usize, usize) {
        let c = self.editor.cursor();
        (
            self.line(),
            self.editor
                .with_buffer(|b| b.lines[c.line].text()[..c.index].chars().count()),
        )
    }

    pub fn line(&self) -> usize {
        self.rows[self.editor.cursor().line]
    }
    fn byte(&self, c: Cursor) -> usize {
        self.starts[self.rows[c.line]] + c.index
    }
    pub(crate) fn range(&self) -> Range<usize> {
        let c = self.editor.cursor();
        let (a, b) = self.editor.selection_bounds().unwrap_or((c, c));
        self.byte(a)..self.byte(b)
    }

    fn set_position(&mut self, byte: usize) {
        let line = self.starts.partition_point(|&s| s <= byte) - 1;
        let row = self.rows.partition_point(|&l| l <= line) - 1;
        let index = if self.rows[row] == line {
            byte - self.starts[line]
        } else {
            0
        };
        let index = self
            .editor
            .with_buffer(|b| index.min(b.lines[row].text().len()));
        self.editor.set_selection(Selection::None);
        self.editor.set_cursor(Cursor::new(row, index));
    }

    fn project(&mut self, text: &str) {
        let mut next = 0;
        self.rows.clear();
        for &(from, to) in &self.folds {
            if from >= next {
                self.rows.extend(next..=from);
                next = to + 1;
            }
        }
        self.rows.extend(next..self.starts.len());
        self.editor.with_buffer_mut(|b| {
            b.lines = self
                .rows
                .iter()
                .map(|&line| buffer_line(text, &self.starts, line, self.source_style.face))
                .collect();
            let mut s = b.scroll();
            s.line = s.line.min(b.lines.len() - 1);
            b.set_scroll(s);
        });
    }

    fn replace(&mut self, text: &str, range: Range<usize>, insert: &str) -> String {
        self.adjust_fields(&range, insert.len());
        self.counts.set(None);
        self.adjust_pairs(range.clone(), insert.len());
        let mut result = String::with_capacity(text.len() - range.len() + insert.len());
        result.push_str(&text[..range.start]);
        result.push_str(insert);
        result.push_str(&text[range.end..]);
        let first = self.starts.partition_point(|&s| s <= range.start) - 1;
        let last = self.starts.partition_point(|&s| s <= range.end) - 1;
        let end = range.start + insert.len();
        // Shift untouched line starts without scanning the entire file.
        for start in &mut self.starts[last + 1..] {
            *start = *start - range.len() + insert.len();
        }
        self.starts.splice(
            first + 1..last + 1,
            insert.match_indices('\n').map(|(i, _)| range.start + i + 1),
        );
        let new_last = self.starts.partition_point(|&s| s <= end) - 1;
        if !self.bookmarks.is_empty() && last != new_last {
            let at_start = range.start == self.starts[first];
            self.bookmarks = self
                .bookmarks
                .iter()
                .map(|&line| {
                    if line > last {
                        line - last + new_last
                    } else if line < first {
                        line
                    } else if line == last && at_start {
                        new_last
                    } else {
                        line.min(new_last)
                    }
                })
                .collect();
        }
        // Enter with or without a list marker splits one visible row. Keep the shaped rows around
        // it, including when another section is folded. Rebuilding the whole
        // projection here would lose every heading's height for one frame.
        if range.is_empty()
            && insert.starts_with('\n')
            && new_last == first + 1
            && let Ok(row) = self.rows.binary_search(&first)
            && !self.folds.iter().any(|&(from, _)| from == first)
        {
            for (from, to) in &mut self.folds {
                if *from > first {
                    *from += 1;
                    *to += 1;
                }
            }
            for line in &mut self.rows[row + 1..] {
                *line += 1;
            }
            self.rows.insert(row + 1, first + 1);
            self.editor.with_buffer_mut(|b| {
                let head = &mut b.lines[row];
                let index = (range.start - self.starts[first]).min(head.text().len());
                let mut tail = head.split_off(index);
                if insert.len() > 1 {
                    tail = buffer_line(&result, &self.starts, new_last, self.source_style.face);
                }
                head.set_ending(LineEnding::Lf);
                for line in [head, &mut tail] {
                    if line.text().is_empty() {
                        line.set_attrs_list(AttrsList::new(&style::body(self.source_style.face)));
                    }
                }
                b.lines.insert(row + 1, tail);
            });
        } else if self.folds.is_empty() {
            self.rows.truncate(self.starts.len());
            self.rows.extend(self.rows.len()..self.starts.len());
            self.editor.with_buffer_mut(|b| {
                let mut head = buffer_line(&result, &self.starts, first, self.source_style.face);
                head.set_attrs_list(AttrsList::new(&b.lines[first].attrs_list().defaults()));
                b.lines.splice(
                    first..=last,
                    std::iter::once(head)
                        .chain((first + 1..=new_last).map(|i| {
                            buffer_line(&result, &self.starts, i, self.source_style.face)
                        })),
                );
                let mut s = b.scroll();
                s.line = s.line.min(b.lines.len() - 1);
                b.set_scroll(s);
            });
        } else {
            // Structural edits invalidate fold endpoints until the next parse.
            self.folds.retain_mut(|(from, to)| {
                if *from > last {
                    *from = *from - last + new_last;
                    *to = *to - last + new_last;
                    true
                } else {
                    *to < first
                }
            });
            self.project(&result);
        }
        self.current = false;
        self.set_position(end);
        result
    }

    fn change(&mut self, text: &str, range: Range<usize>, new: String) -> Option<String> {
        if text[range.clone()] == new {
            return None;
        }
        let result = self.replace(text, range.clone(), &new);
        self.undo.push(Change {
            at: range.start,
            order: None,
            old: text[range].to_owned(),
            new,
        });
        self.redo.clear();
        Some(result)
    }

    fn edit(&mut self, input: Input, text: &str, analysis: &Analysis) -> Option<String> {
        let last = self.typed.take();
        match input {
            Input::PasteImage => unreachable!("handled by the application"),
            Input::Find(op) => return self.find(op, text),
            Input::Snippet(_) => return None,
            Input::Bookmark(action) => {
                let line = self.line();
                let target = match action {
                    Bookmark::Toggle => {
                        if !self.bookmarks.remove(&line) {
                            self.bookmarks.insert(line);
                        }
                        return None;
                    }
                    Bookmark::Clear => {
                        self.bookmarks.clear();
                        return None;
                    }
                    Bookmark::Next => self
                        .bookmarks
                        .range(line + 1..)
                        .next()
                        .or(self.bookmarks.first()),
                    Bookmark::Previous => self
                        .bookmarks
                        .range(..line)
                        .next_back()
                        .or(self.bookmarks.last()),
                };
                return self.edit(Input::GoTo(*target?, 0), text, analysis);
            }
            Input::Lines(op) => return self.lines(text, op),
            Input::Whitespace => self.whitespace = !self.whitespace,
            Input::Type(s) => {
                if let Some(result) = self.pair(text, &s) {
                    return result;
                }
                let range = self.range();
                let join = range.is_empty() && !s.chars().any(char::is_whitespace);
                if join {
                    self.typed = Some(std::time::Instant::now());
                }
                if join
                    && last.is_some_and(|t| t.elapsed().as_millis() < 750)
                    && self
                        .undo
                        .last()
                        .is_some_and(|c| c.at + c.new.len() == range.start)
                {
                    let result = self.replace(text, range, &s);
                    self.undo.last_mut().unwrap().new.push_str(&s);
                    return Some(result);
                }
                return self.change(text, range, s);
            }
            Input::Numbers => self.numbers = !self.numbers,
            Input::Zoom(delta) => {
                self.set_view(
                    self.numbers,
                    if delta == 0 {
                        0
                    } else {
                        self.zoom.saturating_add(delta)
                    },
                );
            }
            Input::Section {
                range,
                value,
                cursor,
                swap,
            } => {
                self.fields = None;
                self.search.close();
                let result = self.change(text, range, value)?;
                if let Some(swap) = swap {
                    self.record_swap(swap);
                }
                self.set_position(cursor);
                self.reveal = true;
                return Some(result);
            }
            Input::ProjectReplace(next) => {
                let at = self.range().start;
                let changed = self.change(text, 0..text.len(), next)?;
                self.set_position(changed.floor_char_boundary(at.min(changed.len())));
                return Some(changed);
            }
            Input::SelectMatch(range) => {
                text.get(range.clone())?;
                self.search.close();
                let first = self.starts.partition_point(|&b| b <= range.start) - 1;
                let last = self.starts.partition_point(|&b| b <= range.end) - 1;
                let before = self.folds.len();
                self.folds.retain(|&(from, to)| last <= from || first > to);
                if self.folds.len() != before {
                    self.project(text);
                }
                self.select_bytes(range.start, range.end);
                self.reveal = true;
            }
            Input::GoTo(line, col) => {
                let &start = self.starts.get(line)?;
                let content = text[start..].split(['\n', '\r']).next()?;
                let byte = start
                    + content
                        .char_indices()
                        .nth(col)
                        .map_or(content.len(), |(i, _)| i);
                self.search.close();
                let before = self.folds.len();
                self.folds
                    .retain(|&(from, to)| !(from < line && line <= to));
                if before != self.folds.len() {
                    self.project(text);
                }
                self.set_position(byte);
                let row = self.editor.cursor().line;
                self.editor
                    .with_buffer_mut(|b| b.set_scroll(cosmic_text::Scroll::new(row, 0., 0.)));
                self.reveal = true;
            }
            Input::Jump(fraction) => {
                self.editor.with_buffer_mut(|b| {
                    let target = fraction.clamp(0., 1.) * b.lines.len() as f32;
                    let line = (target as usize).min(b.lines.len() - 1);
                    let height = b.metrics().line_height;
                    let total: f32 = b
                        .line_layout(&mut self.fonts, line)
                        .unwrap()
                        .iter()
                        .map(|l| l.line_height_opt.unwrap_or(height))
                        .sum();
                    b.set_scroll(cosmic_text::Scroll::new(
                        line,
                        (target - line as f32) * total,
                        0.,
                    ));
                });
            }
            Input::Extend { x, y, pixels } => {
                self.editor
                    .action(&mut self.fonts, Action::Scroll { pixels });
                self.editor.shape_as_needed(&mut self.fonts, false);
                self.editor.action(&mut self.fonts, Action::Drag { x, y });
            }
            Input::Action(action) => self.editor.action(&mut self.fonts, action),
            Input::Move(m, extend) => {
                if !extend {
                    self.editor.set_selection(Selection::None);
                } else if self.editor.selection() == Selection::None {
                    self.editor
                        .set_selection(Selection::Normal(self.editor.cursor()));
                }
                self.editor.action(&mut self.fonts, Action::Motion(m));
            }
            Input::All => {
                if !self.folds.is_empty() {
                    self.folds.clear();
                    self.project(text);
                }
                self.editor
                    .set_selection(Selection::Normal(Cursor::default()));
                self.editor
                    .action(&mut self.fonts, Action::Motion(Motion::BufferEnd));
            }
            Input::Fold(line) if self.current => {
                let pos = self.byte(self.editor.cursor());
                if let Some(i) = self.folds.iter().position(|f| f.0 == line) {
                    self.folds.remove(i);
                } else if let Some(&fold) = analysis.sections.iter().find(|f| f.0 == line) {
                    self.folds.push(fold);
                    self.folds.sort_unstable();
                } else {
                    return None;
                }
                self.project(text);
                self.set_position(pos);
            }
            Input::Fold(_) => {}
            Input::Resource(kind, path) => {
                return self.resource(text, analysis, kind, path.as_deref());
            }
            Input::Formula => return self.open_formula(text, analysis, false),
            Input::FormulaOption(_) => return None,
            Input::CellMenu(pos) => {
                self.set_position(pos);
                if self.table_bounds(text, analysis).is_some() {
                    self.cell_menu = Some(0);
                }
                return None;
            }
            Input::TablePaste(s, forced) => return self.paste_table(text, analysis, s, forced),
            Input::Table(op) => return self.table(text, analysis, op, false),
            Input::Complete | Input::Choose(_) | Input::CorrectAll(..) => return None,
            Input::Block(cmd) => return self.block(text, analysis, cmd, false),
            Input::Format(cmd) => return self.format(text, analysis, cmd),
            Input::Reformat { selection } => return self.reformat(text, selection),
            Input::Enter => return self.enter(text, analysis),
            Input::Tab { outdent } => {
                if let Some(bounds) = self.table_bounds(text, analysis) {
                    return self.cell_tab(text, analysis, bounds, outdent);
                }
                return self.tab(text, analysis, outdent);
            }
            Input::Insert(s) => {
                return self.change(
                    text,
                    self.range(),
                    s.replace("\r\n", "\n").replace('\r', "\n"),
                );
            }
            Input::Cut => return self.change(text, self.range(), String::new()),
            Input::Delete(back) => {
                let mut range = self.range();
                if range.is_empty() {
                    if back {
                        range.start = text[..range.start].grapheme_indices(true).next_back()?.0;
                        if self.pairs.contains(&(range.start, range.end)) {
                            range.end += text[range.end..].chars().next()?.len_utf8();
                        }
                    } else {
                        range.end += text[range.end..].graphemes(true).next()?.len();
                    }
                }
                return self.change(text, range, String::new());
            }
            Input::Undo(redo) => {
                let c = if redo {
                    self.redo.pop()
                } else {
                    self.undo.pop()
                }?;
                let (old, new) = if redo {
                    (&c.old, &c.new)
                } else {
                    (&c.new, &c.old)
                };
                let result = self.replace(text, c.at..c.at + old.len(), new);
                if let Some(order) = &c.order {
                    self.reorder_bookmarks(order, !redo);
                }
                if redo {
                    self.undo.push(c)
                } else {
                    self.redo.push(c)
                }
                return Some(result);
            }
        }
        None
    }

    pub fn parsed(&mut self) {
        self.current = true;
    }

    pub fn visible_position(&self) -> Option<(usize, usize)> {
        self.editor.with_buffer(|buf| {
            let mut runs = buf.layout_runs();
            let run = runs.nth(1).or_else(|| buf.layout_runs().next())?;
            let line = self.rows[run.line_i];
            Some((
                line,
                self.starts[line] + run.glyphs.first().map_or(0, |g| g.start),
            ))
        })
    }

    pub fn render(&mut self, size: Size, analysis: &Analysis) {
        let w = size.width.floor().max(1.) as u32;
        let h = size.height.floor().max(1.) as u32;
        let fonts = &mut self.fonts;
        self.editor
            .with_buffer_mut(|b| b.set_size(fonts, Some(w as f32), Some(h as f32)));
        self.editor.shape_as_needed(fonts, false);
        let active = self.editor.cursor().line;
        if self.current {
            // Style only the visible rows, plus a margin for wrapping changes.
            self.editor.with_buffer_mut(|b| {
                let first = b.scroll().line;
                let end = (first
                    + (h as f32 / self.source_style.metrics(self.zoom).line_height).ceil()
                        as usize
                    + 4)
                .min(b.lines.len());
                for i in first..end {
                    let line = self.rows[i];
                    let runs = &analysis.runs;
                    let a = runs.partition_point(|r| r.line < line);
                    let z = runs.partition_point(|r| r.line <= line);
                    let attrs = style::line(
                        b.lines[i].text(),
                        &runs[a..z],
                        i == active,
                        self.source_style,
                        self.zoom,
                    );
                    b.lines[i].set_attrs_list(attrs);
                }
                b.shape_until_scroll(fonts, false);
            });
        }
        if std::mem::take(&mut self.reveal) {
            let cursor = self.editor.cursor();
            self.editor
                .with_buffer_mut(|b| b.shape_until_cursor(fonts, cursor, false));
        }
        let count = w as usize * h as usize;
        let mut pixels = if appearance::dark() {
            appearance::BASE.into_rgba8().repeat(count)
        } else {
            vec![255; count * 4]
        };
        let ink = appearance::choose(Color::rgb(37, 49, 66), Color::rgb(205, 214, 244));
        let mut paint = |x, y, width, height, c: Color| {
            let alpha = u32::from(c.a());
            for row in clipped_axis(y, height, h) {
                for col in clipped_axis(x, width, w) {
                    let i = 4 * (row as usize * w as usize + col as usize);
                    for (dst, src) in pixels[i..i + 3].iter_mut().zip(c.as_rgba()) {
                        *dst = ((u32::from(src) * alpha + u32::from(*dst) * (255 - alpha) + 127)
                            / 255) as u8;
                    }
                }
            }
        };
        if self.search.open {
            self.editor.with_buffer(|b| {
                for run in b.layout_runs() {
                    self.search
                        .highlight(&run, self.starts[self.rows[run.line_i]], &mut paint);
                }
            });
        }
        self.editor.draw(
            fonts,
            &mut self.cache,
            ink,
            Color::rgba(0, 0, 0, 0),
            appearance::choose(Color::rgb(201, 223, 255), Color::rgb(66, 82, 125)),
            ink,
            &mut paint,
        );
        if self.whitespace {
            self.editor.with_buffer(|buf| {
                let mark = Color::rgba(128, 139, 158, 195);
                for run in buf.layout_runs() {
                    let y = (run.line_top + run.line_height * 0.53).round() as i32;
                    for g in run.glyphs {
                        let x = (g.x + g.w / 2.).round() as i32;
                        match run.text.as_bytes().get(g.start) {
                            Some(b' ') => paint(x - 1, y - 1, 2, 2, mark),
                            Some(b'\t') => {
                                paint(x - 4, y, 8, 1, mark);
                                for i in 1..=3 {
                                    paint(x + 4 - i, y - i, 1, 1, mark);
                                    paint(x + 4 - i, y + i, 1, 1, mark);
                                }
                            }
                            _ => {}
                        }
                    }
                    if self.rows[run.line_i] + 1 < self.starts.len()
                        && (run.text.is_empty()
                            || run.glyphs.iter().any(|g| g.end == run.text.len()))
                    {
                        let x = run
                            .glyphs
                            .iter()
                            .map(|g| (g.x + g.w).ceil() as i32)
                            .max()
                            .unwrap_or(0)
                            + 3;
                        paint(x, y, 7, 1, mark);
                        paint(x + 6, y - 4, 1, 4, mark);
                        for i in 1..=3 {
                            paint(x + i, y - i, 1, 1, mark);
                            paint(x + i, y + i, 1, 1, mark);
                        }
                    }
                }
            });
        }
        self.underline(analysis, &mut pixels, w, h);
        self.frame.get_or_insert_default().update(w, h, 1., &pixels);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn clips_glyphs_at_viewport_and_coordinate_limits() {
        assert_eq!(clipped_axis(-2, 5, 10), 0..3);
        assert_eq!(clipped_axis(8, 5, 10), 8..10);
        assert!(clipped_axis(i32::MAX, 1, 10).is_empty());
        assert!(clipped_axis(i32::MIN, 4, 10).is_empty());
        assert_eq!(clipped_axis(1, u32::MAX, 10), 1..10);
    }

    #[test]
    fn undo_redo_and_delete_preserve_graphemes_and_crlf() {
        let src = "Привет\r\n👩‍💻!";
        let mut d = Document::new(src);
        let a = Analysis::default();
        d.set_position("Привет\r\n".len());
        let next = d.update(Input::Delete(false), src, &a).unwrap();
        assert_eq!(next, "Привет\r\n!");
        let old = d.update(Input::Undo(false), &next, &a).unwrap();
        assert_eq!(old, src);
        assert_eq!(d.update(Input::Undo(true), &old, &a).unwrap(), next);
        assert_eq!(d.update(Input::Delete(true), &next, &a).unwrap(), "Привет!");
        assert_eq!(d.rows, [0]);
    }

    #[test]
    fn typing_groups_until_a_separator_or_navigation() {
        let mut d = Document::new("");
        let a = Analysis::default();
        let mut s = String::new();
        for c in "тест да".chars() {
            s = d.update(Input::Type(c.to_string()), &s, &a).unwrap();
        }
        assert_eq!(d.update(Input::Undo(false), &s, &a).unwrap(), "тест ");
        assert_eq!(d.update(Input::Undo(true), "тест ", &a).unwrap(), s);
        d.update(Input::Move(Motion::Home, false), &s, &a);
        let next = d.update(Input::Type("А".into()), &s, &a).unwrap();
        assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), s);
    }

    #[test]
    fn zoom_and_numbers_do_not_mutate_source() {
        let src = "= Заголовок\n\nТекст";
        let mut d = Document::new(src);
        let a = analysis::analyze(src);
        d.parsed();
        let size = Size::new(400., 240.);
        let gutter = d.gutter();
        d.update(Input::Numbers, src, &a);
        assert!(d.gutter() > gutter);
        d.update(Input::Zoom(1), src, &a);
        d.render(size, &a);
        d.editor.with_buffer(|b| {
            assert_eq!(b.metrics().font_size, 15.);
            assert!(b.layout_runs().next().unwrap().line_height > 36.);
        });
        d.update(Input::Zoom(0), src, &a);
        assert_eq!(d.metrics(), crate::typography::TextStyle::SOURCE.metrics(0));
        assert!(d.undo.is_empty());
    }
    #[test]
    fn multiline_replacements_preserve_every_source_offset() {
        let mut src = String::from("a\nб\r\n文\n");
        let mut d = Document::new(&src);
        for (start, end, insert) in [(2, 6, "один\nдва\n"), (0, 2, ""), (0, 0, "= T\n\n")] {
            src = d.replace(&src, start..end, insert);
            assert_eq!(d.starts, starts(&src));
            assert_eq!(d.rows, (0..d.starts.len()).collect::<Vec<_>>());
            d.editor.with_buffer(|b| {
                assert_eq!(
                    b.lines.iter().map(|l| l.text()).collect::<Vec<_>>(),
                    src.split('\n').collect::<Vec<_>>()
                )
            });
        }
    }

    #[test]
    fn folded_sections_keep_source_bytes_and_expand_for_editing() {
        let src = "= T\n\n== One\n\nСкрыто\n\n=== Child\n\nBody\n\n== Two\n\nEnd";
        let a = analysis::analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        d.update(Input::Fold(6), src, &a);
        assert!(!d.rows.contains(&8));
        d.update(Input::Fold(2), src, &a);
        assert!(!d.rows.contains(&4) && !d.rows.contains(&6) && d.rows.contains(&10));
        d.update(Input::Fold(2), src, &a);
        assert!(d.rows.contains(&6) && !d.rows.contains(&8));
        d.update(Input::All, src, &a);
        assert_eq!(&src[d.range()], src);
        let s = d.update(Input::Insert("Замена".into()), src, &a).unwrap();
        assert_eq!(s, "Замена");
        assert_eq!(d.update(Input::Undo(false), &s, &a).unwrap(), src);
    }

    #[test]
    fn enter_below_a_fold_preserves_the_visible_layout() {
        let src = "= Title\n\n== A\n\nBody\n\n== B\n\nEnd";
        let a = analysis::analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        d.update(Input::Fold(2), src, &a);
        d.set_position(src.len());
        let size = Size::new(480., 320.);
        d.render(size, &a);
        let heights = |d: &Document| {
            d.editor.with_buffer(|b| {
                b.layout_runs()
                    .take(4)
                    .map(|r| r.line_height)
                    .collect::<Vec<_>>()
            })
        };
        let before = heights(&d);
        d.update(Input::Insert("\n".into()), src, &a);
        d.render(size, &a);
        assert_eq!(before, heights(&d));
        assert_eq!(d.line(), 9);
        assert!(!d.rows.contains(&4));
    }

    #[test]
    fn enter_before_a_heading_keeps_its_height_until_the_parse_arrives() {
        let src = "= Title\n\nText";
        let a = analysis::analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        let size = Size::new(480., 240.);
        d.render(size, &a);
        let next = d.update(Input::Insert("\n".into()), src, &a).unwrap();
        d.render(size, &a);
        let rows = |d: &Document| {
            d.editor.with_buffer(|b| {
                b.layout_runs()
                    .map(|r| (r.line_top, r.line_height))
                    .collect::<Vec<_>>()
            })
        };
        let before = rows(&d);
        d.parsed();
        d.render(size, &analysis::analyze(&next));
        assert_eq!(before, rows(&d));
    }

    #[test]
    fn wrapped_lines_keep_their_height_and_markers_are_only_visually_hidden() {
        let src = "= T\n\n*Слово* _курсив_ и `code` с продолжением абзаца и переносами.\n\nДалее";
        let a = analysis::analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        let size = Size::new(145., 420.);
        d.render(size, &a);
        d.editor.with_buffer(|b| {
            let heading = b.lines[0].attrs_list().get_span(2);
            assert_eq!(heading.color_opt, Some(Color::rgb(0xba, 0x39, 0x25)));
            assert_eq!(heading.weight, cosmic_text::Weight::MEDIUM);
            assert_eq!(
                b.lines[2].attrs_list().defaults().family,
                cosmic_text::Family::Name("JetBrains Mono")
            );
            let rows: Vec<_> = b.layout_runs().filter(|r| r.line_i == 2).collect();
            assert!(rows.len() > 1);
            assert!(
                rows.iter().all(|r| r.line_height
                    >= crate::typography::TextStyle::SOURCE.metrics(0).line_height)
            );
            assert!(rows[0].glyphs[0].w < 1.);
            assert_eq!(
                b.lines[2].attrs_list().get_span(1).weight,
                cosmic_text::Weight::BOLD
            );
            let italic = b.lines[2].attrs_list().get_span("*Слово* _".len());
            assert_eq!(italic.style, cosmic_text::Style::Italic);
            assert!(
                !italic
                    .cache_key_flags
                    .contains(cosmic_text::CacheKeyFlags::FAKE_ITALIC)
            );
        });
        d.set_position(a.line_starts[2]);
        d.render(size, &a);
        d.editor.with_buffer(|b| {
            assert!(b.layout_runs().find(|r| r.line_i == 2).unwrap().glyphs[0].w > 1.);
        });
        d.update(Input::All, src, &a);
        assert_eq!(&src[d.range()], src);
    }

    #[test]
    fn source_typography_preserves_delimiters_and_system_mono_fallback() {
        use crate::typography::{Face, TextStyle};
        let src = "|===\n| _текст_\n|===";
        let a = analysis::analyze(src);
        let mut d = Document::new(src);
        let size = Size::new(500., 300.);
        d.parsed();
        d.render(size, &a);
        d.editor.with_buffer(|b| {
            let row = b.layout_runs().next().unwrap();
            let ids: Vec<_> = row.glyphs.iter().map(|g| g.glyph_id).collect();
            assert_eq!(ids.len(), 4);
            assert_eq!(ids[1], ids[2]);
            assert_eq!(ids[2], ids[3]);
        });
        d.set_source_style(TextStyle {
            face: Face::SystemMono,
            size: 20,
            spacing: 180,
        });
        d.render(size, &a);
        d.editor.with_buffer(|b| {
            assert_eq!(b.metrics(), Metrics::new(20., 36.));
            let line = style::line(
                "_текст_",
                &analysis::analyze("_текст_").runs,
                false,
                d.source_style,
                0,
            );
            assert_eq!(
                line.get_span(1).cache_key_flags,
                cosmic_text::CacheKeyFlags::FAKE_ITALIC
            );
        });
    }

    #[test]
    #[ignore = "interactive costs on large documents"]
    fn measure_document() {
        let paragraph = "Пример *текста* с _курсивом_ и `кодом`. ".repeat(10) + "\n\n";
        for kib in [100, 1024, 5120] {
            let src = paragraph.repeat((kib * 1024usize).div_ceil(paragraph.len()));
            let start = Instant::now();
            let a = analysis::analyze(&src);
            let parse = start.elapsed();
            let start = Instant::now();
            let mut d = Document::new(&src);
            d.parsed();
            let size = Size::new(588., 774.);
            d.render(size, &a);
            let open = start.elapsed();
            let median = |mut v: Vec<std::time::Duration>| {
                v.sort();
                v[v.len() / 2]
            };
            // Compare only edit + materializing source. Neither measurement
            // below includes rendering, parser work or window presentation.
            use iced_code_editor::{CodeEditor, Message};
            let mut code = CodeEditor::new(&src, "txt");
            code.set_wrap_enabled(false);
            code.request_focus();
            let _ = code.update(&Message::MouseClick(iced::Point::new(200., 10.)));
            let _ = code.update(&Message::MouseRelease);
            let mut legacy = Vec::new();
            for _ in 0..11 {
                let t = Instant::now();
                let _ = code.update(&Message::CharacterInput('я'));
                std::hint::black_box(code.content());
                legacy.push(t.elapsed());
            }
            assert_eq!(code.content().len(), src.len() + 22);
            let mut typing = Vec::new();
            let mut scroll = Vec::new();
            let mut edit = Vec::new();
            for _ in 0..11 {
                let t = Instant::now();
                d.update(Input::Action(Action::Scroll { pixels: 48. }), &src, &a);
                d.render(size, &a);
                scroll.push(t.elapsed());
                let t = Instant::now();
                let next = d.update(Input::Insert("я".into()), &src, &a).unwrap();
                typing.push(t.elapsed());
                d.render(size, &a);
                edit.push(t.elapsed());
                d.update(Input::Undo(false), &next, &a);
                d.parsed();
                d.render(size, &a);
            }
            eprintln!(
                "{kib} KiB edit+source: iced-code-editor {:?}, document {:?}",
                median(legacy),
                median(typing)
            );
            eprintln!(
                "{kib} KiB parse {parse:?}, open {open:?}, edit+paint {:?}, scroll+paint {:?}",
                median(edit),
                median(scroll)
            );
        }
    }
}
