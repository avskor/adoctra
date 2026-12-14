//! Pointer events are relative to the painted frame, not the latest requested
//! scroll position. A drag belongs to one tab and one layout.
use crate::{
    App, Message,
    preview::{Command, Frame, Gesture, Location},
};
use iced::{Event, Point, Rectangle, Renderer, Task, Theme, mouse, widget::canvas};

#[derive(Default)]
pub struct View {
    revision: u64,
    layout: u64,
    scroll: f32,
    selecting: bool,
    pub selection: Option<String>,
}

impl App {
    pub fn preview_input(&self) -> Surface {
        Surface {
            tab: self.id,
            layout: self.page.layout,
            scroll: self.page.scroll,
            zoom: self.output.zoom(),
            selected: self.page.selecting,
            ready: !self.parsing && self.revision == self.page.revision,
        }
    }

    pub fn clear_selection(&mut self) {
        if self.page.selecting {
            self.gesture(Gesture::Clear);
        }
    }

    pub fn gesture(&mut self, gesture: Gesture) {
        self.page.selecting = matches!(gesture, Gesture::Select(..));
        if !self.page.selecting {
            self.page.selection = None;
        }
        self.send(Command::Gesture {
            layout: self.page.layout,
            gesture,
        });
    }

    pub fn painted(&mut self, frame: &Frame) -> Task<Message> {
        if self.page.layout != frame.layout {
            self.page.selecting = false;
        }
        self.page.layout = frame.layout;
        self.page.revision = frame.revision;
        self.page.scroll = frame.scroll_top;
        self.page.selection = if self.page.selecting {
            frame.selection.clone()
        } else {
            None
        };
        if let Some(byte) = frame.jump
            && !self.prompting()
            && !self.parsing
            && frame.revision == self.revision
            && self.text.is_char_boundary(byte)
            && let Some(line) = self
                .analysis
                .line_starts
                .partition_point(|&s| s <= byte)
                .checked_sub(1)
        {
            // A PSV cell span begins on its separator. Put typing inside the cell.
            let byte = if self.text[byte..].starts_with('|')
                && !self.text[byte..].starts_with("|===")
                && self.analysis.tables.iter().any(|t| t.contains(&byte))
            {
                let after = &self.text[byte + 1..];
                let content = after.trim_start_matches([' ', '\t']);
                if content.is_empty() || content.starts_with(['|', '\n', '\r']) {
                    byte + 1
                } else {
                    self.text.len() - content.len()
                }
            } else {
                byte
            };
            let col = self.text[self.analysis.line_starts[line]..byte]
                .chars()
                .count();
            // The clicked block is already visible. Do not scroll the page back.
            self.cursor_line = line;
            return self.move_source(line, col);
        }
        Task::none()
    }
}

pub struct Surface {
    tab: u64,
    pub layout: u64,
    scroll: f32,
    zoom: f32,
    ready: bool,
    selected: bool,
}

pub struct Press {
    tab: u64,
    layout: u64,
    origin: Location,
    dragged: bool,
}

impl canvas::Program<Message> for Surface {
    type State = Option<Press>;
    fn update(
        &self,
        state: &mut Self::State,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let local = cursor.position_in(bounds).map(|p| Location {
            x: p.x / self.zoom,
            y: p.y / self.zoom + self.scroll,
        });
        if !self.ready
            || state
                .as_ref()
                .is_some_and(|p| p.tab != self.tab || p.layout != self.layout)
        {
            *state = None;
        }
        if !self.ready {
            return None;
        }
        let publish = |gesture| {
            canvas::Action::publish(Message::PreviewGesture(self.layout, gesture)).and_capture()
        };
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                *state = Some(Press {
                    tab: self.tab,
                    layout: self.layout,
                    origin: local?,
                    dragged: false,
                });
                Some(if self.selected {
                    publish(Gesture::Clear)
                } else {
                    canvas::Action::capture()
                })
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let press = state.as_mut()?;
                let end = local?;
                if !press.dragged && distance(press.origin, end) < 4. {
                    return None;
                }
                press.dragged = true;
                Some(publish(Gesture::Select(press.origin, end)))
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let press = state.take()?;
                let end = local?;
                if press.dragged || distance(press.origin, end) >= 4. {
                    Some(publish(Gesture::Select(press.origin, end)))
                } else {
                    Some(publish(Gesture::Click(end)))
                }
            }
            Event::Window(iced::window::Event::Unfocused) => {
                *state = None;
                None
            }
            _ => None,
        }
    }
    fn draw(
        &self,
        _: &Self::State,
        _: &Renderer,
        _: &Theme,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        Vec::new()
    }
    fn mouse_interaction(
        &self,
        _: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::None
        }
    }
}
fn distance(a: Location, b: Location) -> f32 {
    Point::new(a.x, a.y).distance(Point::new(b.x, b.y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Input, analysis::analyze, preview::Preview};
    use std::sync::Arc;

    #[test]
    fn click_in_preview_puts_caret_after_the_cell_separator() {
        let src = "|===\n|А |  Б\n|===";
        let (mut t, _) = App::with_mode(src.into(), true);
        let _ = t.update(Message::Parsed {
            revision: 1,
            analysis: Arc::new(analyze(src)),
            ms: 1.,
        });
        let mut frame = Preview::new(350, 400, 1.).handle([Command::Body {
            revision: 1,
            reveal: None,
            html: t.analysis.body.clone(),
        }]);
        frame.jump = src.find("|  Б");
        let _ = t.painted(&frame);
        assert_eq!(
            t.document.as_ref().unwrap().range().start,
            src.find('Б').unwrap()
        );
        assert_eq!(t.preview_cell, frame.jump);
    }

    #[test]
    fn click_reveals_folded_source_without_echoing_scroll_or_using_stale_offsets() {
        let src = "= Руководство\n\n== Начало\n\nПривет *мир*.\n\n* Один\n* Два";
        let (mut t, _) = App::with_mode(src.into(), true);
        let _ = t.update(Message::Parsed {
            revision: 1,
            analysis: Arc::new(analyze(src)),
            ms: 1.,
        });
        let _ = t.update(Message::Document(Input::Fold(2)));
        let (tx, rx) = std::sync::mpsc::channel();
        t.preview = Some(tx);
        let mut p = Preview::new(350, 400, 1.);
        let mut frame = p.handle([Command::Body {
            revision: 1,
            reveal: None,
            html: t.analysis.body.clone(),
        }]);
        frame.jump = src.find("* Два");
        let _ = t.painted(&frame);
        assert_eq!(t.document.as_ref().unwrap().position().0, 8);
        assert!(rx.try_recv().is_err());
        assert!(!t.file.dirty);
        frame.jump = Some(0);
        frame.revision = 0;
        let _ = t.painted(&frame);
        assert_eq!(t.cursor_line, 7);
    }
}
