//! Structural edits always use the local outline from the displayed revision.
use super::{App, Event, Message, Workspace, files, project, project_search, route, tr};
use crate::{
    analysis::{Analysis, Heading},
    document::{Input, Swap},
};
use iced::{
    Element, Task,
    widget::{button, container, row, text, tooltip},
};
use std::{
    io::{self, Write},
    ops::Range,
    path::Path,
};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Up,
    Down,
    Promote,
    Demote,
    Extract,
}

#[derive(Debug, Clone)]
pub struct Command {
    id: u64,
    revision: u64,
    index: usize,
    op: Op,
}

struct Branch<'a> {
    list: &'a [Heading],
    index: usize,
    after: usize,
    previous: Option<usize>,
}

impl<'a> Branch<'a> {
    fn new(list: &'a [Heading], index: usize) -> Option<Self> {
        let h = list.get(index)?;
        if h.level == 0 {
            return None;
        }
        let sibling = |other: &Heading| other.level == h.level && other.parent == h.parent;
        let after = index
            + 1
            + list[index + 1..]
                .iter()
                .take_while(|v| v.level > h.level)
                .count();
        let previous = list[..index]
            .iter()
            .rposition(|v| v.level <= h.level)
            .filter(|&i| sibling(&list[i]));
        Some(Self {
            list,
            index,
            after,
            previous,
        })
    }

    fn allows(&self, op: Op) -> bool {
        let h = &self.list[self.index];
        match op {
            Op::Up => self.previous.is_some(),
            Op::Down => self
                .list
                .get(self.after)
                .is_some_and(|v| v.level == h.level && v.parent == h.parent),
            Op::Promote => h.level > 1,
            Op::Demote => {
                self.previous.is_some()
                    && self.list[self.index..self.after]
                        .iter()
                        .all(|v| v.level < 5)
            }
            Op::Extract => true,
        }
    }

    fn edit(&self, src: &str, a: &Analysis, op: Op) -> Option<Input> {
        if !self.allows(op) {
            return None;
        }
        let range = self.range(src, a)?;
        let heading = a.line_starts[self.list[self.index].line];
        match op {
            Op::Up | Op::Down => {
                let up = op == Op::Up;
                let other = Self::new(self.list, if up { self.previous? } else { self.after })?
                    .range(src, a)?;
                let offset = heading - range.start;
                let (left, right) = if up { (other, range) } else { (range, other) };
                let gap = src.get(left.end..right.start)?;
                if !gap.trim().is_empty() {
                    return None;
                }
                let first = a.line_starts.partition_point(|&b| b <= left.start) - 1;
                let swap = Swap {
                    first,
                    left: src[left.clone()].lines().count(),
                    gap: gap.lines().count().saturating_sub(1),
                    right: src[right.clone()].lines().count(),
                };
                let cursor = left.start + offset + if up { 0 } else { right.len() + gap.len() };
                let value = format!("{}{}{}", &src[right.clone()], gap, &src[left.clone()]);
                Some(Input::Section {
                    range: left.start..right.end,
                    value,
                    cursor,
                    swap: Some(swap),
                })
            }
            Op::Promote | Op::Demote => {
                let mut value = String::new();
                let mut at = range.start;
                for h in &self.list[self.index..self.after] {
                    let pos = a.line_starts[h.line];
                    let marker = src[pos..].chars().next()?;
                    if !matches!(marker, '=' | '#') {
                        return None;
                    }
                    let count = src[pos..].chars().take_while(|&ch| ch == marker).count();
                    if count != usize::from(h.level) + 1
                        || !src[pos + count..].starts_with([' ', '\t'])
                    {
                        return None;
                    }
                    value.push_str(src.get(at..pos)?);
                    if op == Op::Demote {
                        value.push(marker);
                        at = pos;
                    } else {
                        at = pos + 1;
                    }
                }
                value.push_str(src.get(at..range.end)?);
                Some(Input::Section {
                    range,
                    value,
                    cursor: heading,
                    swap: None,
                })
            }
            Op::Extract => None,
        }
    }

    fn range(&self, src: &str, a: &Analysis) -> Option<Range<usize>> {
        let start = |i: usize| {
            self.list
                .get(i)
                .map_or(src.len(), |h| a.line_starts[h.start_line])
        };
        let from = start(self.index);
        let body = src
            .get(from..start(self.after))?
            .trim_end_matches(['\n', '\r']);
        // Never separate the two halves of a conditional.
        let mut depth = 0usize;
        for line in body.lines() {
            if line.starts_with("endif::") {
                depth = depth.checked_sub(1)?;
            } else if line.starts_with("ifeval::")
                || (line.starts_with("ifdef::") || line.starts_with("ifndef::"))
                    && line.trim_end().ends_with("[]")
            {
                depth += 1;
            }
        }
        (depth == 0 && !body.is_empty()).then_some(from..from + body.len())
    }
}

pub(crate) fn toolbar(app: &App, active: Option<usize>) -> Element<'static, Event> {
    let branch = active.and_then(|i| Branch::new(&app.analysis.outline, i));
    let tool = |op, label: &'static str, help: &'static str| {
        let event = branch
            .as_ref()
            .filter(|b| !app.parsing && b.allows(op))
            .map(|b| {
                Event::Section(Command {
                    id: app.id,
                    revision: app.revision,
                    index: b.index,
                    op,
                })
            });
        tooltip(
            button(text(label).size(14))
                .padding([4, 6])
                .style(button::secondary)
                .on_press_maybe(event),
            text(help).size(13),
            tooltip::Position::Top,
        )
        .style(container::rounded_box)
    };
    container(
        row![
            tool(
                Op::Up,
                "↑",
                tr("Переместить раздел вверх", "Move section up")
            ),
            tool(
                Op::Down,
                "↓",
                tr("Переместить раздел вниз", "Move section down")
            ),
            tool(
                Op::Promote,
                "←",
                tr("Повысить уровень раздела", "Promote section")
            ),
            tool(
                Op::Demote,
                "→",
                tr("Понизить уровень раздела", "Demote section")
            ),
            tool(
                Op::Extract,
                tr("В файл…", "Extract…"),
                tr(
                    "Вынести раздел в новый файл",
                    "Extract section to a new file"
                )
            )
        ]
        .spacing(3),
    )
    .padding(5)
    .into()
}

fn extract(src: &str, range: Range<usize>, source: &Path, target: &Path) -> io::Result<Input> {
    let invalid = || {
        io::Error::other(tr(
            "Выберите новый файл AsciiDoc в папке документа или её подпапке.",
            "Choose a new AsciiDoc file in the document folder or a subfolder.",
        ))
    };
    let base = adoctra_host::canonicalize(source.parent().ok_or_else(invalid)?)?;
    let dir = adoctra_host::canonicalize(target.parent().ok_or_else(invalid)?)?;
    if !dir.starts_with(&base) || !project_search::document(target) {
        return Err(invalid());
    }
    let path = dir.join(target.file_name().ok_or_else(invalid)?);
    let name = files::reference_path(Some(&base), &path).ok_or_else(invalid)?;
    let body = &src[range.clone()];
    if dir != base && body.lines().any(|l| l.starts_with("include::")) {
        return Err(io::Error::other(tr(
            "В разделе есть include. Выберите папку исходного документа, чтобы сохранить относительные пути.",
            "This section contains includes. Use the source folder to preserve relative paths.",
        )));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
    tmp.write_all(body.as_bytes())?;
    tmp.write_all(b"\n")?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(Input::Section {
        cursor: range.start,
        range,
        value: format!("include::{name}[]"),
        swap: None,
    })
}

impl Workspace {
    pub(super) fn edit_section(
        &mut self,
        cmd: Command,
        target: Option<std::path::PathBuf>,
    ) -> Task<Event> {
        let app = self.current();
        if app.id != cmd.id
            || app.revision != cmd.revision
            || app.parsing
            || app.book_tree
            || app.document.is_none()
            || app.prompting()
        {
            return Task::none();
        }
        let Some(branch) = Branch::new(&app.analysis.outline, cmd.index) else {
            return Task::none();
        };
        let input = if cmd.op == Op::Extract {
            let Some(source) = app.file.path.as_deref() else {
                self.tabs[self.active].file.error = Some(
                    tr(
                        "Сначала сохраните исходный документ.",
                        "Save the source document first.",
                    )
                    .into(),
                );
                return Task::none();
            };
            let Some(range) = branch.range(&app.text, &app.analysis) else {
                return self.unsupported_section();
            };
            let Some(mut target) = target else {
                let dialog = app
                    .file
                    .dialog()
                    .set_title(tr(
                        "Вынести раздел в новый файл",
                        "Extract section to new file",
                    ))
                    .set_file_name("section.adoc");
                return self.destination(dialog, move |path| Event::Extract(cmd.clone(), path));
            };
            if target.extension().is_none() {
                target.set_extension("adoc");
            }
            if self.index_of_path(&target).is_some() {
                self.tabs[self.active].file.error = Some(
                    tr(
                        "Файл уже открыт. Выберите новое имя.",
                        "File already open. Choose a new name.",
                    )
                    .into(),
                );
                return Task::none();
            }
            match extract(&app.text, range, source, &target) {
                Ok(input) => input,
                Err(e) => {
                    self.tabs[self.active].file.error = Some(ui_format!(
                        "Не удалось вынести раздел. {e}",
                        "Could not extract section. {e}"
                    ));
                    return Task::none();
                }
            }
        } else {
            let Some(input) = branch.edit(&app.text, &app.analysis, cmd.op) else {
                return self.unsupported_section();
            };
            input
        };
        let task = route(
            cmd.id,
            self.tabs[self.active].update(Message::Document(input)),
        );
        if cmd.op == Op::Extract && self.project.root.is_some() {
            Task::batch([task, self.project.update(project::Command::Refresh)])
        } else {
            task
        }
    }

    fn unsupported_section(&mut self) -> Task<Event> {
        self.tabs[self.active].file.error = Some(
            tr(
                "Проверьте уровни заголовков и границы условных блоков раздела.",
                "Check heading levels and conditional boundaries in this section.",
            )
            .into(),
        );
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::{analyze, analyze_file},
        document::Document,
    };
    use std::fs;

    const SRC: &str = "= Книга\n\n== А\n\nТекст\n\n[[sec]]\n== Б\n\n=== В\n\n----\n== Код\n----\n\n[#end]\n== Г\n\nКонец";

    #[test]
    fn move_keeps_children_anchors_bookmarks_and_undo() {
        for src in [SRC.to_string(), SRC.replace('\n', "\r\n") + "\r\n"] {
            let a = analyze(&src);
            let mut d = Document::new(&src);
            d.bookmarks.extend([4, 9, 16]);
            let cmd = Branch::new(&a.outline, 2)
                .unwrap()
                .edit(&src, &a, Op::Up)
                .unwrap();
            let moved = d.update(cmd, &src, &a).unwrap();
            let normalized = moved.replace("\r\n", "\n");
            assert_eq!(
                normalized.trim_end(),
                "= Книга\n\n[[sec]]\n== Б\n\n=== В\n\n----\n== Код\n----\n\n== А\n\nТекст\n\n[#end]\n== Г\n\nКонец"
            );
            assert_eq!(moved.ends_with('\n'), src.ends_with('\n'));
            assert_eq!(d.line(), 3);
            assert_eq!(d.bookmarks.iter().copied().collect::<Vec<_>>(), [5, 13, 16]);
            let b = analyze(&moved);
            let cmd = Branch::new(&b.outline, 1)
                .unwrap()
                .edit(&moved, &b, Op::Down)
                .unwrap();
            let mut other = Document::new(&moved);
            assert_eq!(other.update(cmd, &moved, &b).unwrap(), src);
            assert_eq!(d.update(Input::Undo(false), &moved, &b).unwrap(), src);
            assert_eq!(d.bookmarks.iter().copied().collect::<Vec<_>>(), [4, 9, 16]);
        }
    }

    #[test]
    fn moves_the_final_section_without_adding_a_newline() {
        let a = analyze(SRC);
        let mut d = Document::new(SRC);
        let cmd = Branch::new(&a.outline, 4)
            .unwrap()
            .edit(SRC, &a, Op::Up)
            .unwrap();
        let moved = d.update(cmd, SRC, &a).unwrap();
        assert!(moved.contains("[#end]\n== Г\n\nКонец\n\n[[sec]]\n== Б"));
        assert!(moved.ends_with("== Код\n----"));
        assert_eq!(moved.lines().nth(d.line()), Some("== Г"));
    }

    #[test]
    fn a_conditional_cannot_be_split_across_files() {
        let s = "= Book\n:flag:\n\nifdef::flag[]\n== Title\n\nContent\nendif::[]";
        let a = analyze(s);
        let section = Branch::new(&a.outline, 1).unwrap();
        assert!(section.range(s, &a).is_none());
    }

    #[test]
    fn levels_change_only_real_headings_and_respect_limits() {
        let a = analyze(SRC);
        let mut d = Document::new(SRC);
        assert!(Branch::new(&a.outline, 0).is_none());
        let first = Branch::new(&a.outline, 1).unwrap();
        for op in [Op::Up, Op::Demote, Op::Promote] {
            assert!(!first.allows(op));
        }
        let cmd = Branch::new(&a.outline, 2)
            .unwrap()
            .edit(SRC, &a, Op::Demote)
            .unwrap();
        let deeper = d.update(cmd, SRC, &a).unwrap();
        assert_eq!(
            deeper,
            SRC.replace("== Б", "=== Б").replace("=== В", "==== В")
        );
        let b = analyze(&deeper);
        let cmd = Branch::new(&b.outline, 2)
            .unwrap()
            .edit(&deeper, &b, Op::Promote)
            .unwrap();
        assert_eq!(d.update(cmd, &deeper, &b).unwrap(), SRC);
        let deep = analyze("= T\n\n== A\n\n== B\n\n=== C\n\n==== D\n\n===== E\n\n====== F");
        assert!(!Branch::new(&deep.outline, 2).unwrap().allows(Op::Demote));
    }

    #[test]
    fn extract_uses_live_text_without_overwriting_and_undo_keeps_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("main.adoc");
        let chapters = dir.path().join("chapters");
        fs::create_dir(&chapters).unwrap();
        let target = chapters.join("part.adoc");
        fs::write(&source, "old").unwrap();
        let a = analyze(SRC);
        let range = Branch::new(&a.outline, 2).unwrap().range(SRC, &a).unwrap();
        let cmd = extract(SRC, range.clone(), &source, &target).unwrap();
        let mut d = Document::new(SRC);
        let next = d.update(cmd, SRC, &a).unwrap();
        assert_eq!(
            next,
            "= Книга\n\n== А\n\nТекст\n\ninclude::chapters/part.adoc[]\n\n[#end]\n== Г\n\nКонец"
        );
        let b = analyze_file(&next, Some(&source), Default::default());
        assert!(b.body.contains("Код"), "{}", b.body);
        assert_eq!(d.update(Input::Undo(false), &next, &b).unwrap(), SRC);
        assert_eq!(fs::read_to_string(&source).unwrap(), "old");
        assert!(extract(SRC, 0..1, &source, &target).is_err());
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            format!("{}\n", &SRC[range])
        );
        assert!(extract(SRC, 0..1, &target, &dir.path().join("outside.adoc")).is_err());
    }
}
