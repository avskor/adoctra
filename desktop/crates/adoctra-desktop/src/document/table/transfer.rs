use super::{ACTIONS, Analysis, Document, Input, Label, Message, Table, grid};
use iced::Task;

fn encode(rows: Vec<Vec<String>>, excel: bool) -> Result<String, Label> {
    let error = Label(
        "Не удалось преобразовать данные таблицы.",
        "Could not convert table data.",
    );
    let mut writer = csv::WriterBuilder::new()
        .delimiter(if excel { b'\t' } else { b',' })
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    for row in rows {
        writer
            .write_record(row.into_iter().map(|value| {
                let mut field = value.replace("\\|", "|");
                // Spreadsheet programs may evaluate text from an untrusted document.
                if field.starts_with(['=', '+', '-', '@']) && grid::number(&field).is_none() {
                    field.insert(0, '\'');
                }
                field
            }))
            .map_err(|_| error)?;
    }
    let bytes = writer.into_inner().map_err(|_| error)?;
    String::from_utf8(bytes).map_err(|_| error)
}

impl Document {
    pub fn table_transfer(
        &mut self,
        input: &Input,
        text: &str,
        analysis: &Analysis,
    ) -> Option<Task<Message>> {
        let op = match input {
            Input::Table(op) => *op,
            Input::Choose(i) if self.cell_menu.is_some() => ACTIONS.get(*i)?.0,
            Input::Enter => ACTIONS.get(self.cell_menu?)?.0,
            _ => return None,
        };
        if !matches!(op, Table::CopyTsv | Table::ExportCsv) {
            return None;
        }
        self.cell_menu = None;
        self.table_notice = None;
        let excel = op == Table::CopyTsv;
        Some(
            match self
                .grid(text, analysis)
                .and_then(|grid| encode(grid.rows, excel))
            {
                Ok(data) if excel => iced::clipboard::write(data),
                Ok(data) => Task::done(Message::TableCsv(data)),
                Err(e) => {
                    self.table_notice = Some(e);
                    Task::none()
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_and_csv_preserve_records_and_escape_spreadsheet_formulas() {
        let src = "|===\n|Имя |Цена\n\n|А\\|Б |-2,5\n|x \"y\" |=1+2\n|===";
        let mut doc = Document::new(src);
        let a = crate::analysis::analyze(src);
        doc.set_position(src.find("Цена").unwrap());
        let grid = doc.grid(src, &a).unwrap();
        assert_eq!(
            encode(grid.rows.clone(), true).unwrap(),
            "Имя\tЦена\r\nА|Б\t-2,5\r\n\"x \"\"y\"\"\"\t'=1+2\r\n"
        );
        assert_eq!(
            encode(grid.rows, false).unwrap(),
            "Имя,Цена\r\nА|Б,\"-2,5\"\r\n\"x \"\"y\"\"\",'=1+2\r\n"
        );
        let before = doc.range();
        assert!(
            doc.table_transfer(&Input::Table(Table::CopyTsv), src, &a)
                .is_some()
        );
        assert_eq!(doc.range(), before);
        assert!(doc.undo.is_empty());
    }
}
