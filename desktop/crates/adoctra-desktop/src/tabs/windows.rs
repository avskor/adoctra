//! The editor owns the session. A second window displays the same rendered
//! page as the split view, optionally following a permanent tab ID.
use super::{Event, Workspace, menu, tr};
use crate::preview::Command;
use iced::{
    Element, Length, Point, Size, Subscription, Task,
    keyboard::{self, Key, key::Named},
    widget::{button, checkbox, column, row, text},
    window::{self, Id},
};
use serde::{Deserialize, Serialize};

const BAR: f32 = 42.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mode {
    Editor,
    #[default]
    Split,
    Separate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Output {
    #[default]
    Split,
    Hidden,
    Detached {
        size: Size,
        dpi: f32,
        zoom: f32,
        sync: bool,
    },
}
impl Output {
    pub fn split(self) -> bool {
        self == Self::Split
    }
    pub fn hidden(self) -> bool {
        self == Self::Hidden
    }
    pub fn sync(self) -> bool {
        !matches!(self, Self::Detached { sync: false, .. } | Self::Hidden)
    }
    pub fn zoom(self) -> f32 {
        if let Self::Detached { zoom, .. } = self {
            zoom
        } else {
            1.
        }
    }
    pub fn viewport(self, (w, h): (u32, u32), scale: f32) -> (u32, u32, f32) {
        match self {
            Self::Detached {
                size, dpi, zoom, ..
            } => (
                (size.width / zoom).ceil().max(1.) as u32,
                ((size.height - BAR) / zoom).ceil().max(1.) as u32,
                dpi * zoom,
            ),
            _ => (w, h, scale),
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    position: Option<(f32, f32)>,
    size: (f32, f32),
    maximized: bool,
    zoom: i16,
    sync: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            position: None,
            size: (920., 720.),
            maximized: false,
            zoom: 100,
            sync: true,
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    pub main: Option<Id>,
    second: Option<Id>,
    mode: Mode,
    pub pin: Option<u64>,
    pub focused: bool,
    fullscreen: bool,
    size: Size,
    dpi: f32,
    geometry: u64,
    drafts: Vec<(u64, u64)>,
    followed: Option<(u64, u64, usize)>,
}

impl State {
    pub(super) fn detached(&self) -> bool {
        self.second.is_some()
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    Native(Id, window::Event),
    Geometry(Id, u64, bool, Option<Point>),
    Zoom(i16),
    Pin(bool),
    Sync(bool),
    Fullscreen,
    Copy,
    CheckMonitor(Id, Option<Size>),
}

pub(super) fn events() -> Subscription<Event> {
    window::events().filter_map(|(id, event)| match event {
        window::Event::Opened { .. }
        | window::Event::Closed
        | window::Event::CloseRequested
        | window::Event::Focused
        | window::Event::Unfocused
        | window::Event::Rescaled(_)
        | window::Event::Moved(_)
        | window::Event::Resized(_) => Some(Event::Window(Action::Native(id, event))),
        _ => None,
    })
}

pub(super) fn mode_key(key: Key<&str>) -> Option<Event> {
    Some(Event::Menu(menu::Action::Preview(match key {
        Key::Character("1") => Mode::Editor,
        Key::Character("2") => Mode::Split,
        Key::Character("3") => Mode::Separate,
        _ => return None,
    })))
}

pub(super) fn keys(event: iced::Event, _: iced::event::Status, _: Id) -> Option<Event> {
    let iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modifiers,
        repeat,
        ..
    }) = event
    else {
        return None;
    };
    if modifiers.command() && !modifiers.alt() {
        match key.as_ref() {
            Key::Character("c" | "с") => Some(Event::Window(Action::Copy)),
            Key::Character("+" | "=") => Some(Event::Window(Action::Zoom(10))),
            Key::Character("-") => Some(Event::Window(Action::Zoom(-10))),
            Key::Character("0") => Some(Event::Window(Action::Zoom(0))),
            Key::Character("w" | "ц") if !repeat => {
                Some(Event::Menu(menu::Action::Preview(Mode::Split)))
            }
            k if !repeat => mode_key(k),
            _ => None,
        }
    } else if key == Key::Named(Named::F11) && !repeat {
        Some(Event::Window(Action::Fullscreen))
    } else {
        None
    }
}

impl Workspace {
    pub(super) fn preview_index(&self) -> usize {
        self.windows
            .pin
            .and_then(|id| self.index(id))
            .unwrap_or(self.active)
    }
    pub fn window_title(&self, id: Id) -> String {
        if self.windows.second == Some(id) {
            format!(
                "{} — {}",
                tr("Превью", "Preview"),
                self.tabs[self.preview_index()].display_name()
            )
        } else {
            self.title()
        }
    }
    pub fn window_view(&self, id: Id) -> Element<'_, Event> {
        if let Some(viewer) = &self.viewer
            && self.windows.second.or(self.windows.main) == Some(id)
        {
            return viewer.view();
        }
        if self.windows.second != Some(id) {
            return self.view();
        }
        let tab = &self.tabs[self.preview_index()];
        let tab_id = tab.id;
        let prefs = self.settings.preview;
        let zoom = |n, label: String| {
            button(text(label).size(14)).on_press(Event::Window(Action::Zoom(n)))
        };
        let bar = row![
            zoom(-10, "−".into()),
            zoom(0, format!("{}%", prefs.zoom)),
            zoom(10, "+".into()),
            checkbox(prefs.sync)
                .label(tr("Синхронизация", "Sync scroll"))
                .on_toggle(|v| Event::Window(Action::Sync(v))),
            checkbox(self.windows.pin.is_some())
                .label(tr("Закрепить", "Pin tab"))
                .on_toggle(|v| Event::Window(Action::Pin(v))),
            text(tab.display_name())
                .size(14)
                .width(Length::Fill)
                .wrapping(iced::widget::text::Wrapping::None),
            button("F11").on_press(Event::Window(Action::Fullscreen)),
            button(tr("Встроить", "Dock"))
                .on_press(Event::Menu(menu::Action::Preview(Mode::Split)))
        ]
        .height(BAR)
        .spacing(8)
        .padding(5)
        .align_y(iced::Alignment::Center);
        column![bar, tab.preview_view().map(move |m| Event::Tab(tab_id, m))].into()
    }

    pub(super) fn change_mode(&mut self, mode: Mode) -> Task<Event> {
        let state = &mut self.windows;
        self.viewer = None;
        state.mode = mode;
        if mode != Mode::Separate {
            state.pin = None;
            state.focused = false;
            state.fullscreen = false;
            state.drafts.clear();
            return state.second.take().map_or_else(Task::none, window::close);
        }
        // Invoking the command again brings a lost window back to the editor.
        if let Some(id) = state.second {
            return self.recover_window(id);
        }
        let prefs = &mut self.settings.preview;
        prefs.zoom = prefs.zoom.clamp(50, 250);
        state.size = Size::new(
            prefs.size.0.clamp(640., 8192.),
            prefs.size.1.clamp(240., 8192.),
        );
        state.dpi = 1.;
        let (id, task) = window::open(window::Settings {
            size: state.size,
            min_size: Some(Size::new(640., 240.)),
            position: prefs.position.map_or(window::Position::Default, |(x, y)| {
                window::Position::Specific(Point::new(x, y))
            }),
            maximized: prefs.maximized,
            ..crate::window_settings()
        });
        state.second = Some(id);
        task.discard()
    }
    fn recover_window(&mut self, id: Id) -> Task<Event> {
        self.windows.fullscreen = false;
        self.settings.preview.position = None;
        let Some(main) = self.windows.main else {
            return Task::none();
        };
        window::set_mode(id, window::Mode::Windowed)
            .chain(window::maximize(id, false))
            .chain(window::position(main).then(move |pos| {
                let p = pos.unwrap_or(Point::ORIGIN);
                window::move_to(id, Point::new(p.x + 32., p.y + 32.))
            }))
            .chain(window::gain_focus(id))
    }

    pub(super) fn window_action(&mut self, action: Action) -> Task<Event> {
        use window::Event as W;
        let state = &mut self.windows;
        let prefs = &mut self.settings.preview;
        match action {
            Action::Native(id, e) if state.main == Some(id) => match e {
                W::CloseRequested => return self.handle(Event::Quit),
                W::Focused => state.focused = false,
                W::Opened { size, .. } | W::Resized(size) => {
                    return self.handle(Event::Resize(size));
                }
                W::Rescaled(scale) => {
                    for tab in &mut self.tabs {
                        tab.scale = scale;
                        tab.send_viewport();
                    }
                }
                _ => {}
            },
            Action::Native(id, e) if state.second == Some(id) => match e {
                W::CloseRequested | W::Closed => return self.change_mode(Mode::Split),
                W::Focused => state.focused = true,
                W::Unfocused => state.focused = false,
                W::Rescaled(scale) => state.dpi = scale,
                W::Opened { size, .. } => {
                    state.size = size;
                    return Task::batch([
                        window::scale_factor(id)
                            .map(move |dpi| Event::Window(Action::Native(id, W::Rescaled(dpi)))),
                        window::monitor_size(id)
                            .map(move |s| Event::Window(Action::CheckMonitor(id, s))),
                    ]);
                }
                W::Resized(_) | W::Moved(_) => {
                    if let W::Resized(size) = e
                        && size.width > 0.
                        && size.height > 0.
                    {
                        state.size = size;
                    }
                    state.geometry += 1;
                    let version = state.geometry;
                    if !state.fullscreen {
                        return window::is_maximized(id).then(move |max| {
                            window::position(id)
                                .map(move |p| Event::Window(Action::Geometry(id, version, max, p)))
                        });
                    }
                }
                _ => {}
            },
            Action::CheckMonitor(id, None)
                if state.second == Some(id) && prefs.position.is_some() =>
            {
                return self.recover_window(id);
            }
            Action::Geometry(id, version, max, pos)
                if state.second == Some(id) && version == state.geometry && !state.fullscreen =>
            {
                prefs.maximized = max;
                if !max && state.size.width >= 640. && state.size.height >= 240. {
                    prefs.size = (state.size.width, state.size.height);
                    prefs.position = pos.map(|p| (p.x, p.y));
                }
            }
            Action::Fullscreen if let Some(id) = state.second => {
                state.fullscreen = !state.fullscreen;
                return window::set_mode(
                    id,
                    if state.fullscreen {
                        window::Mode::Fullscreen
                    } else {
                        window::Mode::Windowed
                    },
                );
            }
            Action::Zoom(delta) => {
                prefs.zoom = if delta == 0 {
                    100
                } else {
                    (prefs.zoom + delta).clamp(50, 250)
                }
            }
            Action::Sync(enabled) => prefs.sync = enabled,
            Action::Pin(pin) => state.pin = pin.then_some(self.tabs[self.active].id),
            Action::Copy => {
                if let Some(s) = &self.tabs[self.preview_index()].page.selection {
                    return iced::clipboard::write(s.clone());
                }
            }
            _ => {}
        }
        Task::none()
    }

    pub(super) fn sync_windows(&mut self, previous: u64) -> Task<Event> {
        let index = self.preview_index();
        if self
            .viewer
            .as_ref()
            .is_some_and(|v| v.tab != self.tabs[index].id)
        {
            self.viewer = None;
        }
        if self.windows.pin != Some(self.tabs[index].id) {
            self.windows.pin = None;
        }
        let prefs = self.settings.preview;
        let output = match self.windows.mode {
            Mode::Editor => Output::Hidden,
            Mode::Split => Output::Split,
            Mode::Separate => Output::Detached {
                size: self.windows.size,
                dpi: self.windows.dpi,
                zoom: f32::from(prefs.zoom) / 100.,
                sync: prefs.sync,
            },
        };
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let next = if i == index { output } else { Output::Hidden };
            let old = tab.output;
            tab.output = next;
            if i == self.active && (old.split() != next.split() || tab.id != previous) {
                tab.render_document();
            }
            if old == next {
                continue;
            }
            if next.hidden() {
                continue;
            }
            tab.send_viewport();
            if old.hidden() && !tab.parsing {
                tab.send(Command::Body {
                    reveal: None,
                    revision: tab.revision,
                    html: tab.analysis.body.clone(),
                });
            }
            if !old.sync()
                && next.sync()
                && !tab.parsing
                && let Some(byte) = tab.analysis.line_starts.get(tab.cursor_line)
            {
                tab.send(Command::Reveal(*byte));
            }
        }
        if let Some(pin) = self.windows.pin {
            let drafts: Vec<_> = self
                .tabs
                .iter()
                .filter(|t| t.id != pin && t.file.dirty && t.file.path.is_some())
                .map(|t| (t.id, t.revision))
                .collect();
            if drafts != self.windows.drafts {
                self.windows.drafts = drafts;
                if index != self.active {
                    return self.refresh_at(index);
                }
            }
        } else {
            self.windows.drafts.clear();
        }
        let book = &self.tabs[index];
        let source = &self.tabs[self.active];
        if index != self.active
            && prefs.sync
            && !book.parsing
            && let Some(map) = &book.analysis.book
            && let Some(path) = source.file.path.as_ref()
        {
            let line = source.scroll_line.unwrap_or(source.cursor_line);
            let key = (book.revision, source.id, line);
            if self.windows.followed != Some(key) {
                self.windows.followed = Some(key);
                if let Some(offset) = map.included_block(path, line) {
                    book.send(Command::Reveal(offset));
                }
            }
        } else {
            self.windows.followed = None;
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Input, Message, files::File};
    use std::{fs, sync::mpsc};

    fn mode(w: &mut Workspace, m: Mode) {
        let _ = w.update(Event::Menu(menu::Action::Preview(m)));
    }
    fn action(w: &mut Workspace, a: Action) {
        let _ = w.update(Event::Window(a));
    }

    #[test]
    fn separate_viewport_keeps_source_size_dpi_and_close_independent() {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let main = Id::unique();
        w.windows.main = Some(main);
        let (width, _) = w.current().preview_size();
        let size = w.size;
        mode(&mut w, Mode::Editor);
        assert!(w.current().output.hidden());
        assert!(w.current().preview_size().0 >= width * 2);
        mode(&mut w, Mode::Separate);
        let id = w.windows.second.unwrap();
        action(
            &mut w,
            Action::Native(id, window::Event::Resized(Size::new(900., BAR + 600.))),
        );
        action(&mut w, Action::Native(id, window::Event::Rescaled(1.5)));
        action(&mut w, Action::Zoom(50));
        assert_eq!(w.size, size);
        assert_eq!(w.current().scale, 1.);
        assert_eq!(w.current().output.viewport((1, 1), 1.), (600, 400, 2.25));
        let (tx, rx) = mpsc::channel();
        w.tabs[0].preview = Some(tx);
        action(&mut w, Action::Sync(false));
        w.current().send(Command::Reveal(42));
        assert!(!rx.try_iter().any(|c| matches!(c, Command::Reveal(_))));
        action(&mut w, Action::Fullscreen);
        assert!(w.windows.fullscreen);
        action(&mut w, Action::Native(id, window::Event::CloseRequested));
        assert!(w.windows.second.is_none() && w.closing.is_none());
        assert_eq!(w.current().preview_size().0, width);
        assert!(w.current().output.split());
        mode(&mut w, Mode::Separate);
        action(&mut w, Action::Native(id, window::Event::Closed));
        assert!(w.windows.detached());
        assert_ne!(w.windows.second, Some(id));
    }

    #[test]
    fn pinned_book_receives_live_chapter_text_and_releases_closed_tab() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        let chapter = dir.path().join("chapter.adoc");
        fs::write(&main, "= Title\n\ninclude::chapter.adoc[]").unwrap();
        fs::write(&chapter, "Chapter").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.open(chapter.clone());
        let _ = w.open(main.clone());
        w.project.main = Some(main.clone());
        let book = w.current().id;
        mode(&mut w, Mode::Separate);
        action(&mut w, Action::Pin(true));
        let _ = w.update(Event::Select(0));
        let id = w.current().id;
        let _ = w.update(Event::Tab(
            id,
            Message::Document(Input::Insert("New ".into())),
        ));
        let t = &w.tabs[w.preview_index()];
        assert_eq!(t.id, book);
        assert_eq!(t.buffers[0].1, "New Chapter");
        let a = crate::analysis::book::analyze(
            &t.text,
            Some(&main),
            t.buffers.clone(),
            Default::default(),
            Some(&main),
            false,
        );
        assert!(a.body.contains("New Chapter"));
        let map = a.book.unwrap();
        let path = adoctra_host::canonicalize(&chapter).unwrap();
        let offset = map.included_block(&path, 0).unwrap();
        assert_eq!(map.destination(offset).unwrap().path.as_path(), path);
        let _ = w.update(Event::Close(book));
        assert!(w.windows.pin.is_none());
        assert_eq!(w.tabs[w.preview_index()].id, id);
        assert!(w.windows.detached());
    }

    #[test]
    fn session_keeps_normal_geometry_across_maximize_and_ignores_stale_events() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = Workspace::empty(true, false);
        w.state_path = Some(dir.path().join("session.json"));
        let _ = w.add(File::default());
        mode(&mut w, Mode::Separate);
        let id = w.windows.second.unwrap();
        action(
            &mut w,
            Action::Native(id, window::Event::Resized(Size::new(900., 650.))),
        );
        action(
            &mut w,
            Action::Geometry(id, 1, false, Some(Point::new(-1200., 100.))),
        );
        action(
            &mut w,
            Action::Native(id, window::Event::Resized(Size::new(1920., 1080.))),
        );
        action(&mut w, Action::Geometry(id, 2, true, None));
        action(&mut w, Action::Geometry(id, 1, false, None));
        action(&mut w, Action::Zoom(10));
        w.save_session(w.current().id).unwrap();
        let mut restored = Workspace::empty(true, false);
        restored.state_path = w.state_path.clone();
        let _ = restored.load_session(false);
        let p = restored.settings.preview;
        assert_eq!(p.size, (900., 650.));
        assert_eq!(p.position, Some((-1200., 100.)));
        assert!(p.maximized);
        assert_eq!(p.zoom, 110);
    }
}
