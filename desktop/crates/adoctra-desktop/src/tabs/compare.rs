//! Read-only comparison. Closing this view never resolves the conflict.
use super::{Event, File, Workspace, tr};
use crate::appearance::choose;
use iced::{
    Element, Font, Length, Task, color,
    widget::{Space, button, column, container, row, scrollable, text},
};
use similar::{ChangeTag, TextDiff};
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};

const PAGE: usize = 120;
const SCROLL: &str = "conflict-comparison";

#[derive(Debug)]
struct Line {
    old: Option<usize>,
    new: Option<usize>,
    tag: ChangeTag,
    content: String,
    unterminated: bool,
}
#[derive(Debug, Default)]
pub struct Changes {
    pages: Vec<Vec<Line>>,
    removed: usize,
    added: usize,
}

fn compare(disk: &str, editor: &str) -> Changes {
    let mut result = Changes::default();
    let diff = TextDiff::configure()
        .timeout(Duration::from_millis(750))
        .diff_lines(disk, editor);
    for group in diff.grouped_ops(3) {
        let mut lines = Vec::new();
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            match change.tag() {
                ChangeTag::Delete => result.removed += 1,
                ChangeTag::Insert => result.added += 1,
                ChangeTag::Equal => {}
            }
            lines.push(Line {
                old: change.old_index().map(|n| n + 1),
                new: change.new_index().map(|n| n + 1),
                tag: change.tag(),
                content: change.value().trim_end_matches('\n').to_owned(),
                unterminated: change.missing_newline(),
            });
            if lines.len() == PAGE {
                result.pages.push(std::mem::take(&mut lines));
            }
        }
        if !lines.is_empty() {
            result.pages.push(lines);
        }
    }
    result
}

#[derive(Clone, Debug)]
pub enum Action {
    Ready(Weak<()>, Result<Arc<Changes>, String>),
    Step(bool),
    Refresh,
}
pub(super) struct Dialog {
    base: Option<adoctra_git::Base>,
    token: Arc<()>,
    path: PathBuf,
    tab: u64,
    result: Option<Result<Arc<Changes>, String>>,
    page: usize,
    pub stale: bool,
}

impl Workspace {
    pub(super) fn compare(&mut self) -> Task<Event> {
        self.compare_base(None)
    }
    pub(super) fn compare_base(&mut self, base: Option<adoctra_git::Base>) -> Task<Event> {
        let tab = self.current();
        let Some(path) = tab.file.path.clone() else {
            return Task::none();
        };
        let source = base.map(|b| self.git.source(&path, b));
        let editor = tab.text.clone();
        let token = Arc::new(());
        let request = Arc::downgrade(&token);
        self.comparison = Some(Dialog {
            base,
            token,
            path: path.clone(),
            tab: tab.id,
            result: None,
            page: 0,
            stale: false,
        });
        Task::perform(
            blocking::unblock(move || {
                let original = if let (Some(source), Some(base)) = (source, base) {
                    super::git::read(&source, base)?.unwrap_or_default()
                } else {
                    File::read(path).map_err(|e| e.to_string())?.saved
                };
                Ok(Arc::new(compare(&original, &editor)))
            }),
            move |result| Event::Compare(Action::Ready(request.clone(), result)),
        )
    }
    pub(super) fn comparison_action(&mut self, action: Action) -> Task<Event> {
        let id = self.current().id;
        let Some(dialog) = self.comparison.as_mut().filter(|d| d.tab == id) else {
            return Task::none();
        };
        match action {
            Action::Refresh => {
                let base = dialog.base;
                return self.compare_base(base);
            }
            Action::Ready(token, result) if token.ptr_eq(&Arc::downgrade(&dialog.token)) => {
                dialog.result = Some(result)
            }
            Action::Step(back) => {
                let Some(Ok(changes)) = &dialog.result else {
                    return Task::none();
                };
                if back {
                    dialog.page = dialog.page.saturating_sub(1);
                } else if dialog.page + 1 < changes.pages.len() {
                    dialog.page += 1;
                }
                return iced::widget::operation::scroll_to(
                    SCROLL,
                    scrollable::AbsoluteOffset { x: 0., y: 0. },
                );
            }
            _ => {}
        }
        Task::none()
    }
}
impl Dialog {
    pub(super) fn invalidate(&mut self, tab: u64) {
        if self.tab == tab {
            self.stale = true;
        }
    }
    pub(super) fn view(&self) -> Element<'_, Event> {
        let mut body = column![
            row![
                text(tr("Сравнение версий", "Compare versions")).size(22),
                Space::new().width(Length::Fill),
                button(tr("Обновить", "Refresh"))
                    .style(button::secondary)
                    .on_press(Event::Compare(Action::Refresh)),
                button(tr("Назад", "Back")).on_press(Event::DismissDialog)
            ]
            .align_y(iced::Alignment::Center)
            .spacing(10),
            text(self.path.display().to_string()).size(14),
        ]
        .spacing(12);
        if self.stale {
            body = body.push(
                text(tr(
                    "Файл снова изменился. Обновите сравнение.",
                    "The file changed again. Refresh the comparison.",
                ))
                .color(choose(color!(0x945300), crate::appearance::WARNING)),
            );
        }
        let red = choose(color!(0x9d2933), color!(0xffb7bf));
        let green = choose(color!(0x146637), color!(0x94e4af));
        match &self.result {
            None => body = body.push(text(tr("Сравнение…", "Comparing…"))),
            Some(Err(e)) => {
                body = body.push(
                    text(ui_format!(
                        "Не удалось прочитать файл. {e}",
                        "Could not read the file. {e}"
                    ))
                    .color(red),
                )
            }
            Some(Ok(changes)) if changes.pages.is_empty() => {
                body = body.push(text(tr(
                    "Текст совпадает. Кодировка и тип перевода строк при сравнении не учитываются.",
                    "Text matches. Encoding and line ending style are ignored.",
                )))
            }
            Some(Ok(changes)) => {
                let total = changes.pages.len();
                let mut header = row![
                    text(format!(
                        "−{}  {}",
                        changes.removed,
                        match self.base {
                            Some(adoctra_git::Base::Head) => "HEAD".into(),
                            Some(adoctra_git::Base::Index) => tr("Индекс", "Index").into(),
                            Some(adoctra_git::Base::Commit(id)) =>
                                format!("{:.10}", id.to_string()),
                            None => tr("На диске", "On disk").to_owned(),
                        }
                    ))
                    .color(red),
                    text(format!(
                        "+{}  {}",
                        changes.added,
                        tr("В редакторе", "In editor")
                    ))
                    .color(green),
                    Space::new().width(Length::Fill)
                ]
                .align_y(iced::Alignment::Center)
                .spacing(12);
                if total > 1 {
                    header = header
                        .push(button("←").on_press_maybe(
                            (self.page > 0).then_some(Event::Compare(Action::Step(true))),
                        ))
                        .push(text(format!("{} / {}", self.page + 1, total)))
                        .push(button("→").on_press_maybe(
                            (self.page + 1 < total).then_some(Event::Compare(Action::Step(false))),
                        ));
                }
                let mut rows = column![];
                for line in &changes.pages[self.page] {
                    let (sign, bg) = match line.tag {
                        ChangeTag::Equal => (" ", iced::Color::TRANSPARENT),
                        ChangeTag::Insert => ("+", green.scale_alpha(0.13)),
                        ChangeTag::Delete => ("−", red.scale_alpha(0.13)),
                    };
                    let number = |n: Option<usize>| {
                        text(n.map(|i| i.to_string()).unwrap_or_default())
                            .font(Font::with_name("JetBrains Mono"))
                            .size(13)
                            .width(62)
                            .align_x(iced::alignment::Horizontal::Right)
                    };
                    let mut content = column![
                        text(&line.content)
                            .font(Font::with_name("JetBrains Mono"))
                            .size(15)
                            .wrapping(text::Wrapping::WordOrGlyph)
                    ];
                    if line.unterminated {
                        content = content.push(
                            text(tr(
                                "Нет перевода строки в конце файла",
                                "No newline at end of file",
                            ))
                            .size(12),
                        );
                    }
                    rows = rows.push(
                        container(
                            row![
                                number(line.old),
                                number(line.new),
                                text(sign).font(Font::with_name("JetBrains Mono")),
                                content.width(Length::Fill)
                            ]
                            .spacing(10),
                        )
                        .padding([4, 8])
                        .width(Length::Fill)
                        .style(move |_| container::background(bg)),
                    );
                }
                body = body
                    .push(header)
                    .push(scrollable(rows).id(SCROLL).height(Length::Fill));
            }
        }
        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(20)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_maps_unicode_lines_and_preserves_final_newlines() {
        assert!(compare("текст", "текст").pages.is_empty());
        let changes = compare("заголовок\nдиск\nконец\n", "заголовок\nправки\nконец");
        assert_eq!((changes.removed, changes.added), (2, 2));
        let lines = &changes.pages[0];
        assert_eq!((lines[1].old, lines[1].new), (Some(2), None));
        assert_eq!(lines[1].content, "диск");
        assert!(lines.last().unwrap().unterminated);
        assert_eq!(lines.last().unwrap().new, Some(3));
    }
    #[test]
    fn long_changes_have_bounded_pages() {
        let changes = compare("", &"строка\n".repeat(2 * PAGE + 1));
        assert_eq!(changes.pages.len(), 3);
        assert_eq!(changes.pages[2][0].new, Some(2 * PAGE + 1));
    }
}
