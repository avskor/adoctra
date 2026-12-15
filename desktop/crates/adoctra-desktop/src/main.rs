//! `adoctra-desktop` — the desktop editor, as a measuring prototype.
//!
//! One window: the source in a text editor coloured by the parser's tokens,
//! a gutter naming the block that starts on each line, and the converted
//! document painted by a Rust HTML engine. It exists to answer the questions
//! of the checkpoint in docs/implementation-plan.adoc («Нативный редактор»):
//! whether the editor widget and the preview engine carry a real document.
//!
//! ```text
//! adoctra-desktop [--debug] [--legacy-editor] [file.adoc ...]
//! ```
//!
//! The text is parsed off the interface thread after every edit; while a
//! parse runs, later edits wait and only the last text is parsed next. The
//! status line shows what each stage took.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod analysis;
mod appearance;
mod clipboard;
mod diagrams;
mod document;
mod export;
mod files;
mod menu;
mod navigation;
mod preview;
mod preview_input;
mod problems;
mod project;
mod raster;
mod recent;
mod recovery;
mod resources;
mod spelling;
mod tabs;
mod typography;
use crate::i18n::tr;
use tabs::Workspace;
#[cfg(target_os = "linux")]
mod wslg;

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Instant;

use iced::futures::{SinkExt, Stream, StreamExt};
use iced::widget::{canvas, column, container, mouse_area, row, text};
use iced::{
    Color, Element, Font, Length, Point, Rectangle, Size, Subscription, Task, Theme, mouse,
};
use iced_code_editor::{
    CodeEditor, Diagnostic, DiagnosticSeverity, LspPosition, LspRange, Message as EditorMessage,
    RangeStyle,
};

use analysis::{Analysis, Tone};
use document::{
    Input,
    search::{self, Find},
};
use preview::{Command, Frame};

/// The width of the block gutter and the height of the status line.
const GUTTER: f32 = 64.0;
const STATUS: f32 = 26.0;
/// One step of the mouse wheel over the preview, in CSS pixels.
const WHEEL_LINE: f32 = 48.0;

#[cfg(test)]
const SAMPLE: &str = "= Document\n\n== Section\n\nA paragraph with *strong* text and `code`.\n\n\
                      * one\n* two\n\nNOTE: An admonition.\n\n[source,rust]\n----\nfn main() {}\n----\n";

fn main() -> iced::Result {
    #[cfg(target_os = "linux")]
    wslg::prefer_xwayland();

    #[cfg(target_os = "macos")]
    let (_registration, inbox) = fmv_macos_events::Registration::install();
    #[cfg(target_os = "macos")]
    let boot = move || Workspace::boot_with_finder(inbox.clone());
    #[cfg(not(target_os = "macos"))]
    let boot = Workspace::boot;
    iced::daemon(boot, Workspace::update, Workspace::window_view)
        .font(typography::INTER)
        .font(typography::MONO)
        .default_font(Font::with_name("Inter"))
        .title(Workspace::window_title)
        .subscription(Workspace::subscription)
        .theme(|_: &Workspace, _| appearance::theme())
        .run()
}

fn window_settings() -> iced::window::Settings {
    iced::window::Settings {
        size: Size::new(1280., 800.),
        exit_on_close_request: false,
        icon: Some(
            iced::window::icon::from_file_data(include_bytes!("../../../assets/adoctra.png"), None)
                .expect("bundled application icon"),
        ),
        #[cfg(target_os = "linux")]
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: "adoctra-desktop".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[derive(Debug, Clone)]
enum Message {
    GitLine(Option<usize>),
    Term(Arc<()>, spelling::Scope),
    Suggest(usize, iced::Rectangle),
    Suggestions(Arc<()>, Vec<String>),
    Follow(usize),
    ToggleBook,
    File(files::Command),
    Editor(EditorMessage),
    Document(document::Input),
    ClipboardImage(Arc<clipboard::Paste>),
    TableCsv(String),
    Paths(Arc<()>, Arc<[project::Entry]>),
    Navigate(navigation::Navigation),
    Problems(problems::Problems),
    Diagram(diagrams::Action),
    Parsed {
        revision: u64,
        analysis: Arc<Analysis>,
        ms: f64,
    },
    PreviewReady(Sender<Command>),
    Frame(Arc<Frame>),
    PreviewWheel(f32),
    PreviewGesture(u64, preview::Gesture),
    Resized(Size),
    Scale(f32),
}

/// Per-tab state. Parse tasks and preview streams are routed by id.
struct App {
    id: u64,
    debug: bool,
    file: files::File,
    spelling: spelling::Checker,
    backup: recovery::Backup,
    diagrams: Option<diagrams::Session>,
    diagram_config: diagrams::Settings,
    preview_style: typography::TextStyle,
    preview_css: Option<std::path::PathBuf>,
    diagram_draft: Option<diagrams::Draft>,
    diagram_override: Option<diagrams::Settings>,
    buffers: resources::Buffers,
    book: Option<std::path::PathBuf>,
    local_preview: bool,
    book_default_local: bool,
    book_tree: bool,
    editor: CodeEditor,
    document: Option<document::Document>,
    /// The text the last parse was asked for.
    text: String,
    /// Unlike the preview revision, this excludes layout and resource refreshes.
    text_revision: u64,
    revision: u64,
    /// A parse runs; `stale` when the text changed since it started.
    parsing: bool,
    pending_anchor: Option<String>,
    stale: bool,
    cached_diagrams_only: bool,
    analysis: Arc<Analysis>,
    cursor_line: usize,
    preview_cell: Option<usize>,
    scroll_line: Option<usize>,
    navigation: navigation::State,
    problems_open: bool,
    pending_reveal: bool,
    preview: Option<Sender<Command>>,
    frame: Option<raster::Raster>,
    page: preview_input::View,
    window: Size,
    output: tabs::windows::Output,
    scale: f32,
    timing: Timing,
}

/// What the last run of each stage took, in milliseconds.
#[derive(Debug, Default, Clone, Copy)]
struct Timing {
    parse: f64,
    layout: f64,
    paint: f64,
}

impl App {
    fn code_editor(text: &str) -> CodeEditor {
        let mut editor = CodeEditor::new(text, "txt");
        editor.set_theme(iced_code_editor::theme::from_iced_theme(
            &appearance::theme(),
        ));
        editor.set_wrap_enabled(false);
        editor
    }

    /// The window on `text`, and the task that parses it.
    #[cfg(test)]
    fn new(text: String) -> (Self, Task<Message>) {
        Self::with_mode(text, false)
    }

    #[cfg(test)]
    fn with_mode(text: String, document: bool) -> (Self, Task<Message>) {
        Self::from_file(
            files::File::untitled(&text),
            document,
            1,
            false,
            Size::new(1280., 800.),
            Default::default(),
            Default::default(),
        )
    }

    fn from_file(
        file: files::File,
        document: bool,
        id: u64,
        debug: bool,
        window: Size,
        buffers: resources::Buffers,
        spelling: spelling::Checker,
    ) -> (Self, Task<Message>) {
        let text = file.saved.clone();
        // A syntax the widget does not know: its own highlighting stays out
        // of the way of the parser's tokens.
        let mut app = Self {
            file,
            spelling,
            backup: Default::default(),
            diagrams: None,
            diagram_config: Default::default(),
            preview_css: None,
            preview_style: typography::TextStyle::PREVIEW,
            diagram_draft: None,
            diagram_override: None,
            buffers,
            book: None,
            local_preview: false,
            book_default_local: false,
            book_tree: false,
            id,
            debug,
            editor: Self::code_editor(if document { "" } else { &text }),
            document: document.then(|| document::Document::new(&text)),
            text: String::new(),
            text_revision: 0,
            revision: 0,
            parsing: false,
            pending_anchor: None,
            stale: false,
            cached_diagrams_only: false,
            analysis: Arc::default(),
            cursor_line: 0,
            preview_cell: None,
            scroll_line: None,
            navigation: navigation::State::default(),
            problems_open: false,
            pending_reveal: false,
            preview: None,
            frame: None,
            page: preview_input::View::default(),
            window,
            output: Default::default(),
            scale: 1.0,
            timing: Timing::default(),
        };
        let parse = app.text_changed(text);
        app.render_document();
        let scale = iced::window::oldest()
            .and_then(iced::window::scale_factor)
            .map(Message::Scale);
        (app, Task::batch([parse, scale]))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        if matches!(
            message,
            Message::Resized(_)
                | Message::PreviewGesture(..)
                | Message::Problems(_)
                | Message::Navigate(_)
        ) && let Some(doc) = &mut self.document
        {
            doc.close_correction();
        }
        match message {
            Message::GitLine(_) | Message::Term(..) | Message::File(_) => {
                unreachable!("file commands are routed by the workspace")
            }
            Message::Editor(_)
            | Message::Document(_)
            | Message::Navigate(_)
            | Message::Problems(_)
                if self.prompting() =>
            {
                Task::none()
            }
            Message::Diagram(_) => unreachable!("diagram settings are routed by the workspace"),
            Message::Problems(cmd) => self.problems(cmd),
            Message::Navigate(cmd) => self.navigate(cmd),
            Message::Suggest(index, area) => {
                if !self.parsing
                    && !self.prompting()
                    && let Some(doc) = &mut self.document
                {
                    return doc.suggest(index, area, &self.text, &self.analysis, &self.spelling);
                }
                Task::none()
            }
            Message::Suggestions(request, words) => {
                if let Some(doc) = &mut self.document {
                    doc.suggestions(request, words);
                }
                Task::none()
            }
            Message::Paths(request, entries) => {
                if let Some(doc) = &mut self.document {
                    doc.paths_loaded(request, entries);
                }
                Task::none()
            }
            Message::ClipboardImage(_) | Message::TableCsv(_) => {
                unreachable!("workspace routes file operations")
            }
            Message::Document(Input::PasteImage) => self.read_clipboard_image(),
            Message::Document(input) => {
                self.clear_selection();
                let Some(doc) = &mut self.document else {
                    return Task::none();
                };
                if let Some(task) = doc.table_transfer(&input, &self.text, &self.analysis) {
                    return task;
                }
                let size =
                    |d: &document::Document| (d.gutter(), d.search.height(self.window.width));
                let old_size = size(doc);
                let scrolling = matches!(
                    input,
                    Input::Action(cosmic_text::Action::Scroll { .. }) | Input::Jump(_)
                );
                let changed = doc.update(input, &self.text, &self.analysis);
                let focus = doc.search.focus.take().map(|field| {
                    Task::batch([
                        iced::widget::operation::focus(field),
                        iced::widget::operation::select_all(field),
                    ])
                });
                let paths = doc.path_task(self.file.path.as_deref());
                let resize = old_size != size(doc);
                let task = Task::batch([
                    paths,
                    changed.map_or_else(Task::none, |s| self.text_changed(s)),
                ]);
                self.render_document();
                self.follow_cursor();
                if scrolling
                    && let Some((line, byte)) =
                        self.document.as_ref().and_then(|d| d.visible_position())
                {
                    self.scroll_line = Some(line);
                    if !self.parsing {
                        self.send(Command::Reveal(byte));
                    }
                }
                if resize {
                    self.send_viewport();
                }
                if let Some(focus) = focus {
                    Task::batch([task, focus])
                } else {
                    task
                }
            }
            Message::Editor(event) => {
                if may_edit(&event)
                    || matches!(
                        event,
                        EditorMessage::MouseClick(_) | EditorMessage::ArrowKey(..)
                    )
                {
                    self.clear_selection();
                }
                let task = self.editor.update(&event).map(Message::Editor);
                let parse = if may_edit(&event) {
                    let text = self.editor.content();
                    if text == self.text {
                        Task::none()
                    } else {
                        self.text_changed(text)
                    }
                } else {
                    Task::none()
                };
                self.follow_cursor();
                Task::batch([task, parse])
            }
            Message::ToggleBook if self.book.is_some() && !self.prompting() => {
                self.local_preview = !self.local_preview;
                self.pending_reveal = true;
                self.refresh_preview(true)
            }
            Message::ToggleBook | Message::Follow(_) => Task::none(),
            Message::Parsed {
                revision,
                analysis,
                ms,
            } => {
                self.parsing = false;
                self.timing.parse = ms;
                if revision == self.revision {
                    self.show(revision, analysis);
                }
                if std::mem::take(&mut self.stale) {
                    self.parse()
                } else if let Some(id) = self.pending_anchor.take() {
                    self.go_anchor(id)
                } else {
                    Task::none()
                }
            }
            Message::PreviewReady(commands) => {
                self.preview = Some(commands);
                self.send_viewport();
                if !self.parsing {
                    self.send(Command::Body {
                        reveal: None,
                        revision: self.revision,
                        html: self.analysis.body.clone(),
                    });
                }
                Task::none()
            }
            Message::Frame(frame) if frame.revision == 0 => Task::none(),
            Message::Frame(frame) => {
                if frame.layout_ms > 0.0 {
                    self.timing.layout = frame.layout_ms;
                }
                self.timing.paint = frame.paint_ms;
                self.frame.get_or_insert_default().update(
                    frame.width,
                    frame.height,
                    frame.scale / self.output.zoom(),
                    &frame.pixels,
                );
                self.painted(&frame)
            }
            Message::PreviewGesture(layout, gesture) => {
                if !self.parsing && !self.prompting() && self.preview_input().layout == layout {
                    self.gesture(gesture);
                }
                Task::none()
            }
            Message::PreviewWheel(delta) => {
                self.pending_reveal = false;
                self.send(Command::ScrollBy(delta / self.output.zoom()));
                Task::none()
            }
            Message::Resized(size) => {
                self.window = size;
                self.render_document();
                self.send_viewport();
                Task::none()
            }
            Message::Scale(scale) => {
                self.scale = scale;
                self.send_viewport();
                Task::none()
            }
        }
    }

    /// The text was edited: parse it, now or after the running parse.
    fn text_changed(&mut self, text: String) -> Task<Message> {
        self.pending_anchor = None;
        self.file.dirty =
            self.file.recovered.is_some() || self.file.kept || self.file.saved != text;
        if !self.file.dirty {
            self.backup.clear();
        }
        if self.text != text {
            self.text_revision += 1;
        }
        self.text = text;
        self.refresh()
    }

    fn reload_file(&mut self, file: files::File) -> Task<Message> {
        let text = file.saved.clone();
        self.file = file;
        self.diagram_override = None;
        self.diagrams = None;
        self.diagram_config = Default::default();
        self.clear_selection();
        if let Some(old) = self.document.take() {
            let (line, col) = old.char_position();
            let mut doc = document::Document::new(&text);
            doc.whitespace = old.whitespace;
            doc.english_templates = old.english_templates;
            doc.set_source_style(old.source_style);
            doc.set_view(old.numbers, old.zoom());
            doc.restore_tools(old);
            doc.update(
                Input::GoTo(line.min(doc.last_line()), col),
                &text,
                &self.analysis,
            );
            self.document = Some(doc);
        } else {
            self.editor = Self::code_editor(&text);
        }
        let task = self.text_changed(text);
        self.follow_cursor();
        self.render_document();
        self.send_viewport();
        task
    }

    fn refresh(&mut self) -> Task<Message> {
        self.refresh_preview(false)
    }

    fn refresh_preview(&mut self, cached_diagrams_only: bool) -> Task<Message> {
        if let Some(doc) = &mut self.document {
            doc.close_correction();
        }
        self.cached_diagrams_only = cached_diagrams_only;
        if let Some(session) = &mut self.diagrams {
            session.invalidate();
        }
        self.revision += 1;
        if self.parsing {
            self.stale = true;
            Task::none()
        } else {
            self.parse()
        }
    }

    fn parse(&mut self) -> Task<Message> {
        self.parsing = true;
        let (revision, text) = (self.revision, self.text.clone());
        let path = self.file.path.clone();
        let buffers = self.buffers.clone();
        let spelling = self.spelling.clone();
        let local_preview = self.local_preview;
        let css = self.preview_css.clone();
        let book = self.book.clone().filter(|p| {
            self.book_tree || !self.local_preview || self.file.path.as_ref() == Some(p)
        });
        let mut images = self.file.images.clone();
        images.diagrams = self.diagrams.as_ref().map(|session| {
            let mut revision = session.revision();
            revision.cached_only = self.cached_diagrams_only;
            revision
        });
        Task::perform(
            async move {
                let started = Instant::now();
                let enabled = css.is_some()
                    || images.diagrams.is_some()
                    || book.is_some()
                    || spelling.enabled();
                let analyze = move || {
                    let mut a = analysis::book::analyze(
                        &text,
                        path.as_deref(),
                        buffers,
                        images,
                        book.as_deref(),
                        local_preview,
                    );
                    if let Some(path) = css {
                        analysis::styles::selected(&mut a, &path);
                    }
                    spelling.check(&text, &mut a);
                    a
                };
                let analysis = if enabled {
                    blocking::unblock(analyze).await
                } else {
                    analyze()
                };
                (analysis, started.elapsed().as_secs_f64() * 1000.0)
            },
            move |(analysis, ms)| Message::Parsed {
                revision,
                analysis: Arc::new(analysis),
                ms,
            },
        )
    }

    /// Draw the result of a parse: colours, diagnostics, labels, preview.
    fn show(&mut self, revision: u64, analysis: Arc<Analysis>) {
        if let Some(doc) = &mut self.document {
            doc.parsed();
        } else {
            let styles = analysis
                .paints
                .iter()
                .map(|paint| RangeStyle {
                    line: paint.line,
                    start: paint.start,
                    end: paint.end,
                    color: tone_color(paint.tone),
                })
                .collect();
            self.editor.set_range_styles("adoctra", styles);
            let position = |(line, character): (usize, usize)| LspPosition {
                line: line as u32,
                character: character as u32,
            };
            let diagnostics = analysis
                .marks
                .iter()
                .map(|mark| {
                    let severity = match mark.severity {
                        adoctra_core::Severity::Error => DiagnosticSeverity::Error,
                        adoctra_core::Severity::Warning => DiagnosticSeverity::Warning,
                        adoctra_core::Severity::Info => DiagnosticSeverity::Information,
                    };
                    let range = LspRange {
                        start: position(mark.start),
                        end: position(mark.end),
                    };
                    Diagnostic::new(range, severity, mark.message.clone())
                })
                .collect();
            self.editor.set_diagnostics(diagnostics);
        }
        self.preview_cell = self
            .document
            .as_ref()
            .and_then(|d| d.active_cell(&self.text, &analysis));
        let reveal = if std::mem::take(&mut self.pending_reveal) {
            self.preview_cell
                .or_else(|| analysis.line_starts.get(self.cursor_line).copied())
        } else {
            None
        };
        self.send(Command::Body {
            reveal,
            revision,
            html: analysis.body.clone(),
        });
        self.navigation.reconcile(
            self.analysis.headings(self.book_tree),
            analysis.headings(self.book_tree),
        );
        self.analysis = analysis;
        self.render_document();
    }

    fn render_document(&mut self) {
        let (w, h) = self.preview_size();
        if let Some(doc) = &mut self.document {
            doc.render(
                Size::new((w as f32 - 20.).max(1.), h as f32),
                &self.analysis,
            );
        }
    }

    /// When the cursor moves to another line, the preview shows its block.
    fn follow_cursor(&mut self) {
        self.scroll_line = None;
        let line = self
            .document
            .as_ref()
            .map_or_else(|| self.editor.cursor_position().0, |d| d.line());
        let cell = if self.parsing {
            None
        } else {
            self.document
                .as_ref()
                .and_then(|d| d.active_cell(&self.text, &self.analysis))
        };
        let changed = cell != self.preview_cell;
        if changed && !self.parsing {
            self.preview_cell = cell;
            self.send(Command::Cell(cell));
        }
        if line != self.cursor_line || changed && cell.is_some() {
            self.cursor_line = line;
            // The new line may not exist yet in the last parsed source.
            if self.parsing {
                self.pending_reveal = true;
            } else if let Some(byte) = cell.or_else(|| self.analysis.line_starts.get(line).copied())
            {
                self.send(Command::Reveal(byte));
            }
        }
    }

    /// The preview's part of the window, in CSS pixels.
    fn preview_size(&self) -> (u32, u32) {
        let gutter = self.document.as_ref().map_or(GUTTER, |d| d.gutter());
        let bar = self
            .document
            .as_ref()
            .map_or(0., |doc| doc.search.height(self.window.width));
        let columns = if self.output.split() { 2. } else { 1. };
        let width = ((self.window.width - gutter) / columns).floor().max(1.0);
        let height =
            (self.window.height - STATUS - bar - self.problems_height() - self.notice_height())
                .floor()
                .max(1.0);
        (width as u32, height as u32)
    }

    fn send_viewport(&self) {
        let (width, height, scale) = self.output.viewport(self.preview_size(), self.scale);
        self.send(Command::Viewport {
            typography: self.preview_style,
            dark: appearance::dark(),
            width,
            height,
            scale,
        });
    }

    fn send(&self, mut command: Command) {
        if self.output.hidden() {
            return;
        }
        if !self.output.sync() {
            match &mut command {
                Command::Reveal(_) => return,
                Command::Body { reveal, .. } => *reveal = None,
                _ => {}
            }
        }
        if let Some(preview) = &self.preview {
            // The thread ends when its tab closes.
            let body = matches!(command, Command::Body { .. });
            let _ = preview.send(command);
            if body && self.preview_cell.is_some() {
                let _ = preview.send(Command::Cell(self.preview_cell));
            }
        }
    }

    fn go_anchor(&mut self, id: String) -> Task<Message> {
        if let Some(def) = self
            .analysis
            .symbols
            .definitions
            .iter()
            .find(|def| def.id == id)
        {
            let at = def.range.start;
            let lines = &self.analysis.line_starts;
            let line = lines.partition_point(|&b| b <= at) - 1;
            return self.go_to((line, self.text[lines[line]..at].chars().count()));
        }
        if let Some(&point) = self.analysis.locations.get(&id) {
            self.go_to(point)
        } else {
            self.file.error = Some(ui_format!(
                "Якорь «{id}» не найден",
                "Anchor “{id}” not found"
            ));
            Task::none()
        }
    }

    #[cfg(test)]
    fn view(&self) -> Element<'_, Message> {
        self.view_with_links(false, None)
    }

    fn preview_view(&self) -> Element<'_, Message> {
        let page: Element<'_, Message> = match &self.frame {
            Some(frame) => frame.view(),
            None => text("…").into(),
        };
        let preview = mouse_area(
            container(
                iced::widget::stack![
                    page,
                    canvas(self.preview_input())
                        .width(Length::Fill)
                        .height(Length::Fill)
                ]
                .width(Length::Fill)
                .height(Length::Fill)
                .clip(true),
            )
            .width(Length::FillPortion(1))
            .height(Length::Fill)
            .style(|_| container::background(appearance::choose(Color::WHITE, appearance::BASE))),
        )
        .on_scroll(|delta| {
            Message::PreviewWheel(match delta {
                mouse::ScrollDelta::Lines { y, .. } => -y * WHEEL_LINE,
                mouse::ScrollDelta::Pixels { y, .. } => -y,
            })
        });

        preview.into()
    }

    fn view_with_links<'a>(
        &'a self,
        show_links: bool,
        project: Option<&'a tabs::diagnostics::State>,
    ) -> Element<'a, Message> {
        if let Some(settings) = &self.diagram_draft {
            return settings.view(self.display_name(), self.analysis.offer_kroki);
        }
        if self.prompting() {
            return self.prompt();
        }
        let (gutter, editor) = if let Some(doc) = &self.document {
            doc.view(
                &self.text,
                &self.analysis,
                self.page.selection.is_some(),
                show_links && !self.parsing,
            )
        } else {
            let gutter = canvas(Gutter {
                analysis: &self.analysis,
                line_height: self.editor.line_height(),
                scroll: self.editor.viewport_scroll(),
                active: self.cursor_line,
            })
            .width(GUTTER)
            .height(Length::Fill);

            let editor = container(self.editor.view().map(Message::Editor))
                .width(Length::FillPortion(1))
                .height(Length::Fill);

            (gutter.into(), editor.into())
        };
        let (line, col, zoom) = if let Some(doc) = &self.document {
            doc.position()
        } else {
            let (line, col) = self.editor.cursor_position();
            (line + 1, col + 1, 100)
        };
        let details = if self.debug {
            ui_format!(
                "{} · {} КиБ · строк {} · сообщений {} · разбор {:.1} мс · раскладка {:.1} мс · отрисовка {:.1} мс · масштаб {}",
                "{} · {} KiB · {} lines · {} diagnostics · parse {:.1} ms · layout {:.1} ms · paint {:.1} ms · scale {}",
                if self.document.is_some() {
                    "cosmic-text"
                } else {
                    "iced-code-editor"
                },
                self.text.len() / 1024,
                self.analysis.line_starts.len(),
                self.analysis.marks.len(),
                self.timing.parse,
                self.timing.layout,
                self.timing.paint,
                self.scale
            )
        } else if let Some(counts) = self
            .document
            .as_ref()
            .and_then(|doc| doc.selection_counts(&self.text))
        {
            ui_format!(
                "Строка {line}, столбец {col} · выделено строк {} · слов {} · знаков {} · ≈ {} мин · {} · {zoom} %",
                "Line {line}, column {col} · selection: {} lines · {} words · {} characters · ≈ {} min · {} · {zoom} %",
                counts.lines,
                counts.words,
                counts.characters,
                counts.words.div_ceil(200),
                self.file.format()
            )
        } else {
            ui_format!(
                "Строка {line}, столбец {col} · слов {} · знаков {} · ≈ {} мин · {} · {zoom} %",
                "Line {line}, column {col} · {} words · {} characters · ≈ {} min · {} · {zoom} %",
                self.analysis.words,
                self.analysis.characters,
                self.analysis.words.div_ceil(200),
                self.file.format()
            )
        };
        let status = container(text(details).size(13))
            .padding([4, 10])
            .height(STATUS)
            .width(Length::Fill);

        let mut content = column![];
        if self.notice_height() > 0. {
            content = content.push(self.notice());
        }
        let mut controls = row![];
        if let Some(doc) = &self.document {
            if doc.search.open {
                content = content.push(doc.search.bar(self.window.width));
            }
            use iced::widget::button;
            controls = row![
                button(text(tr("Поиск", "Find")).size(13))
                    .style(button::text)
                    .on_press(Message::Document(Input::Find(Find::Open))),
                button(
                    text(if doc.numbers {
                        tr("Скрыть номера", "Hide numbers")
                    } else {
                        tr("Номера строк", "Line numbers")
                    })
                    .size(13)
                )
                .style(button::text)
                .on_press(Message::Document(Input::Numbers))
            ]
            .height(STATUS);
        }
        if self.document.is_some() && (self.analysis.has_diagrams || self.diagrams.is_some()) {
            let label = match self.diagram_config.mode {
                diagrams::Mode::Off => tr("Включить диаграммы…", "Enable diagrams…"),
                diagrams::Mode::Local => tr("Диаграммы · локально", "Diagrams · local"),
                diagrams::Mode::Online => tr("Диаграммы · Kroki", "Diagrams · Kroki"),
                diagrams::Mode::Auto if self.analysis.offer_kroki => {
                    tr("Разрешить Kroki…", "Allow Kroki…")
                }
                diagrams::Mode::Auto => tr("Диаграммы · авто", "Diagrams · auto"),
            };
            controls = controls.push(
                iced::widget::button(text(label).size(13))
                    .style(iced::widget::button::text)
                    .on_press(Message::Diagram(diagrams::Action::Open)),
            );
        }
        if let Some(main) = &self.book
            && self.file.path.as_ref() != Some(main)
        {
            use iced::widget::{button, tooltip};
            let label = if self.local_preview {
                tr("Документ", "Document")
            } else if self.parsing {
                tr("Книга…", "Book…")
            } else if self.analysis.book.is_some() {
                tr("Книга", "Book")
            } else {
                tr("Вне книги", "Outside book")
            };
            let tip = if self.local_preview {
                tr("Показать книгу", "Show book")
            } else if !self.parsing && self.analysis.book.is_none() {
                tr(
                    "Файл не включён или книга недоступна",
                    "File not included or book unavailable",
                )
            } else {
                tr("Показать только документ", "Show only this document")
            };
            controls = controls.push(
                tooltip(
                    button(text(label).size(13))
                        .style(button::text)
                        .on_press(Message::ToggleBook),
                    text(format!("{tip} · {}", main.display())).size(13),
                    tooltip::Position::Top,
                )
                .style(container::rounded_box),
            );
        }
        let mut panes = row![gutter, editor].height(Length::Fill);
        if self.output.split() {
            panes = panes.push(self.preview_view());
        }
        content = content.push(panes);
        if self.problems_open {
            content = content.push(self.problems_panel(project));
        }
        content
            .push(
                row![
                    controls,
                    self.document
                        .as_ref()
                        .filter(|d| !d.branch.is_empty())
                        .map(|d| iced::widget::button(
                            text(format!(
                                "Git  {:.24}   +{} −{}",
                                d.branch, d.git.added, d.git.removed
                            ))
                            .size(13)
                        )
                        .style(iced::widget::button::text)
                        .padding([3, 5])
                        .on_press(Message::GitLine(None))),
                    self.problems_button(project.filter(|s| s.active).map(|s| s.count())),
                    status
                ]
                .height(STATUS),
            )
            .into()
    }

    fn search_subscription(&self) -> Subscription<Message> {
        if self.diagram_draft.is_some() {
            return iced::event::listen_with(|event, _, _| match event {
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                    key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                    ..
                }) => Some(Message::Diagram(diagrams::Action::Cancel)),
                _ => None,
            });
        }
        if self.document.as_ref().is_some_and(|d| d.search.open) {
            iced::event::listen_with(|event, _, _| match event {
                iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                    key, modifiers, ..
                }) => search::shortcut(key.as_ref(), modifiers)
                    .map(|op| Message::Document(Input::Find(op))),
                _ => None,
            })
        } else {
            Subscription::none()
        }
    }
}

/// The preview thread as a stream: first its command channel, then every
/// frame it paints.
fn preview_frames() -> impl Stream<Item = Message> {
    iced::stream::channel(4, async |mut output| {
        let (frames, mut painted) = iced::futures::channel::mpsc::unbounded();
        let commands = preview::spawn(move |frame| frames.unbounded_send(frame).is_ok());
        if output.send(Message::PreviewReady(commands)).await.is_err() {
            return;
        }
        while let Some(mut frame) = painted.next().await {
            // Frames painted while the interface was busy are skipped.
            while frame.jump.is_none()
                && frame.antora_page.is_none()
                && frame.picture.is_none()
                && let Ok(newer) = painted.try_recv()
            {
                frame = newer;
            }
            if output.send(Message::Frame(Arc::new(frame))).await.is_err() {
                return;
            }
        }
    })
}

/// Whether an editor message can change the text. Pointer movement and the
/// cursor's blinking cannot, and they arrive far more often than edits.
fn may_edit(message: &EditorMessage) -> bool {
    !matches!(
        message,
        EditorMessage::Tick
            | EditorMessage::MouseHover(_)
            | EditorMessage::MouseDrag(_)
            | EditorMessage::MouseClick(_)
            | EditorMessage::MouseRelease
            | EditorMessage::Scrolled(_)
            | EditorMessage::HorizontalScrolled(_)
            | EditorMessage::ArrowKey(..)
    )
}

/// The browser editor's light theme (`editor-core/src/theme.ts`).
fn tone_color(tone: Tone) -> Color {
    match tone {
        Tone::Accent => appearance::choose(Color::from_rgb8(0x25, 0x63, 0xeb), appearance::ACCENT),
        Tone::Markup => {
            appearance::choose(Color::from_rgb8(0x93, 0x33, 0xea), iced::color!(0xcba6f7))
        }
        Tone::Verbatim => {
            appearance::choose(Color::from_rgb8(0x0f, 0x76, 0x6e), iced::color!(0x94e2d5))
        }
        Tone::Link => {
            appearance::choose(Color::from_rgb8(0x1d, 0x4e, 0xd8), iced::color!(0x89dceb))
        }
        Tone::Comment => appearance::choose(Color::from_rgb8(0x9c, 0xa3, 0xaf), appearance::MUTED),
        Tone::Muted => appearance::choose(Color::from_rgb8(0x6b, 0x72, 0x80), appearance::MUTED),
    }
}

/// The block gutter: the label of the block starting on each visible line
/// and a bar beside the cursor's line.
struct Gutter<'a> {
    analysis: &'a Analysis,
    line_height: f32,
    scroll: f32,
    active: usize,
}

impl Gutter<'_> {
    /// The labels in view: `(top, text)` in the gutter's own coordinates.
    fn visible(&self, height: f32) -> impl Iterator<Item = (f32, &str)> {
        let line_height = self.line_height.max(1.0);
        self.analysis.labels.iter().filter_map(move |label| {
            let top = label.line as f32 * line_height - self.scroll;
            (top > -line_height && top < height).then_some((top, label.text.as_str()))
        })
    }
}

impl<Message> canvas::Program<Message> for Gutter<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.fill_rectangle(
            Point::ORIGIN,
            bounds.size(),
            appearance::choose(Color::from_rgb8(0xf3, 0xf4, 0xf6), appearance::PANEL),
        );
        let active = self.active as f32 * self.line_height - self.scroll;
        frame.fill_rectangle(
            Point::new(bounds.width - 3.0, active),
            Size::new(3.0, self.line_height),
            appearance::choose(Color::from_rgb8(0x25, 0x63, 0xeb), appearance::ACCENT),
        );
        for (top, label) in self.visible(bounds.height) {
            frame.fill_text(canvas::Text {
                content: label.to_owned(),
                position: Point::new(6.0, top + (self.line_height - 12.0) / 2.0 - 1.0),
                color: appearance::choose(Color::from_rgb8(0x6b, 0x72, 0x80), appearance::MUTED),
                size: 12.0.into(),
                font: Font::with_name("JetBrains Mono"),
                ..canvas::Text::default()
            });
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gutter_shows_the_labels_of_the_lines_in_view() {
        let analysis = analysis::analyze("= T\n\none\n\ntwo\n\nthree\n");
        let gutter = Gutter {
            analysis: &analysis,
            line_height: 20.0,
            scroll: 50.0,
            active: 0,
        };
        // Lines 0, 2, 4 and 6 are labelled; 60 pixels show lines 2.5 to 5.5,
        // and line 2 is still partly in view.
        let visible: Vec<_> = gutter.visible(60.0).collect();
        assert_eq!(visible, [(-10.0, "¶"), (30.0, "¶")]);
    }

    #[test]
    fn pointer_and_cursor_messages_do_not_ask_for_the_text() {
        assert!(!may_edit(&EditorMessage::Tick));
        assert!(!may_edit(&EditorMessage::MouseHover(Point::ORIGIN)));
        assert!(may_edit(&EditorMessage::CharacterInput('a')));
        assert!(may_edit(&EditorMessage::Paste("x".to_owned())));
        assert!(may_edit(&EditorMessage::Undo));
    }

    /// The whole window drawn without a display: the editor with the
    /// parser's colours, the gutter and a frame of the preview. The picture
    /// goes to `ADOCTRA_DESKTOP_SNAPSHOT` (a directory) for a human to look
    /// at; the test itself only requires that every part was painted.
    #[test]
    fn the_window_draws_the_source_the_gutter_and_the_preview() {
        let (mut app, _parse) = App::new(SAMPLE.to_owned());
        let analysis = Arc::new(analysis::analyze(SAMPLE));
        app.show(1, analysis.clone());
        assert_eq!(app.editor.content(), SAMPLE);
        assert!(app.editor.diagnostics().is_empty());

        let (width, height) = app.preview_size();
        assert_eq!((width, height), (608, 774));
        let mut preview = preview::Preview::new(width, height, 1.0);
        let frame = preview.handle([Command::Body {
            reveal: None,
            revision: 1,
            html: analysis.body.clone(),
        }]);
        let _ = app.update(Message::Frame(Arc::new(frame)));
        assert!(app.frame.is_some());
        assert!(app.timing.layout > 0.0 && app.timing.paint > 0.0);

        let size = app.window;
        let mut window =
            iced_test::simulator::Simulator::with_size(Default::default(), size, app.view());
        let snapshot = window.snapshot(&Theme::Light).expect("the window is drawn");
        let directory = std::env::var_os("ADOCTRA_DESKTOP_SNAPSHOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("adoctra-desktop-{}", std::process::id()))
            });
        let picture = directory.join("window");
        // A picture left by an earlier run is compared, not replaced.
        for stale in std::fs::read_dir(&directory)
            .into_iter()
            .flatten()
            .flatten()
        {
            let _ = std::fs::remove_file(stale.path());
        }
        assert!(
            snapshot
                .matches_image(&picture)
                .expect("the picture is written")
        );
        let written: Vec<_> = std::fs::read_dir(&directory).unwrap().flatten().collect();
        assert_eq!(written.len(), 1, "{written:?}");
        assert!(written[0].metadata().unwrap().len() > 10_000);
    }

    /// The cost of each step of an edit on a large document, printed for
    /// the checkpoint (not asserted: the numbers depend on the machine):
    ///
    /// ```text
    /// ADOCTRA_DESKTOP_DOCUMENT=../docs/implementation-plan.adoc \
    ///   cargo test --release -p adoctra-desktop -- --ignored --nocapture edit_costs
    /// ```
    #[test]
    #[ignore = "a measurement, run on request"]
    fn edit_costs_on_a_large_document() {
        let path = std::env::var("ADOCTRA_DESKTOP_DOCUMENT").expect("ADOCTRA_DESKTOP_DOCUMENT");
        let text = std::fs::read_to_string(&path).expect("the document is read");
        let millis = |started: Instant| started.elapsed().as_secs_f64() * 1000.0;
        let median = |mut values: Vec<f64>| {
            values.sort_by(f64::total_cmp);
            values[values.len() / 2]
        };

        println!(
            "document: {} KiB, {} lines",
            text.len() / 1024,
            text.lines().count()
        );
        let started = Instant::now();
        let mut editor = CodeEditor::new(&text, "txt");
        println!("create the widget:      {:8.2} ms", millis(started));
        let started = Instant::now();
        editor.set_wrap_enabled(false);
        println!("turn wrapping off:      {:8.2} ms", millis(started));
        drop(editor);
        let started = Instant::now();
        let (mut app, _parse) = App::new(text.clone());
        println!("open the window:        {:8.2} ms", millis(started));

        let started = Instant::now();
        let analysis = Arc::new(analysis::analyze(&text));
        println!("parse and convert:      {:8.2} ms", millis(started));
        println!(
            "  {} coloured ranges, {} labels, {} diagnostics, {} KiB of HTML",
            analysis.paints.len(),
            analysis.labels.len(),
            analysis.marks.len(),
            analysis.body.len() / 1024
        );
        let started = Instant::now();
        app.show(1, analysis.clone());
        println!("apply colours:          {:8.2} ms", millis(started));

        let mut typing = Vec::new();
        let mut reading = Vec::new();
        // The widget types only into the focused editor that was clicked.
        app.editor.request_focus();
        let _ = app
            .editor
            .update(&EditorMessage::MouseClick(Point::new(200.0, 10.0)));
        let _ = app.editor.update(&EditorMessage::MouseRelease);
        let before = app.editor.content().len();
        for _ in 0..25 {
            let started = Instant::now();
            let _ = app.editor.update(&EditorMessage::CharacterInput('x'));
            typing.push(millis(started));
            let started = Instant::now();
            let content = app.editor.content();
            reading.push(millis(started));
            drop(content);
        }
        assert_eq!(
            app.editor.content().len(),
            before + 25,
            "the characters were typed"
        );
        println!(
            "type one character:     {:8.3} ms (median of 25)",
            median(typing)
        );
        println!(
            "read the text back:     {:8.3} ms (median of 25)",
            median(reading)
        );

        let size = app.window;
        // What drawing costs whatever the document: the same window on the
        // sample text.
        let (small, _parse) = App::new(SAMPLE.to_owned());
        let mut baseline = Vec::new();
        for _ in 0..10 {
            let mut window =
                iced_test::simulator::Simulator::with_size(Default::default(), size, small.view());
            let started = Instant::now();
            let _ = window.snapshot(&Theme::Light).expect("the window is drawn");
            baseline.push(millis(started));
        }
        println!(
            "draw a small document:  {:8.2} ms (median of 10, headless)",
            median(baseline)
        );
        let mut drawing = Vec::new();
        for _ in 0..10 {
            let mut window =
                iced_test::simulator::Simulator::with_size(Default::default(), size, app.view());
            let started = Instant::now();
            let _ = window.snapshot(&Theme::Light).expect("the window is drawn");
            drawing.push(millis(started));
        }
        println!(
            "draw the window:        {:8.2} ms (median of 10, headless)",
            median(drawing)
        );

        let (width, height) = app.preview_size();
        for scale in [1.0, 2.0] {
            let mut preview = preview::Preview::new(width, height, scale);
            let first = preview.handle([Command::Body {
                reveal: None,
                revision: 1,
                html: analysis.body.clone(),
            }]);
            let again = preview.handle([Command::Body {
                reveal: None,
                revision: 2,
                html: analysis.body.clone(),
            }]);
            let mut scrolling = Vec::new();
            for _ in 0..20 {
                scrolling.push(preview.handle([Command::ScrollBy(300.0)]).paint_ms);
            }
            println!(
                "preview {width}x{height} at scale {scale}: first layout {:.1} ms, update {:.1} ms, \
                 frame {:.1} ms (median of 20 scroll steps)",
                first.layout_ms,
                again.layout_ms,
                median(scrolling)
            );
        }
    }

    #[test]
    fn search_toolbar_keeps_input_out_of_the_document() {
        let src =
            "= Путеводитель\n\n".to_string() + &"Текст с *разметкой* и _курсивом_.\n\n".repeat(75);
        let (mut app, _) = App::with_mode(src.clone(), true);
        app.show(1, Arc::new(analysis::analyze(&src)));
        for input in [
            Input::Numbers,
            Input::Find(Find::Open),
            Input::Find(Find::Query("разметкой".into())),
        ] {
            let _ = app.update(Message::Document(input));
        }
        let (w, h) = app.preview_size();
        assert_eq!(h, 730);
        let frame = preview::Preview::new(w, h, 1.).handle([Command::Body {
            reveal: None,
            revision: 1,
            html: app.analysis.body.clone(),
        }]);
        let _ = app.update(Message::Frame(Arc::new(frame)));
        let mut sim =
            iced_test::simulator::Simulator::with_size(Default::default(), app.window, app.view());
        if let Some(dir) = std::env::var_os("ADOCTRA_SEARCH_SNAPSHOT") {
            let _ = sim
                .snapshot(&Theme::Light)
                .unwrap()
                .matches_image(std::path::Path::new(&dir).join("search"))
                .unwrap();
        }
        sim.point_at(Point::new(32., 20.));
        sim.simulate(iced_test::simulator::click());
        sim.typewrite("Я");
        let messages: Vec<_> = sim.into_messages().collect();
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Document(Input::Find(Find::Query(_)))))
        );
        for msg in messages {
            let _ = app.update(msg);
        }
        assert_eq!(app.text, src);
    }

    #[test]
    fn narrow_search_bar_keeps_the_replacement_field_on_the_second_row() {
        appearance::apply(true);
        crate::i18n::Language::English.apply();
        let (mut app, _) = App::with_mode("Item 12\nitem 42".into(), true);
        let _ = app.update(Message::Resized(Size::new(520., 320.)));
        let (_, full) = app.preview_size();
        let _ = app.update(Message::Document(Input::Find(Find::Open)));
        assert_eq!(app.preview_size().1, full - 44);
        for op in [
            Find::OpenReplacement,
            Find::Case,
            Find::Whole,
            Find::Regex,
            Find::Query(r"item (\d+)".into()),
            Find::Replacement("ID $1".into()),
        ] {
            let _ = app.update(Message::Document(Input::Find(op)));
        }
        assert_eq!(app.preview_size().1, full - 88);
        let mut sim =
            iced_test::simulator::Simulator::with_size(Default::default(), app.window, app.view());
        if let Some(dir) = std::env::var_os("ADOCTRA_SEARCH_SNAPSHOT") {
            let _ = sim
                .snapshot(&appearance::theme())
                .unwrap()
                .matches_image(std::path::Path::new(&dir).join("narrow"))
                .unwrap();
        }
        sim.point_at(Point::new(30., 60.));
        sim.simulate(iced_test::simulator::click());
        sim.typewrite("X");
        assert!(
            sim.into_messages()
                .any(|m| matches!(m, Message::Document(Input::Find(Find::Replacement(_)))))
        );
        let _ = app.update(Message::Document(Input::Find(Find::ReplaceAll)));
        assert_eq!(app.text, "ID 12\nID 42");
        let _ = app.update(Message::Document(Input::Find(Find::Close)));
        assert_eq!(app.preview_size().1, full);
    }

    #[test]
    fn enter_reveals_only_the_new_source_offset_with_its_own_html() {
        let (mut app, _) = App::with_mode("Заголовок\nNext".into(), true);
        let ready = |app: &mut App| {
            let _ = app.update(Message::Parsed {
                revision: app.revision,
                analysis: Arc::new(analysis::analyze(&app.text)),
                ms: 0.,
            });
        };
        ready(&mut app);
        let (sender, commands) = std::sync::mpsc::channel();
        app.preview = Some(sender);
        let _ = app.update(Message::Document(Input::Insert("\n".into())));
        assert!(commands.try_recv().is_err());
        ready(&mut app);
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::Body {
                revision: 2,
                reveal: Some(1),
                ..
            })
        ));
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn document_widget_handles_keyboard_ime_and_stale_results() {
        let (mut app, _task) = App::with_mode("До".into(), true);
        let mut sim =
            iced_test::simulator::Simulator::with_size(Default::default(), app.window, app.view());
        sim.typewrite("Я");
        sim.simulate([iced::Event::InputMethod(
            iced::advanced::input_method::Event::Commit("文".into()),
        )]);
        for msg in sim.into_messages() {
            let _ = app.update(msg);
        }
        assert_eq!(app.text, "Я文До");
        let _ = app.update(Message::Parsed {
            revision: 1,
            analysis: Arc::new(analysis::analyze("До")),
            ms: 0.,
        });
        assert!(app.analysis.body.is_empty());
        let _ = app.update(Message::Parsed {
            revision: app.revision,
            analysis: Arc::new(analysis::analyze(&app.text)),
            ms: 0.,
        });
        assert!(app.analysis.body.contains("Я文До"));
    }

    #[test]
    fn every_tone_has_its_own_colour() {
        let tones = [
            Tone::Accent,
            Tone::Markup,
            Tone::Verbatim,
            Tone::Link,
            Tone::Comment,
            Tone::Muted,
        ];
        for (index, one) in tones.iter().enumerate() {
            for other in &tones[index + 1..] {
                assert_ne!(tone_color(*one), tone_color(*other));
            }
        }
    }
}
