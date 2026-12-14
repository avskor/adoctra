//! Inspect an already embedded image. No URL or filesystem access here.
use super::{Event, tr};
use crate::preview::Picture;
use iced::{
    Element, Length, Point, Rectangle, Renderer, Size, Theme, Vector, keyboard, mouse,
    widget::{button, canvas, column, image, row, svg, text},
};

#[derive(Clone, Debug)]
pub enum Action {
    Zoom(i8),
    Close,
}

enum Source {
    Raster(image::Handle),
    Vector(svg::Handle),
}
pub(super) struct Viewer {
    pub tab: u64,
    source: Source,
    title: String,
    size: Size,
    level: i8,
}
impl Viewer {
    pub fn new(tab: u64, p: &Picture) -> Self {
        let source = if p.svg {
            Source::Vector(svg::Handle::from_memory(p.bytes.to_vec()))
        } else {
            Source::Raster(image::Handle::from_bytes(p.bytes.to_vec()))
        };
        Self {
            tab,
            source,
            title: p.title.clone(),
            size: Size::new(p.width, p.height),
            level: 0,
        }
    }
    pub fn zoom(&mut self, step: i8) {
        self.level = if step == 0 {
            0
        } else {
            (self.level + step).clamp(-5, 10)
        };
    }
    fn factor(&self) -> f32 {
        1.25f32.powi(self.level.into())
    }
    pub fn view(&self) -> Element<'_, Event> {
        let zoom = |n, label: String| button(text(label)).on_press(Event::Inspect(Action::Zoom(n)));
        column![
            row![
                text(&self.title)
                    .width(Length::Fill)
                    .wrapping(iced::widget::text::Wrapping::None),
                zoom(-1, "−".into()),
                zoom(0, format!("{:.0}%", self.factor() * 100.)),
                zoom(1, "+".into()),
                button(tr("Закрыть", "Close")).on_press(Event::Inspect(Action::Close))
            ]
            .spacing(8)
            .align_y(iced::Alignment::Center),
            canvas(self).width(Length::Fill).height(Length::Fill),
        ]
        .spacing(8)
        .padding(10)
        .into()
    }
    fn rect(&self, size: Size, offset: Vector) -> Rectangle {
        let fit =
            (size.width / self.size.width).min(size.height / self.size.height) * self.factor();
        let width = self.size.width * fit;
        let height = self.size.height * fit;
        let origin = |space: f32, offset: f32| {
            if space >= 0. {
                space / 2.
            } else {
                (space / 2. + offset).clamp(space, 0.)
            }
        };
        Rectangle {
            x: origin(size.width - width, offset.x),
            y: origin(size.height - height, offset.y),
            width,
            height,
        }
    }
}
#[derive(Default)]
pub(super) struct Pan {
    offset: Vector,
    drag: Option<Point>,
}
impl canvas::Program<Event> for Viewer {
    type State = Pan;
    fn update(
        &self,
        state: &mut Pan,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<Event>> {
        use mouse::Event as M;
        match event {
            iced::Event::Mouse(M::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let y = match delta {
                    mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => {
                        *y
                    }
                };
                if y == 0. {
                    return None;
                }
                return Some(
                    canvas::Action::publish(Event::Inspect(Action::Zoom(if y > 0. {
                        1
                    } else {
                        -1
                    })))
                    .and_capture(),
                );
            }
            iced::Event::Mouse(M::ButtonPressed(mouse::Button::Left)) => {
                state.drag = Some(cursor.position_in(bounds)?);
            }
            iced::Event::Mouse(M::CursorMoved { .. }) if state.drag.is_some() => {
                let point = cursor.position_from(bounds.position())?;
                let delta = point - state.drag.replace(point)?;
                let rect = self.rect(bounds.size(), state.offset + delta);
                state.offset = rect.center() - Point::new(bounds.width / 2., bounds.height / 2.);
            }
            iced::Event::Mouse(M::ButtonReleased(mouse::Button::Left))
            | iced::Event::Window(iced::window::Event::Unfocused)
                if state.drag.is_some() =>
            {
                state.drag = None
            }
            _ => return None,
        }
        Some(canvas::Action::request_redraw().and_capture())
    }
    fn draw(
        &self,
        state: &Pan,
        renderer: &Renderer,
        _: &Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let rect = self.rect(bounds.size(), state.offset);
        match &self.source {
            Source::Vector(h) => frame.draw_svg(rect, h),
            Source::Raster(h) => frame.draw_image(rect, h),
        }
        vec![frame.into_geometry()]
    }
    fn mouse_interaction(
        &self,
        state: &Pan,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if state.drag.is_some() {
            mouse::Interaction::Grabbing
        } else if cursor.is_over(bounds) {
            mouse::Interaction::Grab
        } else {
            mouse::Interaction::None
        }
    }
}

pub(super) fn keys(
    event: iced::Event,
    _: iced::event::Status,
    _: iced::window::Id,
) -> Option<Event> {
    use keyboard::{Key, key::Named};
    let iced::Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event else {
        return None;
    };
    Some(Event::Inspect(match key.as_ref() {
        Key::Named(Named::Escape) => Action::Close,
        Key::Character("=" | "+") => Action::Zoom(1),
        Key::Character("-") => Action::Zoom(-1),
        Key::Character("0") => Action::Zoom(0),
        _ => return None,
    }))
}
