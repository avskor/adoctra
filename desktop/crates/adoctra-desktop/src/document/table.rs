//! Pipe-separated AsciiDoc tables. Always address the current source, even
//! when the last keystroke has not reached the background parser yet.
use super::{Analysis, Document, Edit, Input, Motion, format::protected};
use crate::Message;
use crate::appearance;
use crate::i18n::{Label, tr};
use iced::{
    Element, Length,
    widget::{button, center, column, container, opaque, row, text},
};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    New,
    Align,
    SortAscending,
    SortDescending,
    RowUp,
    RowDown,
    ColumnLeft,
    ColumnRight,
    CopyTsv,
    ExportCsv,
    Paste,
    AddRow,
    AddColumn,
    RemoveRow,
    RemoveColumn,
    Size(i8, i8),
}

mod grid;
mod transfer;

pub(super) const ACTIONS: &[(Table, Label, &str)] = &[
    (
        Table::AddRow,
        Label("Добавить строку ниже", "Add row below"),
        "Ctrl+Enter",
    ),
    (
        Table::AddColumn,
        Label("Добавить столбец справа", "Add column to the right"),
        "",
    ),
    (Table::Align, Label("Выровнять таблицу", "Align table"), ""),
    (
        Table::SortAscending,
        Label("Сортировать по возрастанию", "Sort ascending"),
        "",
    ),
    (
        Table::SortDescending,
        Label("Сортировать по убыванию", "Sort descending"),
        "",
    ),
    (
        Table::RowUp,
        Label("Переместить строку вверх", "Move row up"),
        "",
    ),
    (
        Table::RowDown,
        Label("Переместить строку вниз", "Move row down"),
        "",
    ),
    (
        Table::ColumnLeft,
        Label("Переместить столбец влево", "Move column left"),
        "",
    ),
    (
        Table::ColumnRight,
        Label("Переместить столбец вправо", "Move column right"),
        "",
    ),
    (
        Table::CopyTsv,
        Label("Копировать для Excel", "Copy for Excel"),
        "",
    ),
    (
        Table::ExportCsv,
        Label("Экспорт таблицы в CSV…", "Export table to CSV…"),
        "",
    ),
    (Table::RemoveRow, Label("Удалить строку", "Delete row"), ""),
    (
        Table::RemoveColumn,
        Label("Удалить столбец", "Delete column"),
        "",
    ),
];

pub(super) struct Picker {
    target: Range<usize>,
    rows: usize,
    cols: usize,
}

const OUTSIDE: Label = Label(
    "Поставьте каретку в ячейку таблицы.",
    "Place the cursor in a table cell.",
);
const COMPLEX: Label = Label(
    "Команда доступна для простых таблиц |=== с одной строкой данных на строку текста.",
    "This command needs a simple |=== table with one data row per line.",
);
const LAST: Label = Label(
    "В таблице должна остаться хотя бы одна строка данных и один столбец.",
    "A table must have at least one data row and one column.",
);

fn row_text(cols: usize, header: Option<&str>) -> String {
    (1..=cols)
        .map(|i| {
            if let Some(label) = header {
                format!("|{label} {i}")
            } else {
                "|".to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Document {
    pub(super) fn table_panel(&self) -> Option<Element<'static, Message>> {
        let Some(p) = &self.picker else {
            let notice = self.table_notice?;
            return Some(
                iced::widget::center_x(
                    container(text(notice.get()).size(14))
                        .padding(10)
                        .style(container::rounded_box),
                )
                .into(),
            );
        };
        let adjust = |title: &'static str, value: usize, r: i8, c: i8| {
            row![
                text(title).size(14).width(Length::Fill),
                button("−").on_press(Message::Document(Input::Table(Table::Size(-r, -c)))),
                text(value.to_string()).center().width(48),
                button("+").on_press(Message::Document(Input::Table(Table::Size(r, c))))
            ]
            .align_y(iced::Alignment::Center)
        };
        let panel = column![
            text(tr("Вставить таблицу", "Insert table")).size(18),
            adjust(tr("Строки данных", "Data rows"), p.rows, 1, 0),
            adjust(tr("Столбцы", "Columns"), p.cols, 0, 1),
            text(tr(
                "Сверху будет строка заголовков.",
                "The first row will contain column headings."
            ))
            .size(13),
            row![
                button(tr("Отмена", "Cancel"))
                    .style(button::secondary)
                    .on_press(Message::Document(Input::Action(super::Action::Escape))),
                button(tr("Вставить", "Insert")).on_press(Message::Document(Input::Enter))
            ]
            .spacing(10)
        ]
        .spacing(12);
        Some(Self::insert_panel(panel.into(), 310))
    }

    pub(super) fn insert_panel(
        panel: Element<'static, Message>,
        width: u32,
    ) -> Element<'static, Message> {
        opaque(center(container(panel).padding(18).width(width).style(
            |_| container::Style {
                text_color: Some(appearance::choose(
                    iced::Color::from_rgb8(30, 46, 68),
                    appearance::TEXT,
                )),
                background: Some(appearance::choose(iced::Color::WHITE, appearance::BASE).into()),
                border: iced::Border {
                    width: 1.,
                    radius: 8.into(),
                    color: appearance::choose(
                        iced::Color::from_rgb8(198, 210, 226),
                        appearance::BORDER,
                    ),
                },
                shadow: iced::Shadow {
                    color: iced::Color::BLACK.scale_alpha(0.18),
                    offset: iced::Vector::new(0., 3.),
                    blur_radius: 14.,
                },
                ..Default::default()
            },
        )))
    }

    pub(super) fn picker_input(
        &mut self,
        text: &str,
        mut picker: Picker,
        input: Input,
    ) -> Option<String> {
        let (r, c) = match input {
            Input::Table(Table::Size(r, c)) => (r, c),
            Input::Move(Motion::Up, _) => (1, 0),
            Input::Move(Motion::Down, _) => (-1, 0),
            Input::Move(Motion::Left, _) => (0, -1),
            Input::Move(Motion::Right, _) => (0, 1),
            Input::Action(super::Action::Escape) => return None,
            Input::Enter => {
                let Picker { target, rows, cols } = picker;
                let (lead, tail) = super::blocks::padding(text, &target);
                let mut value = format!("{lead}|===\n");
                let start = target.start + value.len() + 1;
                let header = if self.english_templates {
                    "Header"
                } else {
                    "Заголовок"
                };
                value.push_str(&row_text(cols, Some(header)));
                value.push('\n');
                let row = row_text(cols, None);
                for _ in 0..rows {
                    value.push('\n');
                    value.push_str(&row);
                }
                value.push_str("\n|===");
                value.push_str(tail);
                let result = self.change(text, target, value)?;
                self.select_bytes(start, start + header.len() + " 1".len());
                self.reveal = true;
                return Some(result);
            }
            _ => (0, 0),
        };
        picker.rows = picker.rows.saturating_add_signed(r as isize).clamp(1, 1000);
        picker.cols = picker.cols.saturating_add_signed(c as isize).clamp(1, 100);
        self.picker = Some(picker);
        None
    }

    pub(super) fn table(
        &mut self,
        text: &str,
        analysis: &Analysis,
        op: Table,
        slash: bool,
    ) -> Option<String> {
        self.typed = None;
        let line = self.line();
        if op == Table::New {
            if protected(text, &self.starts, analysis, self.current)(line)
                || self.table_bounds(text, analysis).is_some()
            {
                self.table_notice = Some(Label(
                    "Выберите строку вне таблицы или блока кода.",
                    "Choose a line outside a table or code block.",
                ));
                return None;
            }
            let target = self.block_target(text, slash);
            self.picker = Some(Picker {
                target,
                rows: 2,
                cols: 2,
            });
            return None;
        }
        if matches!(
            op,
            Table::Align
                | Table::RowUp
                | Table::RowDown
                | Table::ColumnLeft
                | Table::ColumnRight
                | Table::SortAscending
                | Table::SortDescending
        ) {
            return self.edit_grid(text, analysis, op, None);
        }
        let result = self.resize_table(text, analysis, op);
        match result {
            Ok(s) => Some(s),
            Err(message) => {
                self.table_notice = Some(message);
                None
            }
        }
    }

    pub fn active_cell(&self, text: &str, analysis: &Analysis) -> Option<usize> {
        let start = *analysis.line_starts.get(self.line())?;
        if !analysis.tables.iter().any(|t| t.contains(&start)) {
            return None;
        }
        let line = text.get(start..)?.split('\n').next()?;
        if line.trim_end() == "|===" {
            return None;
        }
        let at = self.byte(self.editor.cursor());
        separators(line)
            .map(|pos| pos + start)
            .take_while(|&pos| pos <= at)
            .last()
    }

    pub(super) fn table_bounds(&self, text: &str, analysis: &Analysis) -> Option<Range<usize>> {
        let pos = self.starts[self.line()];
        if self.current && !analysis.tables.iter().any(|r| r.contains(&pos)) {
            return None;
        }
        let mut open = None;
        let mut skip = protected(text, &self.starts, analysis, self.current);
        for (i, s) in text.lines().enumerate() {
            if s.trim_end() != "|===" || skip(i) {
                continue;
            }
            if let Some(first) = open.take() {
                if (first..=i).contains(&self.line()) {
                    return Some(first..i);
                }
            } else if i > self.line() {
                break;
            } else {
                open = Some(i);
            }
        }
        None
    }

    pub(super) fn cell_tab(
        &mut self,
        text: &str,
        analysis: &Analysis,
        bounds: Range<usize>,
        back: bool,
    ) -> Option<String> {
        let line = self.line();
        let pos = self.range().start;
        let first = bounds.start + 1;
        let mut target = None;
        // Look only as far as the neighbouring cell, including across rows.
        for n in 0..bounds.len() {
            let i = if back {
                line.saturating_sub(n)
            } else {
                line + n
            };
            if back && i < first || !back && i >= bounds.end {
                break;
            }
            if i < first || i >= bounds.end {
                continue;
            }
            let start = self.starts[i];
            let source = &text[start..self.starts[i + 1] - 1];
            let offset = if i == line {
                separators(source).take_while(|&j| j + start <= pos).count()
            } else {
                0
            };
            let ranges = cells(source);
            let cell = if back {
                if i == line {
                    offset.checked_sub(2).and_then(|index| ranges.get(index))
                } else {
                    ranges.last()
                }
            } else {
                ranges.get(offset)
            };
            if let Some(cell) = cell {
                target = Some(start + cell.start..start + cell.end);
                break;
            }
        }
        if let Some(cell) = target {
            self.select_bytes(cell.start, cell.end);
            self.reveal = true;
        } else if !back && line < bounds.end {
            return self.table(text, analysis, Table::AddRow, false);
        }
        None
    }

    fn resize_table(
        &mut self,
        text: &str,
        analysis: &Analysis,
        op: Table,
    ) -> Result<String, Label> {
        let bounds = self.table_bounds(text, analysis).ok_or(OUTSIDE)?;
        let line = self.line();
        if line <= bounds.start || line >= bounds.end {
            return Err(OUTSIDE);
        }
        let start = self.starts[bounds.start];
        let end = self.starts[bounds.end];
        let mut rows: Vec<_> = text[start..end].split_terminator('\n').collect();
        let mut row = line - bounds.start;
        let width = cells(rows[1]).len();
        let header = rows.get(2) == Some(&"");
        if rows[row].is_empty() {
            return Err(OUTSIDE);
        }
        if width == 0
            || rows.iter().enumerate().skip(1).any(|(i, s)| {
                !(header && i == 2) && (!s.starts_with('|') || cells(s).len() != width)
            })
        {
            return Err(COMPLEX);
        }
        // A span or repeat spec changes the logical grid. Do not confuse
        // ordinary emphasis or escaped pipes with cell specs.
        if rows[1..].iter().any(|line| {
            separators(line).skip(1).any(|i| {
                let spec = line[..i].split_whitespace().next_back().unwrap_or("");
                spec.starts_with(|c: char| c.is_ascii_digit() || c == '.')
                    && spec.contains(['+', '*'])
            })
        }) {
            return Err(COMPLEX);
        }
        let at = self.byte(self.editor.cursor()) - self.starts[line];
        let mut col = separators(rows[row])
            .take_while(|&i| i <= at)
            .count()
            .saturating_sub(1);
        let mut from = start;
        let mut prefix = String::new();
        let attrs = text[..start].lines().next_back().unwrap_or("");
        if attrs.starts_with('[') {
            if attrs.starts_with("[cols=\"") && attrs.ends_with("\"]") {
                let specs = &attrs[7..attrs.len() - 2];
                let mut cols = if specs == format!("{width}*") {
                    vec!["1"; width]
                } else {
                    specs.split(',').collect()
                };
                if cols.len() != width
                    || cols
                        .iter()
                        .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
                {
                    return Err(COMPLEX);
                }
                if matches!(op, Table::AddColumn | Table::RemoveColumn) {
                    if op == Table::AddColumn {
                        cols.insert(col + 1, "1");
                    } else {
                        cols.remove(col);
                    }
                    prefix = format!("[cols=\"{}\"]\n", cols.join(","));
                    from -= attrs.len() + 1;
                }
            } else if !matches!(attrs, "[%header]" | "[options=\"header\"]") {
                return Err(COMPLEX);
            }
        }
        let new_row = row_text(width, None);
        let mut output = Vec::new();
        match op {
            Table::AddRow => {
                row += if header && row == 1 { 2 } else { 1 };
                rows.insert(row, &new_row);
                col = 0;
            }
            Table::RemoveRow => {
                let first = if header {
                    3
                } else if attrs.contains("header") {
                    2
                } else {
                    1
                };
                if row < first {
                    return Err(Label(
                        "Строку заголовков нельзя удалить этой командой.",
                        "This command cannot delete the header row.",
                    ));
                }
                if rows.len() <= first + 1 {
                    return Err(LAST);
                }
                rows.remove(row);
                row = row.min(rows.len() - 1);
            }
            Table::AddColumn | Table::RemoveColumn => {
                if op == Table::RemoveColumn && width == 1 {
                    return Err(LAST);
                }
                for (i, s) in rows.iter().enumerate() {
                    if i == 0 || s.is_empty() {
                        output.push(s.to_string());
                        continue;
                    }
                    let mut marks = separators(s).skip(col);
                    let begin = marks.next().ok_or(COMPLEX)?;
                    let next = marks.next();
                    let mut changed = s.to_string();
                    match (op, next) {
                        (Table::AddColumn, Some(end)) => changed.insert_str(end, "| "),
                        (Table::AddColumn, None) => changed.push_str(" |"),
                        (_, Some(end)) => changed.replace_range(begin..end, ""),
                        (_, None) => {
                            changed.truncate(begin - usize::from(s[..begin].ends_with(' ')))
                        }
                    }
                    output.push(changed);
                }
                col = if op == Table::AddColumn {
                    col + 1
                } else {
                    col.min(width - 2)
                };
                rows = output.iter().map(String::as_str).collect();
            }
            _ => return Err(OUTSIDE),
        }
        let base = from + prefix.len() + rows[..row].iter().map(|s| s.len() + 1).sum::<usize>();
        let cell = cells(rows[row])[col].clone();
        let value = format!("{prefix}{}\n", rows.join("\n"));
        let result = self.change(text, from..end, value).ok_or(COMPLEX)?;
        self.select_bytes(base + cell.start, base + cell.end);
        self.reveal = true;
        Ok(result)
    }
}

fn separators(line: &str) -> impl Iterator<Item = usize> + '_ {
    line.match_indices('|')
        .map(|(i, _)| i)
        .filter(|&i| !line[..i].ends_with('\\'))
}

// Byte offsets of cell content, excluding the separator and padding.
fn cells(line: &str) -> Vec<Range<usize>> {
    let mut result = Vec::new();
    let mut start = None;
    for end in separators(line).chain(std::iter::once(line.len())) {
        if let Some(at) = start {
            let raw = &line[at..end];
            let value = raw.trim();
            let first = if value.is_empty() {
                at
            } else {
                at + raw.len() - raw.trim_start().len()
            };
            result.push(first..first + value.len());
        }
        start = Some(end + 1);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    #[test]
    fn english_table_header_is_selected() {
        let a = analyze("");
        let mut d = Document::new("");
        d.english_templates = true;
        d.update(Input::Table(Table::New), "", &a);
        let table = d.update(Input::Enter, "", &a).unwrap();
        assert_eq!(&table[d.range()], "Header 1");
        assert!(table.contains("|Header 1 |Header 2"));
    }

    #[test]
    fn picker_inserts_real_header_and_empty_cells() {
        let a = analyze("");
        let mut d = Document::new("");
        let mut s = String::new();
        for ch in "/таблица".chars() {
            s = d.update(Input::Type(ch.to_string()), &s, &a).unwrap();
        }
        assert!(d.update(Input::Enter, &s, &a).is_none());
        d.update(Input::Table(Table::Size(1, 1)), &s, &a);
        let table = d.update(Input::Enter, &s, &a).unwrap();
        assert_eq!(&table[d.range()], "Заголовок 1");
        let rendered = analyze(&table);
        assert_eq!(
            rendered.body.matches("<th ").count(),
            3,
            "{}",
            rendered.body
        );
        assert_eq!(
            rendered.body.matches("<td ").count(),
            9,
            "{}",
            rendered.body
        );
        assert_eq!(d.update(Input::Undo(false), &table, &a).unwrap(), s);
    }

    #[test]
    fn tab_handles_escaped_pipes_and_appends_one_row() {
        let s = "|===\n|Один |Два\n\n|а \\| б |в\n|===";
        let a = analyze(s);
        let mut d = Document::new(s);
        d.parsed();
        d.set_position(s.find("Два").unwrap());
        for (outdent, expected) in [
            (false, "а \\| б"),
            (true, "Два"),
            (false, "а \\| б"),
            (false, "в"),
        ] {
            assert!(d.update(Input::Tab { outdent }, s, &a).is_none());
            assert_eq!(&s[d.range()], expected);
        }
        let result = d.update(Input::Tab { outdent: false }, s, &a).unwrap();
        assert!(result.ends_with("|в\n| |\n|==="));
        let next = d.update(Input::Type("X".into()), &result, &a).unwrap();
        assert!(next.ends_with("|X |\n|==="));
    }

    #[test]
    fn column_commands_update_widths_and_undo_together() {
        let src = "[cols=\"1,2\"]\n|===\n|А |Б\n\n|1 |2\n|===";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.parsed();
        d.set_position(src.find("|1").unwrap() + 1);
        let added = d.update(Input::Table(Table::AddColumn), src, &a).unwrap();
        assert_eq!(added, "[cols=\"1,1,2\"]\n|===\n|А | |Б\n\n|1 | |2\n|===");
        assert_eq!(
            d.update(Input::Table(Table::RemoveColumn), &added, &a)
                .unwrap(),
            src
        );
        assert_eq!(d.update(Input::Undo(false), src, &a).unwrap(), added);
        assert_eq!(d.update(Input::Undo(false), &added, &a).unwrap(), src);
    }

    #[test]
    fn changing_columns_preserves_neighbouring_markup_and_spaces() {
        let src = "|===\n|  *А*   |Б\n|a \\| b  |c\n|===";
        let mut d = Document::new(src);
        d.set_position(src.find("*А").unwrap());
        let a = analyze(src);
        let next = d.update(Input::Table(Table::AddColumn), src, &a).unwrap();
        assert_eq!(next, "|===\n|  *А*   | |Б\n|a \\| b  | |c\n|===");
        assert_eq!(
            d.update(Input::Table(Table::RemoveColumn), &next, &a)
                .unwrap(),
            src
        );
    }

    #[test]
    fn keep_header_and_last_row_and_reject_spans() {
        let src = "|===\n|A\n\n|B\n|===";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.set_position(src.find('B').unwrap());
        for op in [Table::RemoveRow, Table::RemoveColumn] {
            assert!(d.update(Input::Table(op), src, &a).is_none());
            assert_eq!(d.table_notice, Some(LAST));
        }
        let next = d.update(Input::Table(Table::AddRow), src, &a).unwrap();
        assert_eq!(
            d.update(Input::Table(Table::RemoveRow), &next, &a).unwrap(),
            src
        );
        let bad = "|===\n|A |B\n\n2+|span\n|===";
        let mut d = Document::new(bad);
        d.set_position(6);
        assert!(
            d.update(Input::Table(Table::RemoveColumn), bad, &analyze(bad))
                .is_none()
        );
        assert_eq!(d.table_notice, Some(COMPLEX));
    }
}
