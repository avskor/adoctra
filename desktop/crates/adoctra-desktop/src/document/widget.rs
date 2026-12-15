use super::*;
use crate::Message;
use crate::appearance;
use iced::advanced::Renderer as _;
use iced::advanced::{
    Clipboard, Layout, Shell, Widget,
    clipboard::Kind,
    input_method::{self, InputMethod},
    layout, renderer,
    widget::{Tree, tree},
};
use iced::time::{Duration, Instant};
use iced::widget::{Space, canvas, container, pin, stack, text, tooltip};
use iced::{Element, Event, Length, Point, Rectangle, Renderer, Theme, advanced::mouse, keyboard};

struct Pane<'a> {
    doc: &'a Document,
    source: &'a str,
    preview_selected: bool,
}
struct Margin<'a> {
    doc: &'a Document,
    analysis: &'a Analysis,
}

fn git_marker(doc: &Document, line: usize) -> Option<(usize, iced::Color)> {
    let hunks = &doc.git.hunks;
    let i = hunks.partition_point(|h| h.line <= line).checked_sub(1)?;
    let h = &hunks[i];
    if line >= h.line + h.inserted.max(1) {
        return None;
    }
    let color = if h.inserted == 0 {
        iced::Color::from_rgb8(215, 60, 55)
    } else if line < h.line + h.deleted {
        iced::Color::from_rgb8(54, 128, 226)
    } else {
        iced::Color::from_rgb8(36, 162, 94)
    };
    Some((i, color))
}
impl Document {
    pub fn view<'a>(
        &'a self,
        source: &'a str,
        analysis: &'a Analysis,
        preview_selected: bool,
        show_links: bool,
    ) -> (Element<'a, Message>, Element<'a, Message>) {
        let mut pane = stack![Element::new(Pane {
            doc: self,
            source,
            preview_selected
        })]
        .width(Length::FillPortion(1))
        .height(Length::Fill);
        for &(i, rect) in &self.hits {
            let mark = &analysis.marks[i];
            let message = container(
                text(format!("{} — {}", mark.level(), mark.message))
                    .size(13)
                    .color(mark.color()),
            )
            .max_width(440);
            let area = Space::new().width(rect.width).height(rect.height);
            let area: Element<'_, Message> = if mark.spelling {
                iced::widget::mouse_area(area)
                    .on_right_press(Message::Suggest(i, rect))
                    .into()
            } else {
                area.into()
            };
            if self.correction.is_some() {
                pane = pane.push(pin(area).x(rect.x).y(rect.y));
                continue;
            }
            let tip = tooltip(area, message, tooltip::Position::Bottom)
                .delay(Duration::from_millis(350))
                .gap(4)
                .padding(7)
                .style(container::rounded_box);
            pane = pane.push(pin(tip).x(rect.x).y(rect.y));
        }
        if show_links && self.current && !self.search.open && !analysis.links.is_empty() {
            let mut areas = Vec::new();
            self.editor.with_buffer(|buf| {
                for run in buf.layout_runs() {
                    let line = self.rows[run.line_i];
                    let links = &analysis.links;
                    let first = links.partition_point(|l| l.line < line);
                    for (i, link) in links
                        .iter()
                        .enumerate()
                        .skip(first)
                        .take_while(|(_, l)| l.line == line)
                    {
                        let mut left = f32::INFINITY;
                        let mut right = 0f32;
                        for g in run.glyphs {
                            if g.end > link.range.start && g.start < link.range.end {
                                left = left.min(g.x);
                                right = right.max(g.x + g.w);
                            }
                        }
                        let top = run.line_top.max(0.);
                        let bottom = (run.line_top + run.line_height)
                            .min(buf.size().1.unwrap_or(f32::INFINITY));
                        if right > left && bottom - top >= 2. {
                            areas.push((
                                i,
                                Rectangle {
                                    x: 10. + left,
                                    y: top,
                                    width: right - left,
                                    height: bottom - top,
                                },
                            ));
                        }
                    }
                }
            });
            for (i, rect) in areas {
                let area = iced::widget::column![
                    Space::new().height(rect.height - 2.),
                    container(Space::new().width(rect.width).height(1.5))
                        .style(|theme: &Theme| container::background(theme.palette().primary))
                ];
                let click = iced::widget::mouse_area(area)
                    .interaction(mouse::Interaction::Pointer)
                    .on_press(Message::Follow(i));
                let tip = tooltip(
                    click,
                    text(analysis.links[i].target.hint()).size(13),
                    tooltip::Position::Bottom,
                )
                .delay(Duration::from_millis(250))
                .gap(4)
                .padding(7)
                .style(container::rounded_box);
                pane = pane.push(pin(tip).x(rect.x).y(rect.y));
            }
        }
        if let Some(menu) = self.palette_view() {
            pane = pane.push(menu);
        }
        if let Some(panel) = self.formula_panel().or_else(|| self.table_panel()) {
            pane = pane.push(panel);
        }
        (
            canvas(Margin {
                doc: self,
                analysis,
            })
            .width(self.gutter())
            .height(Length::Fill)
            .into(),
            pane.into(),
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
        if p.x >= bounds.width - 10.
            && let Some((i, _)) = git_marker(self.doc, line)
        {
            return Some(canvas::Action::publish(Message::GitLine(Some(i))).and_capture());
        }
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
            appearance::choose(iced::Color::from_rgb8(243, 245, 248), appearance::PANEL),
        );
        self.doc.editor.with_buffer(|b| {
            for run in b.layout_runs() {
                let line = self.doc.rows[run.line_i];
                if self.doc.line() == line {
                    f.fill_rectangle(
                        Point::new(0., run.line_top),
                        Size::new(bounds.width, run.line_height),
                        appearance::choose(
                            iced::Color::from_rgb8(216, 229, 248),
                            appearance::RAISED,
                        ),
                    );
                }
                if let Some((i, color)) = git_marker(self.doc, line) {
                    if self.doc.git.hunks[i].inserted == 0 {
                        let x = bounds.width;
                        let y = run.line_top;
                        f.fill(
                            &canvas::Path::new(|p| {
                                p.move_to(Point::new(x, y));
                                p.line_to(Point::new(x - 9., y + 5.));
                                p.line_to(Point::new(x, y + 10.));
                                p.close();
                            }),
                            color,
                        );
                    } else {
                        f.fill_rectangle(
                            Point::new(bounds.width - 5., run.line_top),
                            Size::new(4., run.line_height),
                            color,
                        );
                    }
                }
                if run.glyphs.first().is_some_and(|g| g.start != 0) {
                    continue;
                }
                if self.doc.bookmarks.contains(&line) {
                    f.fill_rectangle(
                        Point::new(0., run.line_top),
                        Size::new(3., run.line_height),
                        iced::Color::from_rgb8(240, 139, 25),
                    );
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
                let marks = &self.analysis.marks;
                let mark = marks
                    .get(marks.partition_point(|m| m.start.0 < line))
                    .filter(|m| self.doc.current && m.start.0 == line);
                f.fill_text(canvas::Text {
                    content: if self.doc.numbers {
                        format!("{marker:1} {label:<6} {:>3}", line + 1)
                    } else {
                        format!("{marker} {label}")
                    },
                    position: Point::new(3., run.line_top + run.line_height / 2. - 8.),
                    size: 12.0.into(),
                    font: iced::Font::with_name("JetBrains Mono"),
                    color: if let Some(m) = mark {
                        m.color()
                    } else {
                        appearance::choose(iced::Color::from_rgb8(85, 100, 125), appearance::MUTED)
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
    slider: Option<(f32, f32)>,
    next_drag: Option<Instant>,
    mods: keyboard::Modifiers,
    blink: Option<Instant>,
    unfocused: bool,
    click: Option<mouse::Click>,
    preedit: Option<input_method::Preedit>,
}

// Only visible rows are shaped. Estimate the track position in source
// lines, accounting for partially visible wrapped lines at both edges.
impl Document {
    fn thumb(&self, height: f32) -> Option<(f32, f32, f32)> {
        self.editor.with_buffer(|b| {
            let first = b.scroll().line;
            let last = b.layout_runs().last()?;
            let n = b.lines.len() as f32;
            let fraction = |i: usize, y: f32| {
                let total: f32 = b.lines[i]
                    .layout_opt()
                    .as_ref()?
                    .iter()
                    .map(|l| l.line_height_opt.unwrap_or(b.metrics().line_height))
                    .sum();
                Some((i as f32 + (y / total).clamp(0., 1.)) / n)
            };
            let start = fraction(first, b.scroll().vertical)?;
            let top = b.layout_runs().find(|r| r.line_i == last.line_i)?.line_top;
            let end = fraction(
                last.line_i,
                height - top
                    + if first == last.line_i {
                        b.scroll().vertical + top
                    } else {
                        0.
                    },
            )?;
            let visible = (end - start).clamp(0., 1.);
            if visible >= 0.99999 {
                return None;
            }
            let length = (height * visible).max(24.).min(height);
            Some((
                (height - length) * start / (1. - visible),
                length,
                (1. - visible) / (height - length).max(1.),
            ))
        })
    }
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
        tree: &Tree,
        r: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        if let Some(frame) = &self.doc.frame {
            let b = layout.bounds();
            frame.draw(r, b.position() + iced::Vector::new(10., 0.), b);
            let state = tree.state.downcast_ref::<State>();
            let mut fill = |rect: Rectangle, color| {
                if let Some(bounds) = rect.intersection(&b) {
                    r.fill_quad(
                        renderer::Quad {
                            bounds,
                            ..Default::default()
                        },
                        color,
                    );
                }
            };
            if let Some((top, h, _)) = self.doc.thumb(b.height) {
                fill(
                    Rectangle::new(Point::new(b.x + b.width - 8., b.y + top), Size::new(6., h)),
                    appearance::choose(iced::Color::from_rgb8(173, 184, 199), appearance::BORDER),
                );
            }
            if !self.doc.search.open
                && !self.preview_selected
                && !state.unfocused
                && state
                    .blink
                    .is_none_or(|t| t.elapsed().as_millis() % 1000 < 500)
                && let Some((x, y)) = self.doc.editor.cursor_position()
            {
                let height = self.doc.editor.with_buffer(|buf| {
                    buf.layout_runs()
                        .find(|r| r.line_top as i32 == y)
                        .map_or(buf.metrics().line_height, |r| r.line_height)
                });
                // Iced batches quads before images within a layer. Paint the
                // caret in a separate layer above the opaque text bitmap.
                let caret = Rectangle::new(
                    Point::new(b.x + 10. + x as f32, b.y + y as f32),
                    Size::new(2., height),
                );
                r.with_layer(b, |r| {
                    r.fill_quad(
                        renderer::Quad {
                            bounds: caret,
                            ..Default::default()
                        },
                        appearance::choose(iced::Color::from_rgb8(19, 30, 46), appearance::TEXT),
                    )
                });
            }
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
        if cursor
            .position_in(layout.bounds())
            .is_some_and(|p| p.x >= layout.bounds().width - 10.)
        {
            mouse::Interaction::Pointer
        } else if cursor.is_over(layout.bounds()) {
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
        if let Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) = event {
            state.mods = *mods;
        }
        if matches!(event, Event::Window(iced::window::Event::Focused)) {
            state.unfocused = false;
            state.blink = None;
        }
        if self.doc.correction.is_some()
            && (matches!(event, Event::Window(iced::window::Event::Unfocused))
                || matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_))) && point.is_none())
        {
            shell.publish(Message::Document(Input::Action(Action::Escape)));
        }
        if self.doc.search.open
            && !matches!(event, Event::Mouse(mouse::Event::WheelScrolled { .. }))
        {
            state.dragging = false;
            state.slider = None;
            state.preedit = None;
            if matches!(
                event,
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            ) && point.is_some()
            {
                shell.publish(Message::Document(Input::Find(Find::Close)));
            } else {
                return;
            }
        }
        let input = match event {
            Event::Window(iced::window::Event::RedrawRequested(_)) => {
                if state.unfocused {
                    return;
                }
                let now = Instant::now();
                let start = *state.blink.get_or_insert(now);
                shell.request_redraw_at(
                    now + Duration::from_millis(500 - (start.elapsed().as_millis() % 500) as u64),
                );
                if state.dragging
                    && let Some(p) = cursor.position_from(bounds.position())
                    && (p.y < 8. || p.y >= bounds.height - 8.)
                {
                    if let Some(next) = state.next_drag
                        && now < next
                    {
                        shell.request_redraw_at(next);
                        return;
                    }
                    let up = p.y < 8.;
                    let next = now + Duration::from_millis(35);
                    state.next_drag = Some(next);
                    shell.request_redraw_at(next);
                    shell.publish(Message::Document(Input::Extend {
                        x: (p.x - 10.) as i32,
                        y: if up { 0 } else { (bounds.height - 1.) as i32 },
                        pixels: if up { -24. } else { 24. },
                    }));
                }
                let (x, y) = self.doc.editor.cursor_position().unwrap_or_default();
                shell.request_input_method(&InputMethod::Enabled {
                    cursor: Rectangle::new(
                        Point::new(bounds.x + 10. + x as f32, bounds.y + y as f32),
                        Size::new(1., self.doc.metrics().line_height),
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
                    text_size: Some(self.doc.metrics().font_size.into()),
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
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                point.and_then(|p| {
                    let c = self.doc.editor.with_buffer(|buf| buf.hit(p.x - 10., p.y))?;
                    let at = self.doc.byte(c);
                    let line = self.doc.rows[c.line];
                    let start = self.doc.starts[line];
                    if !self.source[start..].starts_with('|') {
                        return None;
                    }
                    Some(Input::CellMenu(at))
                })
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => point.map(|p| {
                if p.x >= bounds.width - 10.
                    && let Some((top, length, factor)) = self.doc.thumb(bounds.height)
                {
                    let offset = if (top..=top + length).contains(&p.y) {
                        p.y - top
                    } else {
                        length / 2.
                    };
                    state.slider = Some((offset, factor));
                    return Input::Jump((p.y - offset) * factor);
                }
                state.next_drag = Some(Instant::now() + Duration::from_millis(180));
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
                state.slider = None;
                if matches!(event, Event::Window(_)) {
                    state.unfocused = true;
                    state.mods = keyboard::Modifiers::default();
                }
                None
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if state.slider.is_some() => state
                .slider
                .map(|(offset, factor)| Input::Jump((position.y - bounds.y - offset) * factor)),
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.dragging => {
                shell.request_redraw();
                point.map(|p| {
                    Input::Action(Action::Drag {
                        x: (p.x - 10.) as i32,
                        y: p.y as i32,
                    })
                })
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if point.is_some() => {
                if state.mods.command() || state.mods.control() {
                    let dy = match delta {
                        mouse::ScrollDelta::Lines { y, .. }
                        | mouse::ScrollDelta::Pixels { y, .. } => *y,
                    };
                    if dy == 0. {
                        return;
                    }
                    Some(Input::Zoom(if dy > 0. { 1 } else { -1 }))
                } else {
                    Some(Input::Action(Action::Scroll {
                        pixels: match delta {
                            mouse::ScrollDelta::Lines { y, .. } => -y * 48.,
                            mouse::ScrollDelta::Pixels { y, .. } => -y,
                        },
                    }))
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                physical_key,
                modifiers,
                ..
            }) if *physical_key == keyboard::key::Code::Slash
                && *modifiers == keyboard::Modifiers::COMMAND =>
            {
                Some(Input::Lines(Lines::Comment))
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
            state.blink = None;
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
        if mods.command()
            && !mods.alt()
            && let Character(c) = key
            && let Some(cmd) = Format::shortcut(c, mods.shift())
        {
            return Some(Input::Format(cmd));
        }
        let nav = |motion| Input::Move(motion, mods.shift());
        Some(match key {
            Named(K::F6) if !mods.alt() => Input::Bookmark(if mods.command() {
                Bookmark::Toggle
            } else if mods.shift() {
                Bookmark::Previous
            } else {
                Bookmark::Next
            }),
            Named(K::Space) if mods.control() || mods.command() => Input::Complete,
            Named(K::ArrowLeft | K::ArrowRight | K::ArrowUp | K::ArrowDown)
                if mods == keyboard::Modifiers::ALT =>
            {
                return None;
            }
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
            Named(k @ (K::ArrowUp | K::ArrowDown))
                if mods == (keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT) =>
            {
                Input::Lines(if k == K::ArrowUp {
                    Lines::Up
                } else {
                    Lines::Down
                })
            }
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
            Named(K::Enter) if mods.command() => Input::Table(Table::AddRow),
            Named(K::Enter) if mods.shift() => Input::Insert("\n".into()),
            Named(K::Enter) => Input::Enter,
            Named(K::Tab) if mods.control() || mods.command() => return None,
            Named(K::Tab) => Input::Tab {
                outdent: mods.shift(),
            },
            Character(c) if mods.command() => match c {
                "f" | "а" if !mods.shift() => Input::Find(Find::Open),
                "h" | "р" if !mods.shift() => Input::Find(Find::OpenReplacement),
                "/" if !mods.alt() && !mods.shift() => Input::Lines(Lines::Comment),
                "d" | "в" if !mods.shift() => Input::Lines(Lines::Duplicate),
                "i" | "ш" if mods.shift() => Input::Reformat { selection: false },
                "k" | "л" if mods.shift() => Input::Reformat { selection: true },
                "l" | "д" if mods.shift() => Input::Whitespace,
                "l" | "д" => Input::Numbers,
                "=" | "+" => Input::Zoom(1),
                "-" => Input::Zoom(-1),
                "0" => Input::Zoom(0),
                "a" | "ф" => Input::All,
                "c" | "с" | "x" | "ч" if self.preview_selected => return None,
                "c" | "x" | "с" | "ч" => {
                    let range = self.doc.range();
                    if range.is_empty() {
                        return None;
                    }
                    clipboard.write(Kind::Standard, self.source[range].to_owned());
                    if c == "c" || c == "с" {
                        return None;
                    }
                    Input::Cut
                }
                "v" | "м" if mods.shift() => {
                    Input::Insert(clipboard.read(Kind::Standard).filter(|s| !s.is_empty())?)
                }
                "v" | "м" => Input::paste(clipboard.read(Kind::Standard)),
                "z" | "я" => Input::Undo(mods.shift()),
                "y" | "н" => Input::Undo(true),
                _ => return None,
            },
            _ if !mods.command() => Input::Type(
                text.filter(|s| !s.is_empty() && !s.chars().any(char::is_control))?
                    .into(),
            ),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn russian_layout_uses_the_same_command_keys() {
        let d = Document::new("Ё");
        let pane = Pane {
            doc: &d,
            source: "Ё",
            preview_selected: false,
        };
        let command = |k| {
            pane.key(
                keyboard::Key::Character(k),
                keyboard::Modifiers::COMMAND,
                None,
                &mut iced::advanced::clipboard::Null,
            )
        };
        for key in ["b", "и"] {
            assert!(matches!(command(key), Some(Input::Format(Format::Bold))));
            assert!(
                pane.key(
                    keyboard::Key::Character(key),
                    keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT,
                    None,
                    &mut iced::advanced::clipboard::Null,
                )
                .is_none()
            );
        }
        for (key, selected) in [("i", false), ("ш", false), ("k", true), ("л", true)] {
            let input = pane.key(
                keyboard::Key::Character(key),
                keyboard::Modifiers::COMMAND | keyboard::Modifiers::SHIFT,
                None,
                &mut iced::advanced::clipboard::Null,
            );
            assert!(matches!(input, Some(Input::Reformat { selection }) if selection == selected));
        }
        for key in ["d", "в"] {
            assert!(matches!(command(key), Some(Input::Lines(Lines::Duplicate))));
        }
        for key in ["v", "м"] {
            assert!(matches!(command(key), Some(Input::PasteImage)));
        }
        assert!(matches!(Input::paste(Some("Текст".into())), Input::Insert(s) if s == "Текст"));
        for key in ["f", "а"] {
            assert!(matches!(command(key), Some(Input::Find(Find::Open))));
        }
        for key in ["h", "р"] {
            assert!(matches!(
                command(key),
                Some(Input::Find(Find::OpenReplacement))
            ));
        }
        assert!(matches!(command("я"), Some(Input::Undo(false))));
        assert!(matches!(command("ф"), Some(Input::All)));
        assert!(matches!(command("д"), Some(Input::Numbers)));
    }
    #[test]
    fn scrollbar_tracks_scrolling_and_drag_selection() {
        let src = "Пример\n".repeat(150);
        let a = analysis::analyze(&src);
        let mut d = Document::new(&src);
        d.parsed();
        let size = Size::new(240., 240.);
        d.render(size, &a);
        let (top, _, _) = d.thumb(size.height).unwrap();
        assert_eq!(top, 0.);
        d.update(
            Input::Extend {
                x: 18,
                y: 225,
                pixels: 48.,
            },
            &src,
            &a,
        );
        d.render(size, &a);
        assert!(!d.range().is_empty());
        assert!(d.thumb(size.height).unwrap().0 > 0.);
        d.update(Input::Jump(1.), &src, &a);
        d.render(size, &a);
        let (top, h, _) = d.thumb(size.height).unwrap();
        assert!((top + h - size.height).abs() < 1.);
    }
}
