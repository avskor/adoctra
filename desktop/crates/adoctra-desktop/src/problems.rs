//! The document owns parse diagnostics. Project issues come from the workspace.
use crate::appearance;
use crate::i18n::tr;
use crate::{App, Message, analysis::Mark};
use adoctra_core::Severity;
use iced::{
    Color, Element, Length, Task,
    widget::{button, column, container, row, scrollable, text},
};

#[derive(Debug, Clone, Copy)]
pub enum Problems {
    Toggle,
    Scope(bool),
    ProjectSpelling,
    Typo(bool),
    ProjectGo { revision: u64, index: usize },
    Go { revision: u64, index: usize },
    Next(bool),
}

impl Mark {
    pub fn color(&self) -> Color {
        match self.severity {
            Severity::Error => appearance::choose(Color::from_rgb8(192, 45, 38), appearance::ERROR),
            Severity::Warning => {
                appearance::choose(Color::from_rgb8(160, 94, 0), appearance::WARNING)
            }
            Severity::Info => appearance::choose(Color::from_rgb8(38, 93, 170), appearance::ACCENT),
        }
    }

    pub fn level(&self) -> &'static str {
        match self.severity {
            Severity::Error => tr("Ошибка", "Error"),
            Severity::Warning => tr("Предупреждение", "Warning"),
            Severity::Info => tr("Информация", "Information"),
        }
    }
}

impl App {
    pub fn problems_height(&self) -> f32 {
        if self.problems_open {
            (self.window.height * 0.28).floor().min(210.)
        } else {
            0.
        }
    }

    pub fn problems(&mut self, action: Problems) -> Task<Message> {
        let marks = &self.analysis.marks;
        let index = match action {
            Problems::Scope(_) | Problems::ProjectSpelling | Problems::ProjectGo { .. } => {
                return Task::none();
            }
            Problems::Toggle => {
                self.problems_open = !self.problems_open;
                self.render_document();
                self.send_viewport();
                return Task::none();
            }
            _ if self.parsing || marks.is_empty() => return Task::none(),
            Problems::Go { revision, index } => {
                if revision != self.revision {
                    return Task::none();
                }
                index
            }
            Problems::Typo(back) => {
                let Some(doc) = &self.document else {
                    return Task::none();
                };
                let position = doc.char_position();
                let mut candidates = marks.iter().enumerate().filter(|(_, m)| m.spelling);
                let found = if back {
                    candidates
                        .clone()
                        .rev()
                        .find(|(_, m)| m.start < position)
                        .or_else(|| candidates.next_back())
                } else {
                    candidates
                        .clone()
                        .find(|(_, m)| m.start > position)
                        .or_else(|| candidates.next())
                };
                let Some((index, _)) = found else {
                    return Task::none();
                };
                index
            }
            Problems::Next(back) => {
                let position = self
                    .document
                    .as_ref()
                    .map_or_else(|| self.editor.cursor_position(), |doc| doc.char_position());
                if back {
                    marks
                        .partition_point(|m| m.start < position)
                        .checked_sub(1)
                        .unwrap_or(marks.len() - 1)
                } else {
                    marks.partition_point(|m| m.start <= position) % marks.len()
                }
            }
        };
        let Some(mark) = marks.get(index) else {
            return Task::none();
        };
        self.go_to(mark.start)
    }

    pub fn problems_button(&self, project_count: Option<usize>) -> Element<'_, Message> {
        let count = project_count.unwrap_or(self.analysis.marks.len());
        // Keep the last count and list stable while the next parse is running.
        let label = ui_format!("Проблемы  {count}", "Problems  {count}");
        button(text(label).size(13))
            .style(button::text)
            .on_press(Message::Problems(Problems::Toggle))
            .into()
    }

    pub fn problems_panel<'a>(
        &'a self,
        project: Option<&'a crate::tabs::diagnostics::State>,
    ) -> Element<'a, Message> {
        let mut heading = row![].spacing(8);
        if let Some(state) = project {
            let links = state.active && !state.spelling;
            for (active, label, cmd) in [
                (
                    !state.active,
                    tr("Документ", "Document").to_owned(),
                    Problems::Scope(false),
                ),
                (
                    links,
                    if links {
                        state.label()
                    } else {
                        tr("Проект", "Project").into()
                    },
                    Problems::Scope(true),
                ),
                (
                    state.spelling,
                    if state.spelling {
                        state.label()
                    } else {
                        tr("Орфография проекта", "Project spelling").into()
                    },
                    Problems::ProjectSpelling,
                ),
            ] {
                heading = heading.push(
                    button(text(label).size(14))
                        .padding([2, 8])
                        .style(if active {
                            button::primary
                        } else {
                            button::text
                        })
                        .on_press(Message::Problems(cmd)),
                );
            }
        } else {
            heading = heading.push(text(tr("Проблемы", "Problems")).size(14));
        }
        let heading = heading
            .push(iced::widget::Space::new().width(Length::Fill))
            .push(
                button("×")
                    .padding([0, 8])
                    .style(button::text)
                    .on_press(Message::Problems(Problems::Toggle)),
            )
            .align_y(iced::Alignment::Center);
        let mut items = column![].width(Length::Fill);
        if let Some(state) = project.filter(|s| s.active) {
            items = state.items();
        } else if self.analysis.marks.is_empty() {
            let message = if self.parsing && self.analysis.line_starts.is_empty() {
                tr("Проверка документа…", "Checking document…")
            } else {
                tr("Проблем не найдено", "No problems found")
            };
            items = items.push(container(text(message).size(13)).padding(8));
        } else {
            for (index, m) in self.analysis.marks.iter().enumerate() {
                let col = if self.document.is_some() {
                    m.display_col
                } else {
                    m.start.1
                };
                let label = row![
                    text(m.level()).size(13).color(m.color()).width(135),
                    text(format!("{}:{}", m.start.0 + 1, col + 1))
                        .size(13)
                        .color(appearance::choose(
                            Color::from_rgb8(76, 92, 115),
                            appearance::MUTED
                        ))
                        .width(85),
                    text(&m.message).size(13).width(Length::Fill)
                ];
                items = items.push(
                    button(label)
                        .width(Length::Fill)
                        .padding([6, 8])
                        .style(|theme, status| {
                            let mut style = button::text(theme, status);
                            if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                                style.background = Some(
                                    appearance::choose(
                                        Color::from_rgb8(220, 232, 248),
                                        appearance::HOVER,
                                    )
                                    .into(),
                                );
                            }
                            style
                        })
                        .on_press_maybe((!self.parsing).then_some(Message::Problems(
                            Problems::Go {
                                revision: self.revision,
                                index,
                            },
                        ))),
                );
            }
        }
        container(column![heading, scrollable(items).height(Length::Fill)].spacing(4))
            .padding([6, 12])
            .height(self.problems_height())
            .width(Length::Fill)
            .style(|_| {
                container::background(appearance::choose(
                    Color::from_rgb8(244, 247, 251),
                    appearance::PANEL,
                ))
            })
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Input, analysis::analyze};
    use std::sync::Arc;

    fn loaded(document: bool) -> App {
        let src = "= Заголовок\n\n== Начало\n\nПривет <<missing>>.\n\n== Далее\n\nСм. <<nowhere>>.";
        let (mut t, _) = App::with_mode(src.into(), document);
        let _ = t.update(Message::Parsed {
            revision: 1,
            analysis: Arc::new(analyze(src)),
            ms: 1.,
        });
        assert_eq!(t.analysis.marks.len(), 2);
        t
    }

    #[test]
    fn spelling_navigation_skips_unrelated_marks_and_wraps() {
        let mut app = loaded(true);
        let _ = app.problems(Problems::Typo(false));
        assert_eq!(app.document.as_ref().unwrap().char_position(), (0, 0));
        Arc::make_mut(&mut app.analysis).marks[1].spelling = true;
        for back in [false, true] {
            let _ = app.problems(Problems::Typo(back));
            assert_eq!(app.document.as_ref().unwrap().char_position(), (8, 4));
        }
    }

    #[test]
    fn jump_uses_character_columns_and_cycles_in_both_editors() {
        for document in [true, false] {
            let mut t = loaded(document);
            let initial = t.preview_size();
            let _ = t.problems(Problems::Toggle);
            assert!(t.preview_size().1 < initial.1);
            if document {
                let _ = t.update(Message::Document(Input::Fold(2)));
            }
            for (back, expected) in [
                (false, (4, 7)),
                (false, (8, 4)),
                (false, (4, 7)),
                (true, (8, 4)),
            ] {
                let _ = t.problems(Problems::Next(back));
                let pos = t
                    .document
                    .as_ref()
                    .map_or_else(|| t.editor.cursor_position(), |d| d.char_position());
                assert_eq!(pos, expected);
            }
            let _ = t.problems(Problems::Go {
                revision: 0,
                index: 0,
            });
            assert_eq!(t.cursor_line, 8);
            let _ = t.problems(Problems::Go {
                revision: 1,
                index: 0,
            });
            assert_eq!(t.cursor_line, 4);
            let _ = t.problems(Problems::Toggle);
            assert_eq!(t.preview_size(), initial);
            assert!(!t.file.dirty);
        }
    }

    #[test]
    fn display_column_matches_the_caret_after_a_combining_character() {
        let src = "е\u{308} <<missing>>";
        let (mut t, _) = App::with_mode(src.into(), true);
        let _ = t.update(Message::Parsed {
            revision: 1,
            analysis: Arc::new(analyze(src)),
            ms: 1.,
        });
        assert_eq!(t.analysis.marks[0].display_col, 2);
        let _ = t.problems(Problems::Next(false));
        assert_eq!(t.document.as_ref().unwrap().position().1, 3);
    }

    #[test]
    fn pending_parse_blocks_jumps_into_changed_source() {
        let mut t = loaded(true);
        let _ = t.update(Message::Document(Input::Insert("добавлено".into())));
        assert!(t.parsing);
        let _ = t.problems(Problems::Next(false));
        assert_eq!(t.cursor_line, 0);
    }
}
