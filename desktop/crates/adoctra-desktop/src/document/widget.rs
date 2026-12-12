use super::*;
use crate::{GUTTER, Message};
use iced::advanced::{
    Clipboard, Layout, Shell, Widget,
    clipboard::Kind,
    image::{Image, Renderer as _},
    input_method::{self, InputMethod},
    layout, renderer,
    widget::{Tree, tree},
};
use iced::widget::canvas;
use iced::{Element, Event, Length, Point, Rectangle, Renderer, Theme, advanced::mouse, keyboard};

struct Pane<'a> {
    doc: &'a Document,
    source: &'a str,
}
struct Margin<'a> {
    doc: &'a Document,
    analysis: &'a Analysis,
}

impl Document {
    pub fn view<'a>(
        &'a self,
        source: &'a str,
        analysis: &'a Analysis,
    ) -> (Element<'a, Message>, Element<'a, Message>) {
        (
            canvas(Margin {
                doc: self,
                analysis,
            })
            .width(GUTTER)
            .height(Length::Fill)
            .into(),
            Element::new(Pane { doc: self, source }),
        )
    }
}

impl canvas::Program<Message> for Margin<'_> {
    type State = ();
    fn update(
        &self,
        _: &mut (),
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if !matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        ) {
            return None;
        }
        let p = cursor.position_in(bounds)?;
        let line = self.doc.editor.with_buffer(|b| {
            b.layout_runs()
                .find(|r| p.y >= r.line_top && p.y < r.line_top + r.line_height)
                .map(|r| self.doc.rows[r.line_i])
        })?;
        Some(canvas::Action::publish(Message::Document(Input::Fold(line))).and_capture())
    }
    fn draw(
        &self,
        _: &(),
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut f = canvas::Frame::new(renderer, bounds.size());
        f.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            iced::Color::from_rgb8(243, 245, 248),
        );
        self.doc.editor.with_buffer(|b| {
            for run in b.layout_runs() {
                let line = self.doc.rows[run.line_i];
                if self.doc.line() == line {
                    f.fill_rectangle(
                        Point::new(GUTTER - 3., run.line_top),
                        Size::new(3., run.line_height),
                        iced::Color::from_rgb8(37, 99, 235),
                    );
                }
                if run.glyphs.first().is_some_and(|g| g.start != 0) {
                    continue;
                }
                let labels = &self.analysis.labels;
                let label = labels
                    .binary_search_by_key(&line, |l| l.line)
                    .ok()
                    .map_or("", |i| labels[i].text.as_str());
                let marker = if self.doc.folds.iter().any(|f| f.0 == line) {
                    "+"
                } else if self
                    .analysis
                    .sections
                    .binary_search_by_key(&line, |s| s.0)
                    .is_ok()
                {
                    "−"
                } else {
                    ""
                };
                let error = self.analysis.marks.iter().any(|m| m.start.0 == line);
                f.fill_text(canvas::Text {
                    content: format!("{marker} {label}"),
                    position: Point::new(3., run.line_top + run.line_height / 2. - 8.),
                    size: 12.0.into(),
                    font: iced::Font::MONOSPACE,
                    color: if error {
                        iced::Color::from_rgb8(190, 40, 30)
                    } else {
                        iced::Color::from_rgb8(85, 100, 125)
                    },
                    ..Default::default()
                });
            }
        });
        vec![f.into_geometry()]
    }
}

#[derive(Default)]
struct State {
    dragging: bool,
    click: Option<mouse::Click>,
    preedit: Option<input_method::Preedit>,
}

impl Widget<Message, Theme, Renderer> for Pane<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::FillPortion(1), Length::Fill)
    }
    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }
    fn draw(
        &self,
        _: &Tree,
        r: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        if let Some(frame) = &self.doc.frame {
            let b = layout.bounds();
            r.draw_image(
                Image::new(frame.clone()),
                Rectangle::new(b.position() + iced::Vector::new(10., 0.), self.doc.size),
                b,
            );
        }
    }
    fn mouse_interaction(
        &self,
        _: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::default()
        }
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let point = cursor.position_in(bounds);
        let input = match event {
            Event::Window(iced::window::Event::RedrawRequested(_)) => {
                let (x, y) = self.doc.editor.cursor_position().unwrap_or_default();
                shell.request_input_method(&InputMethod::Enabled {
                    cursor: Rectangle::new(
                        Point::new(bounds.x + 10. + x as f32, bounds.y + y as f32),
                        Size::new(1., style::BODY.line_height),
                    ),
                    purpose: Default::default(),
                    preedit: state.preedit.as_ref().map(|p| p.as_ref()),
                });
                None
            }
            Event::InputMethod(input_method::Event::Preedit(s, selection)) => {
                state.preedit = Some(input_method::Preedit {
                    content: s.clone(),
                    selection: selection.clone(),
                    text_size: Some(style::BODY.font_size.into()),
                });
                shell.request_redraw();
                None
            }
            Event::InputMethod(input_method::Event::Commit(s)) => {
                state.preedit = None;
                Some(Input::Insert(s.clone()))
            }
            Event::InputMethod(input_method::Event::Closed) => {
                state.preedit = None;
                None
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => point.map(|p| {
                state.dragging = true;
                let click = mouse::Click::new(p, mouse::Button::Left, state.click);
                state.click = Some(click);
                let (x, y) = ((p.x - 10.) as i32, p.y as i32);
                Input::Action(match click.kind() {
                    mouse::click::Kind::Single => Action::Click { x, y },
                    mouse::click::Kind::Double => Action::DoubleClick { x, y },
                    mouse::click::Kind::Triple => Action::TripleClick { x, y },
                })
            }),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Window(iced::window::Event::Unfocused) => {
                state.dragging = false;
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => point.map(|p| {
                Input::Action(Action::Drag {
                    x: (p.x - 10.) as i32,
                    y: p.y as i32,
                })
            }),
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if point.is_some() => {
                Some(Input::Action(Action::Scroll {
                    pixels: match delta {
                        mouse::ScrollDelta::Lines { y, .. } => -y * 48.,
                        mouse::ScrollDelta::Pixels { y, .. } => -y,
                    },
                }))
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) => self.key(key.as_ref(), *modifiers, text.as_deref(), clipboard),
            _ => None,
        };
        if let Some(input) = input {
            shell.capture_event();
            shell.publish(Message::Document(input));
        }
    }
}

impl Pane<'_> {
    fn key(
        &self,
        key: keyboard::Key<&str>,
        mods: keyboard::Modifiers,
        text: Option<&str>,
        clipboard: &mut dyn Clipboard,
    ) -> Option<Input> {
        use keyboard::{Key::*, key::Named as K};
        let nav = |motion| Input::Move(motion, mods.shift());
        Some(match key {
            Named(K::ArrowLeft) => nav(if mods.jump() {
                Motion::LeftWord
            } else {
                Motion::Left
            }),
            Named(K::ArrowRight) => nav(if mods.jump() {
                Motion::RightWord
            } else {
                Motion::Right
            }),
            Named(K::ArrowUp) => nav(Motion::Up),
            Named(K::ArrowDown) => nav(Motion::Down),
            Named(K::Home) => nav(if mods.command() {
                Motion::BufferStart
            } else {
                Motion::Home
            }),
            Named(K::End) => nav(if mods.command() {
                Motion::BufferEnd
            } else {
                Motion::End
            }),
            Named(K::PageUp) => nav(Motion::PageUp),
            Named(K::PageDown) => nav(Motion::PageDown),
            Named(K::Escape) => Input::Action(Action::Escape),
            Named(K::Backspace) => Input::Delete(true),
            Named(K::Delete) => Input::Delete(false),
            Named(K::Enter) => Input::Insert(
                if self.source.contains("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                }
                .into(),
            ),
            Named(K::Tab) => Input::Insert("\t".into()),
            Character(c) if mods.command() => match c {
                "a" => Input::All,
                "c" | "x" => {
                    let range = self.doc.range();
                    if range.is_empty() {
                        return None;
                    }
                    clipboard.write(Kind::Standard, self.source[range].to_owned());
                    if c == "c" {
                        return None;
                    }
                    Input::Cut
                }
                "v" => Input::Insert(clipboard.read(Kind::Standard)?),
                "z" => Input::Undo(mods.shift()),
                "y" => Input::Undo(true),
                _ => return None,
            },
            _ if !mods.command() => Input::Insert(
                text.filter(|s| !s.is_empty() && !s.chars().any(char::is_control))?
                    .into(),
            ),
            _ => return None,
        })
    }
}
