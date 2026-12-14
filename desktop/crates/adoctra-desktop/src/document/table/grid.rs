//! Rectangular, single-line PSV cells. Keep the table in the source buffer.
use super::{Analysis, COMPLEX, Document, Input, Label, OUTSIDE, cells, protected, separators};
use unicode_width::UnicodeWidthStr;

type Rows = Vec<Vec<String>>;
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
            return self.edit_grid(text, analysis, Some(rows));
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
        data: Option<Rows>,
    ) -> Option<String> {
        match self.grid_change(text, analysis, data) {
            Ok(result) => result,
            Err(error) => {
                self.table_notice = Some(error);
                None
            }
        }
    }

    fn grid_change(
        &mut self,
        text: &str,
        analysis: &Analysis,
        data: Option<Rows>,
    ) -> Result<Option<String>, Label> {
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
                let at = self.range().start.saturating_sub(self.starts[line]);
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
        let (row, col, offset) = active.unwrap_or((0, 0, 0));
        let paste = data.is_some();
        let mut from = start;
        let mut prefix = String::new();
        let attrs = text[..self.starts[bounds.start]]
            .lines()
            .next_back()
            .unwrap_or("");
        let newline = if raw.contains("\r\n") { "\r\n" } else { "\n" };
        let new_width = data.as_ref().map_or(width, |v| width.max(col + v[0].len()));
        if let Some(spec) = attrs
            .strip_prefix("[cols=\"")
            .and_then(|s| s.strip_suffix("\"]"))
        {
            let mut cols = if spec == format!("{width}*") {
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
            if new_width != width {
                cols.resize(new_width, "1");
                from = self.starts[bounds.start - 1];
                prefix = format!(
                    "[cols=\"{}\"]{newline}{}",
                    cols.join(","),
                    &text[self.starts[bounds.start]..start]
                );
            }
        } else if attrs.starts_with('[') && !matches!(attrs, "[%header]" | "[options=\"header\"]") {
            return Err(COMPLEX);
        }
        if let Some(data) = data {
            if active.is_none() {
                return Err(OUTSIDE);
            }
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
