//! The outline is a view of the last parse. Its branch state is independent
//! of source folding. All destinations refer to logical source lines.
use crate::appearance;
use crate::i18n::tr;
use crate::{App, Input, Message, analysis::Heading, menu::Action, preview::Command, tabs::Event};
use iced::{
    Color, Element, Length, Task,
    widget::{Space, button, column, container, row, scrollable, text, tooltip},
};
use std::collections::HashSet;
use unicode_segmentation::UnicodeSegmentation;

pub const HEIGHT: f32 = 30.;
const ROW: f32 = 28.;
fn muted() -> Color {
    appearance::choose(Color::from_rgb8(83, 99, 120), appearance::MUTED)
}
fn accent() -> Color {
    appearance::choose(Color::from_rgb8(31, 83, 157), appearance::ACCENT)
}
fn bg() -> Color {
    appearance::choose(Color::from_rgb8(245, 247, 250), appearance::PANEL)
}

#[derive(Default)]
pub struct State {
    closed: HashSet<usize>,
    offset: f32,
}

impl State {
    pub fn reconcile(&mut self, old: &[Heading], new: &[Heading]) {
        self.closed.retain(|&i| {
            old.get(i)
                .zip(new.get(i))
                .is_some_and(|(a, b)| a.title == b.title && a.parent == b.parent)
        });
    }

    fn visible<'a>(&'a self, list: &'a [Heading]) -> impl Iterator<Item = usize> + 'a {
        let mut hidden = None;
        list.iter().enumerate().filter_map(move |(i, h)| {
            if hidden.is_some_and(|depth| h.depth > depth) {
                return None;
            }
            hidden = self.closed.contains(&i).then_some(h.depth);
            Some(i)
        })
    }
}

#[derive(Clone, Debug)]
pub enum Navigation {
    Go { revision: u64, line: usize },
    BookGo { revision: u64, index: usize },
    Toggle(usize),
    Scroll(f32),
}

fn label(title: &str, limit: usize) -> Element<'_, Event> {
    let mut value: String = title.graphemes(true).take(limit).collect();
    if value.len() < title.len() {
        value.push('…');
    }
    container(text(value).size(13).wrapping(text::Wrapping::None))
        .clip(true)
        .center_y(ROW)
        .into()
}

impl crate::analysis::Analysis {
    pub fn headings(&self, book: bool) -> &[Heading] {
        if book {
            self.book.as_ref().map_or(&[], |m| m.outline.as_slice())
        } else {
            &self.outline
        }
    }
}
impl App {
    fn headings(&self) -> &[Heading] {
        self.analysis.headings(self.book_tree)
    }
    fn heading_action(&self, index: usize) -> Event {
        if self.book_tree {
            self.nav(Navigation::BookGo {
                revision: self.revision,
                index,
            })
        } else {
            self.go(self.headings()[index].line)
        }
    }
    pub fn navigate(&mut self, cmd: Navigation) -> Task<Message> {
        match cmd {
            Navigation::BookGo { .. } => return Task::none(),
            Navigation::Toggle(i) => {
                if !self.navigation.closed.remove(&i) {
                    self.navigation.closed.insert(i);
                }
            }
            Navigation::Scroll(y) => self.navigation.offset = y,
            Navigation::Go { revision, line } => {
                if revision != self.revision || self.parsing {
                    return Task::none();
                }
                return self.go_to((line, 0));
            }
        }
        Task::none()
    }

    pub fn go_to(&mut self, (line, col): (usize, usize)) -> Task<Message> {
        // Reveal even if only the column changes after manual preview scrolling.
        if self.cursor_line == line
            && let Some(&byte) = self.analysis.line_starts.get(line)
        {
            self.send(Command::Reveal(byte));
        }
        self.move_source(line, col)
    }

    pub fn move_source(&mut self, line: usize, col: usize) -> Task<Message> {
        if self.document.is_some() {
            return self.update(Message::Document(Input::GoTo(line, col)));
        }
        let task = self.editor.set_cursor(line, col);
        self.follow_cursor();
        task.map(Message::Editor)
    }

    fn nav(&self, cmd: Navigation) -> Event {
        Event::Tab(self.id, Message::Navigate(cmd))
    }
    fn go(&self, line: usize) -> Event {
        self.nav(Navigation::Go {
            revision: self.revision,
            line,
        })
    }
    pub fn heading(&self) -> Option<usize> {
        if self.book_tree {
            return self.analysis.book.as_ref()?.heading(self.cursor_line);
        }
        self.analysis
            .outline
            .partition_point(|h| h.line <= self.cursor_line)
            .checked_sub(1)
    }
    fn path(&self) -> Vec<usize> {
        let list = self.headings();
        let mut path: Vec<_> = std::iter::successors(self.heading(), |&i| list[i].parent).collect();
        path.reverse();
        path
    }

    fn tree_id(&self) -> String {
        format!("outline-{}", self.id)
    }

    pub fn follow_heading(&mut self) -> Task<Message> {
        for &i in self.path().iter().rev().skip(1) {
            self.navigation.closed.remove(&i);
        }
        let Some(active) = self.heading() else {
            return Task::none();
        };
        let top = self
            .navigation
            .visible(self.headings())
            .take_while(|&i| i < active)
            .count() as f32
            * ROW;
        let height = self.window.height.max(ROW);
        let y = self
            .navigation
            .offset
            .clamp((top + ROW - height).max(0.), top);
        if y == self.navigation.offset {
            return Task::none();
        }
        self.navigation.offset = y;
        self.restore_tree()
    }

    pub fn restore_tree(&self) -> Task<Message> {
        iced::widget::operation::scroll_to(
            self.tree_id(),
            scrollable::AbsoluteOffset {
                x: 0.,
                y: self.navigation.offset,
            },
        )
    }

    pub fn sidebar<'a>(
        &'a self,
        width: f32,
        has_antora: bool,
        antora: bool,
        files: Option<Element<'a, Event>>,
    ) -> Element<'a, Event> {
        let project = files.is_some();
        let tab = |label: &'static str, selected: bool, action| {
            button(
                text(label)
                    .size(13)
                    .color(if selected { accent() } else { muted() }),
            )
            .padding([3, 6])
            .style(move |theme, status| {
                let mut style = button::text(theme, status);
                if selected {
                    style.background = Some(
                        appearance::choose(Color::from_rgb8(216, 231, 251), appearance::HOVER)
                            .into(),
                    );
                }
                style
            })
            .on_press(Event::Menu(action))
        };
        let title = container(
            row![
                tab(tr("Файлы", "Files"), project && !antora, Action::Files),
                tab(
                    tr("Структура", "Outline"),
                    !project && !self.book_tree,
                    Action::Outline
                ),
                has_antora.then(|| tab("Antora", antora, Action::Antora)),
                self.book.as_ref().map(|_| tab(
                    tr("Книга", "Book"),
                    !project && self.book_tree,
                    Action::BookOutline
                )),
                Space::new().width(Length::Fill),
                button("×")
                    .padding([0, 8])
                    .style(button::text)
                    .on_press(Event::Menu(if antora {
                        Action::Antora
                    } else if project {
                        Action::Files
                    } else if self.book_tree {
                        Action::BookOutline
                    } else {
                        Action::Outline
                    }))
            ]
            .align_y(iced::Alignment::Center),
        )
        .center_y(HEIGHT)
        .padding([0, 4]);
        let tree = files.unwrap_or_else(|| self.outline(width));
        container(column![title, tree])
            .width(width)
            .height(Length::Fill)
            .clip(true)
            .style(|_| container::background(bg()))
            .into()
    }
    fn outline(&self, width: f32) -> Element<'_, Event> {
        let list = self.headings();
        let mut entries = column![].width(Length::Fill);
        if list.is_empty() {
            entries = entries.push(
                container(
                    text(if self.book_tree && self.parsing {
                        tr("Загрузка оглавления…", "Loading book outline…")
                    } else if self.book_tree && self.analysis.book.is_none() {
                        tr(
                            "Файл не входит в книгу или книга недоступна",
                            "File outside book or book unavailable",
                        )
                    } else {
                        tr("Нет заголовков", "No headings")
                    })
                    .size(13)
                    .color(muted()),
                )
                .padding(12),
            );
        }
        let active = self
            .path()
            .into_iter()
            .find(|i| self.navigation.closed.contains(i))
            .or(self.heading());
        for i in self.navigation.visible(list) {
            let h = &list[i];
            let indent = 6. + h.depth as f32 * 13.;
            let branch = list.get(i + 1).is_some_and(|next| next.parent == Some(i));
            let arrow: Element<'_, Event> = if branch {
                button(
                    text(if self.navigation.closed.contains(&i) {
                        "▸"
                    } else {
                        "▾"
                    })
                    .size(15)
                    .color(muted()),
                )
                .width(22)
                .height(ROW)
                .padding([3, 5])
                .style(button::text)
                .on_press(self.nav(Navigation::Toggle(i)))
                .into()
            } else {
                Space::new().width(22).into()
            };
            let selected = active == Some(i);
            let name = button(label(
                &h.title,
                ((width - indent - 44.) / 8.).max(3.) as usize,
            ))
            .padding(0)
            .height(ROW)
            .width(Length::Fill)
            .style(move |theme, status| {
                let mut style = button::text(theme, status);
                style.text_color = if selected {
                    accent()
                } else {
                    appearance::choose(Color::from_rgb8(43, 55, 72), appearance::TEXT)
                };
                if status == button::Status::Hovered {
                    style.background = Some(
                        appearance::choose(Color::from_rgb8(224, 233, 245), appearance::RAISED)
                            .into(),
                    );
                }
                style
            })
            .on_press(self.heading_action(i));
            let item = row![
                Space::new().width(indent),
                arrow,
                tooltip(
                    name,
                    text(h.destination.as_ref().map_or_else(
                        || h.title.clone(),
                        |d| format!("{} · {}:{}", h.title, d.path.display(), h.line + 1)
                    ))
                    .size(13),
                    tooltip::Position::Right
                )
                .style(container::rounded_box)
            ];
            entries = entries.push(container(item).width(Length::Fill).height(ROW).style(
                move |_| {
                    container::background(if selected {
                        appearance::choose(Color::from_rgb8(216, 231, 251), appearance::HOVER)
                    } else {
                        bg()
                    })
                },
            ));
        }
        let id = self.id;
        let tree = scrollable(entries)
            .id(self.tree_id())
            .height(Length::Fill)
            .on_scroll(move |vp| {
                Event::Tab(
                    id,
                    Message::Navigate(Navigation::Scroll(vp.absolute_offset().y)),
                )
            });
        if self.document.is_some() && !self.book_tree {
            return column![tree, crate::tabs::sections::toolbar(self, active)].into();
        }
        tree.into()
    }

    pub fn breadcrumbs(&self, hidden: bool) -> Element<'_, Event> {
        let mut bar = row![].align_y(iced::Alignment::Center).spacing(4);
        if hidden {
            bar = bar.push(
                button(text(tr("Структура", "Outline")).size(13))
                    .padding([2, 6])
                    .style(button::text)
                    .on_press(Event::Menu(Action::Outline)),
            );
        }
        let antora = self.file.images.antora.as_ref().and_then(|cat| {
            let item = cat.items.get(self.file.path.as_ref()?)?;
            let component = cat.components.get(item.component)?;
            let name = if component.title.is_empty() {
                &component.name
            } else {
                &component.title
            };
            Some(format!("{}  ›  {}  ›  {}", name, item.module, item.file))
        });
        if let Some(label) = &antora {
            bar = bar.push(
                text(label.clone())
                    .size(13)
                    .color(muted())
                    .wrapping(text::Wrapping::None),
            );
        }
        let path = self.path();
        if path.is_empty() && antora.is_none() {
            bar = bar.push(text(self.display_name()).size(13).color(muted()));
        }
        let chars = (((self.window.width - if hidden { 115. } else { 20. })
            / path.len().max(1) as f32
            - 24.)
            / 8.)
            .clamp(4., 56.) as usize;
        for (pos, i) in path.into_iter().enumerate() {
            let h = &self.headings()[i];
            if pos > 0 || hidden || antora.is_some() {
                bar = bar.push(text("›").color(muted()));
            }
            bar = bar.push(
                button(label(&h.title, chars))
                    .padding([0, 4])
                    .style(button::text)
                    .on_press(self.heading_action(i)),
            );
        }
        container(bar)
            .clip(true)
            .center_y(HEIGHT)
            .width(Length::Fill)
            .padding([0, 8])
            .style(|_| container::background(bg()))
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use std::sync::Arc;
    const SOURCE: &str = "= Книга\n\n== Первая\n\nТекст\n\n[[sec]]\n=== Подраздел\n\n----\n== Не раздел\n----\n\n== Вторая\n\nТекст";
    fn loaded(document: bool) -> App {
        let (mut t, _) = App::with_mode(SOURCE.into(), document);
        let _ = t.update(Message::Parsed {
            revision: 1,
            analysis: Arc::new(analyze(SOURCE)),
            ms: 1.,
        });
        t
    }

    #[test]
    fn tree_and_path_are_derived_from_sections_only() {
        let mut t = loaded(true);
        assert_eq!(
            t.analysis
                .outline
                .iter()
                .map(|h| (h.line, h.parent))
                .collect::<Vec<_>>(),
            [(0, None), (2, Some(0)), (7, Some(1)), (13, Some(0))]
        );
        let _ = t.navigate(Navigation::Toggle(1));
        assert_eq!(
            t.navigation
                .visible(&t.analysis.outline)
                .collect::<Vec<_>>(),
            [0, 1, 3]
        );
        t.cursor_line = 11;
        assert_eq!(t.path(), [0, 1, 2]);
        t.cursor_line = 14;
        assert_eq!(t.path(), [0, 3]);
    }

    #[test]
    fn jump_reveals_folded_source_and_does_not_edit_it() {
        for document in [true, false] {
            let mut t = loaded(document);
            if document {
                let _ = t.update(Message::Document(Input::Fold(2)));
                let _ = t.update(Message::Document(Input::Find(crate::Find::Open)));
            }
            let _ = t.navigate(Navigation::Go {
                revision: 1,
                line: 7,
            });
            assert_eq!(t.cursor_line, 7);
            assert_eq!(t.path(), [0, 1, 2]);
            if let Some(d) = &t.document {
                assert_eq!(d.position().0, 8);
                assert!(!d.search.open);
            }
            let _ = t.navigate(Navigation::Go {
                revision: 0,
                line: 13,
            });
            assert_eq!(t.cursor_line, 7);
            assert!(!t.file.dirty);
            assert_eq!(t.text, SOURCE);
        }
    }
}
