//! Rectangular, single-line PSV cells. Keep the table in the source buffer.
use super::{Analysis, COMPLEX, Document, Input, Label, OUTSIDE, cells, protected, separators};
use super::{Edit, Table};
use unicode_width::UnicodeWidthStr;

type Rows = Vec<Vec<String>>;

pub(super) struct Grid<'a> {
    pub(super) rows: Rows,
    header: bool,
    attr_header: bool,
    active: Option<(usize, usize, usize)>,
    widths: Option<Vec<&'a str>>,
    newline: &'static str,
    bounds: std::ops::Range<usize>,
}

fn neighbour(at: usize, len: usize, forward: bool) -> Result<usize, Label> {
    at.checked_add_signed(if forward { 1 } else { -1 })
        .filter(|&i| i < len)
        .ok_or(Label(
            "В этом направлении нет соседней строки или столбца.",
            "No adjacent row or column in this direction.",
        ))
}

pub(super) fn number(s: &str) -> Option<f64> {
    s.replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
}

// Each destination row points to its original position. Stable ordering
// preserves equal keys and keeps the caret and bookmarks on their records.
fn row_order(
    rows: &[Vec<String>],
    at: Option<usize>,
    col: usize,
    op: Table,
) -> Result<Vec<usize>, Label> {
    let mut order: Vec<_> = (0..rows.len()).collect();
    if matches!(op, Table::RowUp | Table::RowDown) {
        let at = at.ok_or(Label(
            "Нельзя перемещать строку заголовков.",
            "Cannot move the header row.",
        ))?;
        order.swap(at, neighbour(at, rows.len(), op == Table::RowDown)?);
    } else {
        let keys: Vec<_> = rows
            .iter()
            .map(|r| r[col].replace("\\|", "|").to_lowercase())
            .collect();
        let values: Vec<_> = keys.iter().map(|s| number(s)).collect();
        let numeric = keys
            .iter()
            .zip(&values)
            .all(|(s, n)| s.is_empty() || n.is_some());
        order.sort_by(|&a, &b| {
            let empty = keys[a].is_empty().cmp(&keys[b].is_empty());
            if !empty.is_eq() {
                return empty;
            }
            let cmp = if numeric {
                values[a].partial_cmp(&values[b]).unwrap()
            } else {
                keys[a].cmp(&keys[b])
            };
            if op == Table::SortDescending {
                cmp.reverse()
            } else {
                cmp
            }
        });
    }
    Ok(order)
}
const INVALID: Label = Label(
    "Нужны строки CSV или TSV одинаковой ширины без переносов внутри ячеек.",
    "Expected rectangular CSV or TSV without line breaks inside cells.",
);
const LARGE: Label = Label(
    "Слишком много данных для выравнивания таблицы.",
    "Too much data to align this table.",
);

fn clipboard(s: &str, forced: bool) -> Option<Rows> {
    // Prefer a tabular clipboard (which may contain commas), then try
    // locale-specific CSV delimiters. Never infer CSV from a single sentence.
    for delimiter in *b"\t;," {
        if !s.as_bytes().contains(&delimiter) {
            continue;
        }
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .has_headers(false)
            .from_reader(s.as_bytes());
        let mut rows = Rows::new();
        let mut valid = true;
        for result in reader.records() {
            let Ok(record) = result else {
                valid = false;
                break;
            };
            if record.len() < 2 || record.iter().any(|v| v.contains(['\n', '\r'])) {
                valid = false;
                break;
            }
            if rows.len() >= 10000 || record.len() > 1000 {
                return None;
            }
            rows.push(
                record
                    .iter()
                    .map(|value| value.trim().replace('|', "\\|"))
                    .collect(),
            );
        }
        if valid && !rows.is_empty() && (forced || delimiter == b'\t' || rows.len() > 1) {
            return Some(rows);
        }
    }
    None
}

fn render(rows: &Rows, header: bool, newline: &str) -> Result<String, Label> {
    let mut widths = vec![0; rows[0].len()];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.width());
        }
    }
    if widths.iter().sum::<usize>().saturating_mul(rows.len()) > 16 * 1024 * 1024 {
        return Err(LARGE);
    }
    let mut output = String::new();
    for (r, row) in rows.iter().enumerate() {
        if header && r == 1 {
            output.push_str(newline);
        }
        for (i, cell) in row.iter().enumerate() {
            output.push('|');
            // A single cell whose text is === would otherwise close the table.
            if row.len() == 1 && cell.starts_with("===") {
                output.push(' ');
            }
            output.push_str(cell);
            if i + 1 < row.len() {
                output.extend(std::iter::repeat_n(' ', widths[i] + 1 - cell.width()));
            }
        }
        output.push_str(newline);
    }
    Ok(output)
}

impl Document {
    pub(in crate::document) fn paste_table(
        &mut self,
        text: &str,
        analysis: &Analysis,
        s: String,
        forced: bool,
    ) -> Option<String> {
        let line = self.line();
        let target = self.range();
        let in_table = self.table_bounds(text, analysis).is_some();
        let blank = text
            [self.starts[line]..self.starts.get(line + 1).copied().unwrap_or(text.len())]
            .trim()
            .is_empty();
        let blocked = protected(text, &self.starts, analysis, self.current)(line);
        if !forced
            && (blocked
                || !in_table
                    && (!blank || !target.is_empty() || s.trim_start().starts_with("|===")))
        {
            return self.edit(Input::Insert(s), text, analysis);
        }
        let Some(rows) = clipboard(&s, forced) else {
            if !forced {
                return self.edit(Input::Insert(s), text, analysis);
            }
            self.table_notice = Some(INVALID);
            return None;
        };
        if in_table {
            return self.edit_grid(text, analysis, Table::Paste, Some(rows));
        }
        if blocked || self.current && analysis.tables.iter().any(|t| t.contains(&target.start)) {
            self.table_notice = Some(COMPLEX);
            return None;
        }
        let body = render(&rows, rows.len() > 1, "\n")
            .map_err(|e| self.table_notice = Some(e))
            .ok()?;
        let (lead, tail) = crate::document::blocks::padding(text, &target);
        let at = target.start + lead.len() + 6;
        let result = self.change(text, target, format!("{lead}|===\n{body}|==={tail}"))?;
        self.select_bytes(at, at + rows[0][0].len());
        self.reveal = true;
        Some(result)
    }

    pub(super) fn edit_grid(
        &mut self,
        text: &str,
        analysis: &Analysis,
        op: Table,
        data: Option<Rows>,
    ) -> Option<String> {
        match self.grid_change(text, analysis, op, data) {
            Ok(result) => result,
            Err(error) => {
                self.table_notice = Some(error);
                None
            }
        }
    }

    pub(super) fn grid<'a>(&self, text: &'a str, analysis: &Analysis) -> Result<Grid<'a>, Label> {
        let bounds = self.table_bounds(text, analysis).ok_or(OUTSIDE)?;
        let start = self.starts[bounds.start + 1];
        let end = self.starts[bounds.end];
        let raw = &text[start..end];
        let line = self.line();
        let mut rows = Rows::new();
        let mut header = false;
        let mut active = None;
        for (i, s) in raw.lines().enumerate() {
            if i == 1 && s.trim().is_empty() {
                header = true;
                continue;
            }
            if !s.starts_with('|') || s.contains('\t') {
                return Err(COMPLEX);
            }
            let ranges = cells(s);
            if rows.first().is_some_and(|r| r.len() != ranges.len()) {
                return Err(COMPLEX);
            }
            // Avoid interpreting cell styles, repeat counts and spans as data.
            for sep in separators(s).skip(1) {
                let left = &s[..sep];
                if let Some((_, tail)) = left.rsplit_once(char::is_whitespace)
                    && !tail.is_empty()
                    && !tail.contains('|')
                    && (tail.len() == 1 && tail.as_bytes()[0].is_ascii_lowercase()
                        || tail.contains(['+', '*', '<', '>', '^']))
                {
                    return Err(COMPLEX);
                }
            }
            if bounds.start + 1 + i == line {
                let at = self.editor.cursor().index;
                let col = separators(s)
                    .take_while(|&b| b <= at)
                    .count()
                    .saturating_sub(1);
                active = Some((
                    rows.len(),
                    col,
                    at.saturating_sub(ranges[col].start).min(ranges[col].len()),
                ));
            }
            rows.push(ranges.into_iter().map(|r| s[r].to_owned()).collect());
        }
        let width = rows.first().ok_or(COMPLEX)?.len();
        let attrs = text[..self.starts[bounds.start]]
            .lines()
            .next_back()
            .unwrap_or("");
        let newline = if raw.contains("\r\n") { "\r\n" } else { "\n" };
        let mut widths = None;
        let attr_header = matches!(attrs, "[%header]" | "[options=\"header\"]")
            || attrs.starts_with("[cols=\"") && attrs.ends_with(",options=\"header\"]");
        if let Some(spec) = attrs.strip_prefix("[cols=\"").and_then(|s| {
            s.strip_suffix("\",options=\"header\"]")
                .or_else(|| s.strip_suffix("\"]"))
        }) {
            let cols = if spec == format!("{width}*") {
                vec!["1"; width]
            } else {
                spec.split(',').collect()
            };
            if cols.len() != width
                || cols
                    .iter()
                    .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
            {
                return Err(COMPLEX);
            }
            widths = Some(cols);
        } else if attrs.starts_with('[') && !matches!(attrs, "[%header]" | "[options=\"header\"]") {
            return Err(COMPLEX);
        }
        Ok(Grid {
            rows,
            header,
            active,
            widths,
            attr_header,
            newline,
            bounds,
        })
    }

    fn grid_change(
        &mut self,
        text: &str,
        analysis: &Analysis,
        op: Table,
        data: Option<Rows>,
    ) -> Result<Option<String>, Label> {
        let Grid {
            mut rows,
            header,
            active,
            mut widths,
            attr_header,
            newline,
            bounds,
        } = self.grid(text, analysis)?;
        let start = self.starts[bounds.start + 1];
        let end = self.starts[bounds.end];
        let width = rows[0].len();
        let (row, mut col, offset) = active.unwrap_or((0, 0, 0));
        let paste = data.is_some();
        let mut from = start;
        let mut prefix = String::new();
        if op != Table::Align && active.is_none() {
            return Err(OUTSIDE);
        }
        if matches!(
            op,
            Table::RowUp | Table::RowDown | Table::SortAscending | Table::SortDescending
        ) {
            let first = usize::from(header || attr_header);
            let order = row_order(&rows[first..], row.checked_sub(first), col, op)?;
            if order.iter().copied().eq(0..order.len()) {
                return Ok(None);
            }
            let first_line = bounds.start + 1 + first + usize::from(header);
            let start = self.starts[first_line];
            let lines: Vec<_> = text[start..end].split_inclusive('\n').collect();
            let mut value = String::new();
            let mut cursor = self.byte(self.editor.cursor());
            for &i in &order {
                if i + first == row {
                    cursor = start + value.len() + cells(lines[i])[col].start + offset;
                }
                value.push_str(lines[i]);
            }
            if let Some(next) = self.change(text, start..end, value) {
                self.record_order(crate::document::LineOrder::Rows {
                    first: first_line,
                    order,
                });
                self.set_position(cursor);
                self.reveal = true;
                return Ok(Some(next));
            }
            return Ok(None);
        }
        let new_width = data.as_ref().map_or(width, |v| width.max(col + v[0].len()));
        let mut update_widths = new_width != width;
        if matches!(op, Table::ColumnLeft | Table::ColumnRight) {
            let dest = neighbour(col, width, op == Table::ColumnRight)?;
            for cells in &mut rows {
                cells.swap(col, dest);
            }
            if let Some(cols) = &mut widths {
                update_widths = cols[col] != cols[dest];
                cols.swap(col, dest);
            }
            col = dest;
        }
        if let Some(mut cols) = widths
            && update_widths
        {
            cols.resize(new_width, "1");
            from = self.starts[bounds.start - 1];
            let suffix = if attr_header {
                ",options=\"header\""
            } else {
                ""
            };
            prefix = format!(
                "[cols=\"{}\"{suffix}]{newline}{}",
                cols.join(","),
                &text[self.starts[bounds.start]..start]
            );
        }
        if let Some(data) = data {
            if new_width.saturating_mul(rows.len().max(row + data.len())) > 500_000 {
                return Err(LARGE);
            }
            rows.resize_with(rows.len().max(row + data.len()), Vec::new);
            for r in &mut rows {
                r.resize_with(new_width, String::new);
            }
            for (dest, src) in rows[row..].iter_mut().zip(data) {
                for (cell, value) in dest[col..].iter_mut().zip(src) {
                    *cell = value;
                }
            }
        }
        let body = render(&rows, header, newline)?;
        let mut pos = from + prefix.len();
        let mut lines = body.split_inclusive('\n');
        for _ in 0..row + usize::from(header && row > 0) {
            pos += lines.next().ok_or(COMPLEX)?.len();
        }
        let selected = cells(lines.next().ok_or(COMPLEX)?)[col].clone();
        prefix.push_str(&body);
        let result = self.change(text, from..end, prefix);
        if result.is_some() && active.is_some() {
            if paste {
                self.select_bytes(pos + selected.start, pos + selected.end);
            } else {
                self.set_position(pos + selected.start + offset);
            }
            self.reveal = true;
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis::analyze, document::Table};

    #[test]
    fn stable_numeric_sort_keeps_header_blanks_cursor_and_bookmarks() {
        let s = "|===\n|Имя |Цена\n\n|А |10\n|Б |\n|В |2,5\n|Г |2.5\n|Д |-1\n|===";
        let mut d = Document::new(s);
        let a = analyze(s);
        d.parsed();
        d.set_position(s.find("10").unwrap() + 1);
        d.bookmarks.extend([1, 3, 7]);
        let sorted = d.update(Input::Table(Table::SortAscending), s, &a).unwrap();
        assert_eq!(
            sorted,
            "|===\n|Имя |Цена\n\n|Д |-1\n|В |2,5\n|Г |2.5\n|А |10\n|Б |\n|==="
        );
        assert_eq!(d.range().start, sorted.find("10").unwrap() + 1);
        assert_eq!(d.bookmarks.iter().copied().collect::<Vec<_>>(), [1, 3, 6]);
        assert_eq!(d.update(Input::Undo(false), &sorted, &a).unwrap(), s);
        assert_eq!(d.bookmarks.iter().copied().collect::<Vec<_>>(), [1, 3, 7]);
        assert_eq!(d.update(Input::Undo(true), s, &a).unwrap(), sorted);
        d.set_position(sorted.find("Цена").unwrap());
        let next = d
            .update(Input::Table(Table::SortDescending), &sorted, &a)
            .unwrap();
        assert!(next.ends_with("|А |10\n|В |2,5\n|Г |2.5\n|Д |-1\n|Б |\n|==="));
    }

    #[test]
    fn row_moves_and_text_sort_preserve_explicit_header_and_crlf() {
        let src = "[%header]\r\n|===\r\n|Название |ID\r\n|Яблоко |1\r\n|арбуз |2\r\n|===";
        let mut d = Document::new(src);
        let a = analyze(src);
        d.set_position(src.find("Название").unwrap());
        assert!(d.update(Input::Table(Table::RowDown), src, &a).is_none());
        d.set_position(src.find("Яблоко").unwrap());
        assert!(d.update(Input::Table(Table::RowUp), src, &a).is_none());
        let sorted = d
            .update(Input::Table(Table::SortAscending), src, &a)
            .unwrap();
        assert!(sorted.ends_with("|Название |ID\r\n|арбуз |2\r\n|Яблоко |1\r\n|==="));
        assert_eq!(
            d.update(Input::Table(Table::RowUp), &sorted, &a).unwrap(),
            src
        );
        assert_eq!(
            d.update(Input::Table(Table::RowDown), src, &a).unwrap(),
            sorted
        );
    }

    #[test]
    fn moving_columns_moves_widths_and_escaped_content() {
        let src = "[cols=\"1,3\",options=\"header\"]\n|===\n|A |B\n|1 |А\\|Б\n|===";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.set_position(src.find("А\\").unwrap());
        assert!(
            d.update(Input::Table(Table::ColumnRight), src, &a)
                .is_none()
        );
        let moved = d.update(Input::Table(Table::ColumnLeft), src, &a).unwrap();
        assert_eq!(
            moved,
            "[cols=\"3,1\",options=\"header\"]\n|===\n|B    |A\n|А\\|Б |1\n|==="
        );
        assert_eq!(d.range().start, moved.find("А\\").unwrap());
        assert_eq!(
            d.update(Input::Table(Table::ColumnRight), &moved, &a)
                .unwrap(),
            src
        );
        assert_eq!(d.update(Input::Undo(false), src, &a).unwrap(), moved);
    }

    #[test]
    fn clipboard_converts_csv_tsv_and_escapes_pipes() {
        for s in [
            "Имя\tЦена\r\nА|Б\t2,50\r\n",
            "Имя;Цена\nА|Б;2,50",
            "Имя,Цена\nА|Б,\"2,50\"",
        ] {
            let a = analyze("");
            let mut d = Document::new("");
            let next = d.update(Input::paste(Some(s.into())), "", &a).unwrap();
            assert_eq!(next, "|===\n|Имя  |Цена\n\n|А\\|Б |2,50\n|===");
            assert_eq!(&next[d.range()], "Имя");
            assert!(analyze(&next).body.contains("А|Б"));
            assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), "");
        }
        let mut d = Document::new("");
        let next = d
            .update(
                Input::TablePaste("\"double \"\"quote\"\"\",last,".into(), true),
                "",
                &Analysis::default(),
            )
            .unwrap();
        assert_eq!(next, "|===\n|double \"quote\" |last |\n|===");
    }

    #[test]
    fn paste_into_cell_expands_both_dimensions_and_preserves_headers() {
        let s = "[cols=\"1,2\"]\n|===\n|A |B\n\n|1 |2\n|===";
        let mut d = Document::new(s);
        let a = analyze(s);
        d.parsed();
        d.set_position(s.find("|2").unwrap() + 1);
        let next = d
            .update(Input::paste(Some("x\ty\nz\tw".into())), s, &a)
            .unwrap();
        assert_eq!(
            next,
            "[cols=\"1,2,1\"]\n|===\n|A |B |\n\n|1 |x |y\n|  |z |w\n|==="
        );
        assert_eq!(&next[d.range()], "x");
        assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), s);
    }

    #[test]
    fn alignment_uses_display_columns_and_preserves_caret() {
        let s = "|===\n|Имя |Цена\n\n|猫猫 |123\n|===";
        let mut d = Document::new(s);
        d.set_position(s.find('е').unwrap());
        let a = analyze(s);
        let cmd = Input::Table(Table::Align);
        let next = d.update(cmd.clone(), s, &a).unwrap();
        assert_eq!(next, "|===\n|Имя  |Цена\n\n|猫猫 |123\n|===");
        assert_eq!(d.range().start, next.find('е').unwrap());
        assert!(d.update(cmd, &next, &a).is_none());
        assert_eq!(d.update(Input::Undo(false), &next, &a).unwrap(), s);
    }

    #[test]
    fn context_menu_targets_clicked_column_and_skips_spans() {
        let s = "|===\n|A |B\n|1 |2\n|===";
        let a = analyze(s);
        let mut d = Document::new(s);
        d.update(Input::CellMenu(s.find('B').unwrap()), s, &a);
        let next = d.update(Input::Choose(1), s, &a).unwrap();
        assert_eq!(next, "|===\n|A |B |\n|1 |2 |\n|===");
        let s = "|===\n|A |B\n2+|span\n|===";
        let mut d = Document::new(s);
        d.set_position(s.find('A').unwrap());
        assert!(
            d.update(Input::Table(Table::Align), s, &analyze(s))
                .is_none()
        );
        assert_eq!(d.table_notice, Some(COMPLEX));
    }

    #[test]
    fn ordinary_paste_keeps_prose_code_and_ragged_data() {
        for (src, s) in [
            ("", "a,b\nx,y,z"),
            ("----\n\n----", "x\ty\nz\tw"),
            ("plain", "x,y\na,b"),
        ] {
            let mut d = Document::new(src);
            let at = src.find("\n\n").map_or(0, |i| i + 1);
            d.set_position(at);
            let next = d
                .update(Input::paste(Some(s.into())), src, &analyze(src))
                .unwrap();
            assert_eq!(next, format!("{}{s}{}", &src[..at], &src[at..]));
        }
    }
}
