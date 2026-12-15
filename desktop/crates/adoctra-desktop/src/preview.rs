//! The preview: adoctra's HTML laid out and painted by Blitz on its own
//! thread.
//!
//! The document type of the engine cannot leave the thread it was made on,
//! and a layout of a large page takes longer than a frame, so the window
//! only sends [`Command`]s and receives finished [`Frame`]s. Commands that
//! arrive while the thread works are merged: only the last markup and the
//! last viewport are applied (the latest wins), scroll steps add up.

#[path = "../../../blitz_layout.rs"]
mod blitz_layout;

use crate::typography::TextStyle;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

use anyrender::ImageRenderer as _;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, DocumentConfig, LocalName, NodeId, Point};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::net::{NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};

/// CSS coordinates in the document (including the scroll of the displayed frame).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Location {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gesture {
    Click(Location),
    Select(Location, Location),
    Clear,
}

/// What the window asks of the preview.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Show this markup (the body of the page).
    Body {
        revision: u64,
        html: String,
        reveal: Option<usize>,
    },
    /// The preview's size in CSS pixels and the display's scale.
    Viewport {
        typography: TextStyle,
        dark: bool,
        width: u32,
        height: u32,
        scale: f32,
    },
    /// Scroll by this many CSS pixels (down is positive).
    ScrollBy(f32),
    /// Bring the block holding this byte of the source into view.
    Reveal(usize),
    /// Focus a source cell without changing the layout or the scroll position.
    Cell(Option<usize>),
    Gesture {
        layout: u64,
        gesture: Gesture,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub bytes: Arc<[u8]>,
    pub svg: bool,
    pub title: String,
    pub width: f32,
    pub height: f32,
}

/// A painted viewport.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// The revision of the markup shown.
    pub revision: u64,
    /// Identifies the layout independently of scrolling.
    pub layout: u64,
    pub scroll_top: f32,
    pub scale: f32,
    pub jump: Option<usize>,
    pub antora_page: Option<usize>,
    pub picture: Option<Picture>,
    pub selection: Option<String>,
    /// The size in device pixels.
    pub width: u32,
    pub height: u32,
    /// RGBA8 rows.
    pub pixels: Vec<u8>,
    /// The time the markup's layout took (0 for a frame that only scrolled).
    pub layout_ms: f64,
    pub paint_ms: f64,
}

/// Start the preview thread; `deliver` is called there with every frame and
/// returns `false` once nobody listens.
pub fn spawn(deliver: impl FnMut(Frame) -> bool + Send + 'static) -> Sender<Command> {
    let (commands, inbox) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("preview".to_owned())
        .spawn(move || run(&inbox, deliver))
        .expect("the preview thread starts");
    commands
}

fn run(inbox: &Receiver<Command>, mut deliver: impl FnMut(Frame) -> bool) {
    let mut preview = Preview::new(800, 600, 1.0);
    while let Ok(first) = inbox.recv() {
        let mut together = vec![first];
        together.extend(inbox.try_iter());
        if !deliver(preview.handle(together)) {
            break;
        }
    }
}

/// The commands that arrived together, merged.
#[derive(Debug, Default, PartialEq)]
struct Batch {
    body: Option<(u64, String)>,
    viewport: Option<(u32, u32, f32, bool, TextStyle)>,
    scroll: f32,
    cell: Option<Option<usize>>,
    reveal: Option<usize>,
    gesture: Option<(u64, Gesture)>,
}

impl Batch {
    fn add(&mut self, command: Command) {
        match command {
            Command::Body {
                revision,
                html,
                reveal,
            } => {
                self.body = Some((revision, html));
                self.cell = None;
                self.reveal = reveal;
            }
            Command::Viewport {
                typography,
                dark,
                width,
                height,
                scale,
            } => self.viewport = Some((width, height, scale, dark, typography)),
            Command::Gesture { layout, gesture } => self.gesture = Some((layout, gesture)),
            Command::Cell(at) => self.cell = Some(at),
            Command::ScrollBy(delta) => self.scroll += delta,
            // A reveal replaces the scrolling before it.
            Command::Reveal(byte) => {
                self.reveal = Some(byte);
                self.scroll = 0.0;
            }
        }
    }
}

/// The laid out page.
pub struct Preview {
    document: HtmlDocument,
    body: NodeId,
    antora_page: Option<usize>,
    cell: Option<NodeId>,
    renderer: VelloCpuImageRenderer,
    revision: u64,
    layout: u64,
    /// The viewport in CSS pixels and the scale.
    size: (u32, u32, f32),
    dark: bool,
    typography: TextStyle,
}

// Decode only embedded images. All file access happened in the scoped
// resource provider, never via a URL supplied by document markup.
struct EmbeddedImages;
impl NetProvider for EmbeddedImages {
    fn fetch(&self, _id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.as_str();
        if let Ok(data) = data_url::DataUrl::process(url)
            && data.mime_type().type_ == "image"
            && let Ok((bytes, _)) = data.decode_to_vec()
        {
            handler.bytes(url.to_owned(), bytes.into());
        } else {
            handler.error(url.to_owned(), "only embedded images are supported".into());
        }
    }
}

impl Preview {
    fn apply_typography(document: &mut HtmlDocument, typography: TextStyle) {
        let root = document.root_element().id;
        let mut dom = document.mutate();
        dom.set_style_property(root, "--adoctra-font", typography.face.css());
        dom.set_style_property(
            root,
            "--text-spacing",
            &(typography.spacing as f32 / 100.).to_string(),
        );
        // Normal paragraphs use 1.0625rem (17px with the default 16px root).
        dom.set_style_property(
            root,
            "font-size",
            &format!("{}px", typography.size as f32 / 1.0625),
        );
    }

    pub fn new(width: u32, height: u32, scale: f32) -> Self {
        let style = adoctra_html::STYLESHEET.replace("</style", "<\\/style");
        let blitz = include_str!("../../../assets/blitz.css");
        let page = format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><style>{style}\n{blitz}</style></head>\
             <body class=\"article\"></body></html>"
        );
        let (physical_width, physical_height) = physical(width, height, scale);
        let mut document = HtmlDocument::from_html(
            &page,
            DocumentConfig {
                font_ctx: Some(crate::typography::preview_fonts()),
                viewport: Some(Viewport::new(
                    physical_width,
                    physical_height,
                    scale,
                    ColorScheme::Light,
                )),
                html_parser_provider: Some(Arc::new(HtmlProvider)),
                net_provider: Some(Arc::new(EmbeddedImages)),
                ..Default::default()
            },
        );
        Self::apply_typography(&mut document, TextStyle::PREVIEW);
        document.resolve(0.0);
        let body = document
            .query_selector("body")
            .ok()
            .flatten()
            .expect("the page has a body");
        Self {
            document,
            body,
            cell: None,
            antora_page: None,
            renderer: VelloCpuImageRenderer::new(physical_width, physical_height),
            revision: 0,
            layout: 0,
            size: (width, height, scale),
            dark: false,
            typography: TextStyle::PREVIEW,
        }
    }

    fn base(&self) -> &BaseDocument {
        &self.document
    }

    /// The height of the page in CSS pixels.
    pub fn content_height(&self) -> f64 {
        let layout = self.base().root_element().final_layout();
        f64::from(layout.size.height + layout.scroll_height())
    }

    /// How far the page is scrolled, in CSS pixels.
    pub fn scroll_top(&self) -> f64 {
        self.base().viewport_scroll().y
    }

    fn scroll_to(&mut self, top: f64) {
        let limit = (self.content_height() - f64::from(self.size.1)).max(0.0);
        self.document.set_viewport_scroll(Point {
            x: 0.0,
            y: top.clamp(0.0, limit),
        });
    }

    /// The vertical extent of the marked block that holds `byte` (the last block
    /// starting at or before it), in CSS pixels from the page's top.
    fn block_bounds(&self, byte: usize) -> Option<(f64, f64)> {
        let document = self.base();
        let scroll = document.viewport_scroll().y;
        let name = LocalName::from("data-source-start");
        document
            .query_selector_all("[data-source-start]")
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| {
                let start: usize = document
                    .get_node(id)?
                    .element_data()?
                    .attr(name.clone())?
                    .parse()
                    .ok()?;
                (start <= byte).then_some((start, id))
            })
            .max_by_key(|(start, _)| *start)
            .and_then(|(_, id)| blitz_layout::block_rect(document, id))
            .map(|rect| (rect.y + scroll, rect.y + scroll + rect.height))
    }

    /// Toggle a disclosure or follow a same-document link. Otherwise go to the enclosing
    /// source block, including for broken links and external URLs.
    fn picture(&self, point: Location) -> Option<Picture> {
        let doc = self.base();
        let hit = doc.hit(point.x, point.y)?;
        let node = doc.get_node(hit.node_id)?;
        let el = node.element_data()?;
        if &*el.name.local != "img"
            || el
                .attr(LocalName::from("class"))
                .is_some_and(|s| s.split_whitespace().any(|c| c == "stem"))
        {
            return None;
        }
        let data = data_url::DataUrl::process(el.attr(LocalName::from("src"))?).ok()?;
        let mime = data.mime_type();
        if mime.type_ != "image" {
            return None;
        }
        let svg = mime.subtype == "svg+xml";
        let rect = doc.get_client_bounding_rect(hit.node_id)?;
        if rect.width <= 0. || rect.height <= 0. {
            return None;
        }
        Some(Picture {
            bytes: data.decode_to_vec().ok()?.0.into(),
            svg,
            title: el.attr(LocalName::from("alt")).unwrap_or_default().into(),
            width: rect.width as f32,
            height: rect.height as f32,
        })
    }

    fn click(&mut self, point: Location) -> Option<usize> {
        let doc = self.base();
        let hit = doc.hit(point.x, point.y)?;
        let mut node = doc.get_node(hit.node_id)?;
        let href = LocalName::from("href");
        loop {
            if let Some(page) = node
                .element_data()
                .filter(|el| &*el.name.local == "a")
                .and_then(|el| el.attr(href.clone()))
                .and_then(|s| s.strip_prefix("#adoctra-page-"))
                .and_then(|s| s.parse().ok())
            {
                self.antora_page = Some(page);
                return None;
            }
            if let Some(fragment) = node
                .element_data()
                .filter(|el| &*el.name.local == "a")
                .and_then(|el| el.attr(href.clone()))
                .and_then(|value| value.strip_prefix('#'))
                && let Some(target) = doc.get_fragment_target(fragment)
            {
                let source = self.source_of(target);
                let mut anchor = doc.get_node(target)?;
                // Empty inline anchors may not have their own layout box.
                loop {
                    if let Some(rect) = doc.get_client_bounding_rect(anchor.id)
                        && rect.height > 0.
                    {
                        self.scroll_to(self.scroll_top() + rect.y - 12.);
                        break;
                    }
                    let Some(parent) = anchor.parent_node() else {
                        break;
                    };
                    anchor = parent;
                }
                return source;
            }
            if node
                .element_data()
                .is_some_and(|el| &*el.name.local == "summary")
                && let Some(parent) = node.parent_node()
                && parent
                    .element_data()
                    .is_some_and(|el| &*el.name.local == "details")
            {
                let id = parent.id;
                let top = self.scroll_top();
                self.document.toggle_details_open(id);
                self.document.resolve(0.);
                self.layout += 1;
                self.scroll_to(top);
                return None;
            }
            let Some(parent) = node.parent_node() else {
                break;
            };
            node = parent;
        }
        self.source_of(hit.node_id)
    }

    fn source_of(&self, id: NodeId) -> Option<usize> {
        let mut node = self.base().get_node(id)?;
        let name = LocalName::from("data-source-start");
        loop {
            if let Some(start) = node.element_data().and_then(|el| el.attr(name.clone())) {
                return start.parse().ok();
            }
            if node
                .element_data()
                .is_some_and(|el| &*el.name.local == "caption")
            {
                node = node.forward(1)?;
            } else {
                node = node.parent_node()?;
            }
        }
    }

    fn interact(&mut self, gesture: Gesture) -> Option<usize> {
        match gesture {
            Gesture::Select(a, b) => {
                let (anchor, start) = self.base().find_text_position(a.x, a.y)?;
                let (focus, end) = self.base().find_text_position(b.x, b.y)?;
                self.document.set_text_selection(anchor, start, focus, end);
                None
            }
            Gesture::Click(point) => {
                self.document.clear_text_selection();
                self.click(point)
            }
            Gesture::Clear => {
                self.document.clear_text_selection();
                None
            }
        }
    }

    /// Apply `commands` as one batch and paint the viewport.
    pub fn handle(&mut self, commands: impl IntoIterator<Item = Command>) -> Frame {
        let mut batch = Batch::default();
        for command in commands {
            batch.add(command);
        }
        self.apply(batch)
    }

    /// Apply the merged commands and paint the viewport.
    fn apply(&mut self, batch: Batch) -> Frame {
        if let Some((width, height, scale, dark, typography)) = batch.viewport
            && ((width, height, scale) != self.size
                || dark != self.dark
                || typography != self.typography)
            && width > 0
            && height > 0
        {
            self.layout += 1;
            self.document.clear_text_selection();
            if typography != self.typography {
                Self::apply_typography(&mut self.document, typography);
                self.typography = typography;
            }
            self.dark = dark;
            self.size = (width, height, scale);
            let (physical_width, physical_height) = physical(width, height, scale);
            self.document.set_viewport(Viewport::new(
                physical_width,
                physical_height,
                scale,
                if dark {
                    ColorScheme::Dark
                } else {
                    ColorScheme::Light
                },
            ));
            self.renderer.resize(physical_width, physical_height);
            self.document.resolve(0.0);
        }
        let mut layout_ms = 0.0;
        if let Some((revision, html)) = batch.body {
            let started = Instant::now();
            let top = self.scroll_top();
            self.layout += 1;
            self.cell = None;
            self.document.clear_text_selection();
            self.document.mutate().set_inner_html(self.body, &html);
            blitz_layout::prepare(&mut self.document, &html);
            self.document.resolve(0.0);
            self.scroll_to(top);
            self.revision = revision;
            layout_ms = started.elapsed().as_secs_f64() * 1000.0;
        }
        if let Some(cell) = batch.cell {
            self.cell = cell.and_then(|byte| {
                self.base()
                    .query_selector(&format!(
                        "td[data-source-start='{byte}'], th[data-source-start='{byte}']"
                    ))
                    .ok()
                    .flatten()
            });
        }
        // Keep the viewport anchored while editing an already visible block,
        // including paragraphs taller than the viewport.
        if let Some((top, bottom)) = batch.reveal.and_then(|byte| self.block_bounds(byte)) {
            let start = self.scroll_top();
            if bottom <= start || top >= start + f64::from(self.size.1) {
                self.scroll_to(top - 12.);
            }
        }
        if batch.scroll != 0.0 {
            self.scroll_to(self.scroll_top() + f64::from(batch.scroll));
        }
        let mut picture = None;
        let jump = batch
            .gesture
            .filter(|(layout, _)| *layout == self.layout)
            .and_then(|(_, gesture)| {
                if let Gesture::Click(point) = gesture
                    && let Some(image) = self.picture(point)
                {
                    self.document.clear_text_selection();
                    picture = Some(image);
                    return None;
                }
                self.interact(gesture)
            });
        let started = Instant::now();
        let (width, height) = physical(self.size.0, self.size.1, self.size.2);
        let scale = f64::from(self.size.2);
        let mut pixels = Vec::new();
        let cell = self
            .cell
            .and_then(|id| self.base().get_client_bounding_rect(id));
        let document: &mut BaseDocument = &mut self.document;
        self.renderer.render_to_vec(
            |scene| {
                use anyrender::PaintScene;
                use peniko::{
                    Color, Fill,
                    kurbo::{Affine, Rect, Stroke},
                };
                paint_scene(scene, document, scale, width, height, 0, 0);
                if let Some(r) = cell
                    && r.width > 2.
                    && r.height > 2.
                {
                    let rect =
                        Rect::new(r.x + 1., r.y + 1., r.x + r.width - 1., r.y + r.height - 1.);
                    let transform = Affine::scale(scale);
                    scene.fill(
                        Fill::NonZero,
                        transform,
                        Color::from_rgba8(62, 142, 255, 36),
                        None,
                        &rect,
                        Default::default(),
                    );
                    scene.stroke(
                        &Stroke::new(1.5),
                        transform,
                        Color::from_rgb8(54, 132, 238),
                        None,
                        &rect,
                        Default::default(),
                    );
                }
            },
            &mut pixels,
        );
        Frame {
            revision: self.revision,
            layout: self.layout,
            scroll_top: self.scroll_top() as f32,
            scale: self.size.2,
            jump,
            antora_page: self.antora_page.take(),
            picture,
            selection: self.base().get_selected_text(),
            width,
            height,
            pixels,
            layout_ms,
            paint_ms: started.elapsed().as_secs_f64() * 1000.0,
        }
    }
}

fn physical(width: u32, height: u32, scale: f32) -> (u32, u32) {
    let size = |css: u32| ((css as f32 * scale).round() as u32).max(1);
    (size(width), size(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_image_is_painted_from_the_document_imagesdir() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.adoc");
        std::fs::write(&path, "").unwrap();
        std::fs::create_dir(dir.path().join("img")).unwrap();
        let file = std::fs::File::create(dir.path().join("img/red.png")).unwrap();
        let mut png = png::Encoder::new(file, 24, 24);
        png.set_color(png::ColorType::Rgb);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(&[255u8, 0, 0].repeat(24 * 24))
            .unwrap();
        let image = dir.path().join("img/red.png");
        let chapter = dir.path().join("chapters/page.adoc");
        std::fs::create_dir(chapter.parent().unwrap()).unwrap();
        std::fs::write(&chapter, "").unwrap();
        let absolute = adoctra_core::posixify_path(image.to_str().unwrap());
        for (doc, target, imagesdir, picked) in [
            (Some(path.as_path()), "red.png", Some("img"), false),
            (Some(chapter.as_path()), "../img/red.png", None, true),
            (Some(chapter.as_path()), "red.png", Some("../img"), true),
            (None, absolute.as_str(), None, true),
            (Some(chapter.as_path()), absolute.as_str(), None, true),
        ] {
            let mut selected = crate::resources::Images::default();
            if picked {
                selected.remember(doc, imagesdir, target, &image).unwrap();
            }
            let header = imagesdir
                .map(|dir| format!(":imagesdir: {dir}\n\n"))
                .unwrap_or_default();
            let src = format!("{header}image::{target}[Test]");
            let a = crate::analysis::analyze_preview(&src, doc, Default::default(), selected);
            assert!(a.marks.is_empty(), "{src}: {:?}", a.marks);
            assert!(a.body.contains("data:image/png;base64,"), "{}", a.body);
            let mut preview = Preview::new(500, 300, 1.);
            let frame = show(&mut preview, a.body);
            let id = preview.base().query_selector("img").unwrap().unwrap();
            let rect = preview.base().get_client_bounding_rect(id).unwrap();
            let clicked = preview.handle([Command::Gesture {
                layout: frame.layout,
                gesture: Gesture::Click(Location {
                    x: (rect.x + 10.) as f32,
                    y: (rect.y + 10.) as f32,
                }),
            }]);
            assert_eq!(clicked.jump, None);
            assert_eq!(
                clicked.picture.unwrap().bytes.as_ref(),
                std::fs::read(&image).unwrap()
            );
            assert!(
                frame
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| p[0] > 240 && p[1] < 20 && p[2] < 20)
                    .count()
                    > 300
            );
        }
    }

    #[test]
    fn preview_assets_css_is_local_watched_and_removed_on_reset() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        std::fs::write(&main, "").unwrap();
        std::fs::create_dir(dir.path().join("styles")).unwrap();
        let path = dir.path().join("styles/theme.css");
        std::fs::write(&path, "p { background-color: #00ff00 !important; }").unwrap();
        let src = "= Test\n:stylesdir: styles\n:stylesheet: theme.css\n\nParagraph";
        let a = crate::analysis::analyze_file(src, Some(&main), Default::default());
        assert!(
            a.dependencies
                .contains_key(&adoctra_host::canonicalize(&path).unwrap()),
            "{:?}",
            a.marks
        );
        let mut p = Preview::new(500, 300, 1.);
        let green = |frame: &Frame| {
            frame
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[..3] == [0, 255, 0])
                .count()
        };
        let frame = show(&mut p, a.body);
        assert!(green(&frame) > 1000);
        let plain = crate::analysis::analyze("Paragraph");
        assert_eq!(green(&show(&mut p, plain.body)), 0);
        let bad = crate::analysis::analyze_file(
            ":stylesheet: ../theme.css\n\nText",
            Some(&main),
            Default::default(),
        );
        assert!(bad.marks.iter().any(|m| m.message.contains("CSS")));
    }

    fn body(paragraphs: usize) -> String {
        (0..paragraphs)
            .map(|index| {
                format!(
                    "<div class=\"paragraph\"><p data-source-start=\"{}\" data-source-end=\"{}\">\
                     paragraph {index}</p></div>",
                    index * 20,
                    index * 20 + 11
                )
            })
            .collect()
    }

    fn show(preview: &mut Preview, html: String) -> Frame {
        let mut batch = Batch::default();
        batch.add(Command::Body {
            reveal: None,
            revision: 1,
            html,
        });
        preview.apply(batch)
    }

    #[test]
    fn compact_preview_insets_content_and_spaces_list_items() {
        let mut p = Preview::new(740, 600, 1.);
        show(
            &mut p,
            crate::analysis::analyze("= Title\n\n. First\n. Second\n\n* One\n* Two").body,
        );
        let rect = |selector: &str| {
            let id = p.base().query_selector(selector).unwrap().unwrap();
            p.base().get_client_bounding_rect(id).unwrap()
        };
        let title = rect("h1");
        assert!((title.x - 16.).abs() < 1.);
        assert!((title.y - 14.).abs() < 1., "{title:?}");
        assert!((title.width - 708.).abs() < 1.);
        for list in ["ol", "ul"] {
            let first = rect(&format!("{list} > li"));
            let second = rect(&format!("{list} > li + li"));
            let step = second.y - first.y;
            assert!((step - 28.).abs() < 1.1, "{list}: {step}");
        }
    }

    #[test]
    fn preview_typography_reflows_without_replacing_the_document() {
        let mut p = Preview::new(480, 320, 1.);
        let first = show(&mut p, body(40));
        let height = p.content_height();
        let change = |typography| Command::Viewport {
            width: 480,
            height: 320,
            scale: 1.,
            dark: false,
            typography,
        };
        let second = p.handle([change(TextStyle {
            spacing: 200,
            ..TextStyle::PREVIEW
        })]);
        assert!(p.content_height() > height);
        assert_eq!(second.revision, first.revision);
        let larger = p.content_height();
        p.handle([change(TextStyle {
            size: 24,
            spacing: 200,
            ..TextStyle::PREVIEW
        })]);
        assert!(p.content_height() > larger);
        let mono = p.handle([change(TextStyle {
            face: crate::typography::Face::Mono,
            ..TextStyle::PREVIEW
        })]);
        assert!(first.pixels != mono.pixels);
        let reset = p.handle([change(TextStyle::PREVIEW)]);
        assert_eq!(p.content_height(), height);
        assert!(reset.pixels == first.pixels);
    }

    #[test]
    fn table_cell_focus_and_click_use_the_same_source_offsets() {
        let src = "|===\n|Имя  |Цена\n\n|А\\|Б |123\n|===";
        let a = crate::analysis::analyze(src);
        let mut p = Preview::new(520, 360, 1.);
        let first = show(&mut p, a.body.clone());
        let mut d = crate::document::Document::new(src);
        for s in ["|Имя", "|Цена", "|А", "|123"] {
            let byte = src.find(s).unwrap();
            d.update(
                crate::document::Input::SelectMatch(byte + 1..byte + 1),
                src,
                &a,
            );
            let cell = d.active_cell(src, &a);
            assert_eq!(cell, Some(byte));
            let focused = p.handle([Command::Cell(cell)]);
            let id = p.cell.unwrap_or_else(|| panic!("{byte}: {}", a.body));
            let r = p.base().get_client_bounding_rect(id).unwrap();
            assert!(focused.pixels != first.pixels);
            assert_eq!(
                p.click(Location {
                    x: (r.x + r.width / 2.) as f32,
                    y: (r.y + r.height / 2.) as f32
                }),
                cell
            );
        }
        assert!(p.handle([Command::Cell(None)]).pixels == first.pixels);
    }

    #[test]
    fn switching_scheme_repaints_without_replacing_the_body() {
        let mut p = Preview::new(480, 300, 1.);
        let first = show(
            &mut p,
            crate::analysis::analyze("= Heading\n\nText latexmath:[x^2 + y^2]").body,
        );
        let viewport = |dark| Command::Viewport {
            typography: TextStyle::PREVIEW,
            width: 480,
            height: 300,
            scale: 1.,
            dark,
        };
        let night = p.handle([viewport(true)]);
        assert_eq!(night.revision, first.revision);
        assert!(
            night
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[0] > 225 && px[1] > 140 && px[2] < 160),
            "peach heading"
        );
        assert!(
            night
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| **px == [30, 30, 46, 255])
                .count()
                > 480 * 50,
            "dark background"
        );
        let id = p.base().query_selector("img.stem").unwrap().unwrap();
        let rect = p.base().get_client_bounding_rect(id).unwrap();
        let mut ink = 0;
        let mut paper = 0;
        for y in rect.y as usize..(rect.y + rect.height) as usize {
            for x in rect.x as usize..(rect.x + rect.width) as usize {
                let red = night.pixels[4 * (480 * y + x)];
                ink += usize::from(red < 25);
                paper += usize::from(red > 180);
            }
        }
        assert!(ink > 5 && paper > 50, "formula contrast: {ink}, {paper}");
        let day = p.handle([viewport(false)]);
        assert_eq!(day.pixels, first.pixels);
    }

    #[test]
    fn caption_is_visible_and_links_to_its_table() {
        let src = "Before.\n\n.Data\n|===\n|One |Two\n|===";
        let mut p = Preview::new(390, 600, 1.);
        show(&mut p, crate::analysis::analyze(src).body);
        let id = p.base().query_selector("caption").unwrap().unwrap();
        let rect = p.base().get_client_bounding_rect(id).unwrap();
        assert!(rect.height > 0.);
        let start = p
            .click(Location {
                x: rect.x as f32 + 8.,
                y: (rect.y + rect.height / 2.) as f32,
            })
            .unwrap();
        assert!(start >= src.find(".Data").unwrap() && start <= src.find("|===").unwrap());
        let (top, bottom) = p.block_bounds(start).unwrap();
        assert_eq!(top, rect.y);
        assert!(bottom > rect.y + rect.height);
    }

    #[test]
    fn horizontal_terms_share_a_cell_and_resize_with_their_definition() {
        let src = "[horizontal,labelwidth=30]\nFirst term::\nSecond term:: A description long enough to wrap on a narrow panel.";
        let mut p = Preview::new(1200, 600, 1.);
        show(&mut p, crate::analysis::analyze(src).body);
        for width in [1200, 320, 1200] {
            p.handle([Command::Viewport {
                typography: TextStyle::PREVIEW,
                dark: false,
                width,
                height: 600,
                scale: 1.,
            }]);
            let rect = |selector| {
                let id = p.base().query_selector(selector).unwrap().unwrap();
                p.base().get_client_bounding_rect(id).unwrap()
            };
            let list = rect("dl.hdlist");
            let first = rect("dt");
            let second = rect("dt + dt");
            let description = rect("dd");
            assert!(list.width <= f64::from(width) + 1.);
            assert!(first.height > 0. && second.height > 0.);
            assert!(second.y >= first.y + first.height - 1.);
            assert!((description.x - list.x - list.width * 0.3).abs() < 1.);
            assert_eq!(description.y, first.y);
        }
    }

    #[test]
    fn offline_media_reserve_space_for_declared_height_and_controls() {
        let mut p = Preview::new(390, 600, 1.);
        show(
            &mut p,
            crate::analysis::analyze("image::offline.png[Missing,300,200]\n\naudio::offline.ogg[]")
                .body,
        );
        for (selector, height) in [("img", 200.), ("audio", 54.)] {
            let id = p.base().query_selector(selector).unwrap().unwrap();
            let rect = p.base().get_client_bounding_rect(id).unwrap();
            assert_eq!(rect.height, height);
        }
    }

    #[test]
    fn quote_and_attribution_survive_body_replacement_and_reflow() {
        let src = "[quote,Автор,Книга]\n____\nНачало цитаты.\n\nВторой абзац с *выделением*.\n____\n\nДалее.";
        let mut p = Preview::new(700, 600, 1.);
        show(&mut p, body(1));
        show(&mut p, crate::analysis::analyze(src).body);
        for (width, scale) in [(700, 1.), (320, 2.)] {
            p.handle([Command::Viewport {
                typography: TextStyle::PREVIEW,
                dark: false,
                width,
                height: 600,
                scale,
            }]);
            let rect = |selector| {
                let id = p.base().query_selector(selector).unwrap().unwrap();
                p.base().get_client_bounding_rect(id).unwrap()
            };
            let quote = rect("figure.quoteblock");
            let first = rect("blockquote p");
            let attribution = rect("figcaption");
            assert!(first.width > 0. && first.height > 0.);
            assert!(quote.x + quote.width <= width as f64 + 1.);
            assert!(attribution.height > 0. && attribution.y >= first.y + first.height);
            assert!(rect("figure + p").y >= quote.y + quote.height);
            assert!(
                p.block_bounds(src.find("Начало").unwrap())
                    .is_some_and(|(a, b)| b > a)
            );
        }
    }

    #[test]
    fn admonition_reserves_room_for_label_and_wraps_content() {
        for width in [390, 1280] {
            let mut p = Preview::new(width, 600, 1.);
            let src = "NOTE: Текст примечания.\n\nWARNING: Предупреждение.\n\nIMPORTANT: Важное сообщение.";
            show(&mut p, crate::analysis::analyze(src).body);
            let labels = p.base().query_selector_all(".admonition-title").unwrap();
            assert_eq!(labels.len(), 3);
            for (i, id) in labels.into_iter().enumerate() {
                let rect = p.base().get_client_bounding_rect(id).unwrap();
                assert!(rect.width >= 79. && rect.width < 160., "{}", rect.width);
                if i == 0 {
                    assert!((rect.width - 80.).abs() < 1.);
                }
            }
            for id in p.base().query_selector_all(".admonition-content").unwrap() {
                let rect = p.base().get_client_bounding_rect(id).unwrap();
                assert!(rect.width > width as f64 * 0.55 && rect.height > 0.);
                assert!((rect.x + rect.width + 16. - width as f64).abs() < 1.);
            }
        }
    }

    #[test]
    fn long_admonition_caption_cannot_push_text_off_a_narrow_page() {
        let mut p = Preview::new(330, 540, 1.);
        let src = "[NOTE,caption=\"Уточнение к настройкам проекта и его каталогам\"]\n====\nТекст примечания.\n====";
        show(&mut p, crate::analysis::analyze(src).body);
        let id = p
            .base()
            .query_selector(".admonition-content p")
            .unwrap()
            .unwrap();
        let rect = p.base().get_client_bounding_rect(id).unwrap();
        assert!(rect.width > 160. && rect.x + rect.width <= 331.);
    }

    #[test]
    fn clicking_a_summary_toggles_the_example_without_moving_the_caret() {
        let mut p = Preview::new(390, 400, 1.);
        let src = ".Текст *примера*\n[%collapsible]\n====\nПодробности.\n====\n\nДалее.";
        let mut frame = show(&mut p, crate::analysis::analyze(src).body);
        let height = |p: &Preview| {
            let id = p.base().query_selector("details p").unwrap().unwrap();
            p.base().get_client_bounding_rect(id).unwrap().height
        };
        assert_eq!(height(&p), 0.);
        for open in [true, false] {
            let id = p.base().query_selector("summary strong").unwrap().unwrap();
            let rect = p.base().get_client_bounding_rect(id).unwrap();
            let click = Gesture::Click(Location {
                x: (rect.x + rect.width / 2.) as f32,
                y: (rect.y + rect.height / 2.) as f32,
            });
            let next = p.handle([Command::Gesture {
                layout: frame.layout,
                gesture: click,
            }]);
            assert_eq!(next.jump, None);
            assert!(next.layout > frame.layout);
            assert_eq!(height(&p) > 0., open);
            frame = next;
        }
    }

    #[test]
    fn commands_that_arrive_together_are_merged() {
        let mut batch = Batch::default();
        for command in [
            Command::Body {
                reveal: None,
                revision: 1,
                html: "a".to_owned(),
            },
            Command::ScrollBy(10.0),
            Command::Viewport {
                typography: TextStyle::PREVIEW,
                dark: false,
                width: 10,
                height: 10,
                scale: 1.0,
            },
            Command::Body {
                reveal: None,
                revision: 2,
                html: "b".to_owned(),
            },
            Command::ScrollBy(5.0),
            Command::Viewport {
                typography: TextStyle::PREVIEW,
                dark: false,
                width: 20,
                height: 30,
                scale: 2.0,
            },
        ] {
            batch.add(command);
        }
        assert_eq!(
            batch,
            Batch {
                body: Some((2, "b".to_owned())),
                viewport: Some((20, 30, 2.0, false, TextStyle::PREVIEW)),
                scroll: 15.0,
                cell: None,
                gesture: None,
                reveal: None,
            }
        );
        batch.add(Command::Reveal(7));
        batch.add(Command::ScrollBy(3.0));
        assert_eq!((batch.reveal, batch.scroll), (Some(7), 3.0));
    }

    #[test]
    fn a_frame_is_the_viewport_in_device_pixels_with_the_markup_painted() {
        let mut preview = Preview::new(300, 200, 2.0);
        let empty = preview.apply(Batch::default());
        assert_eq!((empty.width, empty.height, empty.revision), (600, 400, 0));
        assert_eq!(empty.pixels.len(), 600 * 400 * 4);
        let frame = show(&mut preview, body(2));
        assert_eq!(
            (frame.revision, frame.pixels.len()),
            (1, empty.pixels.len())
        );
        assert_ne!(frame.pixels, empty.pixels);
    }

    #[test]
    fn scrolling_stays_inside_the_page_and_survives_new_markup() {
        let mut preview = Preview::new(300, 200, 1.0);
        show(&mut preview, body(40));
        let limit = preview.content_height() - 200.0;
        assert!(limit > 500.0, "{limit}");

        let mut batch = Batch::default();
        batch.add(Command::ScrollBy(150.0));
        let scrolled = preview.apply(batch);
        assert_eq!(preview.scroll_top(), 150.0);
        // The same markup again: the reader stays where they were.
        let again = show(&mut preview, body(40));
        assert_eq!(preview.scroll_top(), 150.0);
        assert_eq!(again.pixels, scrolled.pixels);

        let mut batch = Batch::default();
        batch.add(Command::ScrollBy(1.0e6));
        preview.apply(batch);
        assert_eq!(preview.scroll_top(), limit);
        let mut batch = Batch::default();
        batch.add(Command::ScrollBy(-1.0e7));
        preview.apply(batch);
        assert_eq!(preview.scroll_top(), 0.0);
        // A shorter page pulls the scroll position back.
        let mut batch = Batch::default();
        batch.add(Command::ScrollBy(400.0));
        preview.apply(batch);
        show(&mut preview, body(1));
        assert_eq!(preview.scroll_top(), 0.0);
    }

    #[test]
    fn revealing_a_visible_block_never_scrolls_after_a_line_break() {
        let mut preview = Preview::new(300, 200, 1.);
        show(&mut preview, body(40));
        let (top, bottom) = preview.block_bounds(100).unwrap();
        for start in [top - 60., (top + bottom) / 2.] {
            preview.scroll_to(start);
            let before = preview.scroll_top();
            preview.handle([Command::Body {
                revision: 2,
                html: body(41),
                reveal: Some(100),
            }]);
            assert_eq!(preview.scroll_top(), before);
        }
    }

    #[test]
    fn revealing_a_source_offset_brings_its_block_to_the_top() {
        let mut preview = Preview::new(300, 200, 1.0);
        show(&mut preview, body(40));
        // Byte 407 is inside the block that starts at 400.
        let top = preview.block_bounds(407).unwrap().0;
        assert_eq!(Some(top), preview.block_bounds(400).map(|p| p.0));
        assert!(top > preview.block_bounds(380).unwrap().0);
        let mut batch = Batch::default();
        batch.add(Command::Reveal(407));
        preview.apply(batch);
        assert_eq!(preview.scroll_top(), top - 12.0);
        // The block's place in the page does not depend on the scrolling.
        assert_eq!(preview.block_bounds(407).map(|p| p.0), Some(top));
    }

    #[test]
    fn internal_link_scrolls_to_the_target_and_returns_its_source_position() {
        let mut p = Preview::new(340, 180, 2.);
        let src = format!(
            "См. <<target,раздел>>.\n\n{}[[target]]\n== Цель\n\n{}",
            "Текст.\n\n".repeat(25),
            "Далее.\n\n".repeat(15)
        );
        let frame = show(&mut p, crate::analysis::analyze(&src).body);
        let link = p.base().query_selector("a").unwrap().unwrap();
        let rect = p.base().get_client_bounding_rect(link).unwrap();
        let click = Gesture::Click(Location {
            x: (rect.x + rect.width / 2.) as f32,
            y: (rect.y + rect.height / 2.) as f32,
        });
        let next = p.handle([Command::Gesture {
            layout: frame.layout,
            gesture: click,
        }]);
        assert_eq!(next.jump, src.find("== Цель"));
        assert!(next.scroll_top > 180.);
        let target = p.base().get_fragment_target("target").unwrap();
        assert!((p.base().get_client_bounding_rect(target).unwrap().y - 12.).abs() < 1.);
    }

    #[test]
    fn click_and_selection_use_the_displayed_layout_at_any_scale() {
        for scale in [1., 2.] {
            let mut p = Preview::new(340, 160, scale);
            let mut html = body(25);
            html.push_str("<section data-source-start='712'><p id='target' data-source-start='721'>Привет <strong>мир</strong></p></section>");
            show(&mut p, html);
            let frame = p.handle([Command::Reveal(721)]);
            assert!(frame.scroll_top > 0.);
            let id = p.base().query_selector("#target").unwrap().unwrap();
            let rect = p.base().get_client_bounding_rect(id).unwrap();
            let point = |dx| Location {
                x: rect.x as f32 + dx,
                y: rect.y as f32 + frame.scroll_top + rect.height as f32 / 2.,
            };
            let command = |gesture| Command::Gesture {
                layout: frame.layout,
                gesture,
            };
            let click = command(Gesture::Click(point(8.)));
            assert_eq!(p.handle([click.clone()]).jump, Some(721));
            let selected = p.handle([command(Gesture::Select(point(1.), point(180.)))]);
            assert_eq!(selected.selection.as_deref(), Some("Привет мир"));
            assert_ne!(selected.pixels, frame.pixels);
            assert!(p.handle([command(Gesture::Clear)]).selection.is_none());
            let next = p.handle([
                click,
                Command::Body {
                    revision: 2,
                    html: body(2),
                    reveal: None,
                },
            ]);
            assert!(next.jump.is_none());
        }
    }

    #[test]
    fn a_new_viewport_lays_the_page_out_again() {
        let mut preview = Preview::new(600, 200, 1.0);
        show(&mut preview, format!("<p>{}</p>", "word ".repeat(200)));
        let wide = preview.content_height();
        let mut batch = Batch::default();
        batch.add(Command::Viewport {
            typography: TextStyle::PREVIEW,
            dark: false,
            width: 200,
            height: 200,
            scale: 1.0,
        });
        let frame = preview.apply(batch);
        assert_eq!((frame.width, frame.height), (200, 200));
        assert!(preview.content_height() > wide, "{wide}");
    }

    #[test]
    fn the_thread_answers_every_batch_with_a_frame_and_stops_with_its_listener() {
        let (frames, received) = std::sync::mpsc::channel();
        let commands = spawn(move |frame| frames.send(frame).is_ok());
        commands
            .send(Command::Viewport {
                typography: TextStyle::PREVIEW,
                dark: false,
                width: 120,
                height: 80,
                scale: 1.0,
            })
            .unwrap();
        commands
            .send(Command::Body {
                reveal: None,
                revision: 7,
                html: body(1),
            })
            .unwrap();
        let wait = std::time::Duration::from_secs(30);
        let mut frame = received.recv_timeout(wait).unwrap();
        // The two commands may have been taken as one batch or as two.
        if frame.revision != 7 {
            frame = received.recv_timeout(wait).unwrap();
        }
        assert_eq!((frame.revision, frame.width, frame.height), (7, 120, 80));
        drop(received);
        // The next frame finds no listener and the thread ends.
        commands.send(Command::ScrollBy(1.0)).unwrap();
        let ended = (0..300).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            commands.send(Command::ScrollBy(0.0)).is_err()
        });
        assert!(ended);
    }
}
