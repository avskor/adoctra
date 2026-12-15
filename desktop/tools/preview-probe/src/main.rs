//! `preview-probe` — how the preview engine renders one document.
//!
//! The desktop editor shows adoctra's embedded HTML with a Rust engine
//! (Blitz) instead of a browser. This tool measures that engine on one
//! document, for the comparison with Chrome that `scripts/preview_probe.py`
//! makes over a corpus:
//!
//! ```text
//! preview-probe <input.adoc> <out-dir> [--width 1280] [--height 800] [--scale 1] [--html-only]
//! ```
//!
//! It writes `<out-dir>/<name>.html` — the page a preview shows: the
//! embedded HTML with `data-source-start`/`data-source-end` (byte offsets)
//! in `<body class="article">` under `adoctra.css` — renders it, writes
//! `<out-dir>/<name>.png` (the first viewport) and prints one JSON object:
//! the rectangle of every marked block in CSS pixels from the page's top
//! left, the content height and the time of each stage.
//!
//! One document per process: the engine may panic on markup it does not
//! support, and the caller counts that as the document's result.

#[path = "../../../blitz_layout.rs"]
mod blitz_layout;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use adoctra_html::HtmlBackend;
use anyrender::ImageRenderer as _;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, DocumentConfig, LocalName};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};

struct Args {
    input: PathBuf,
    out: PathBuf,
    width: u32,
    height: u32,
    scale: f32,
    html_only: bool,
}

fn main() -> std::process::ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("preview-probe: {message}");
            eprintln!(
                "usage: preview-probe <input.adoc> <out-dir> [--width N] [--height N] \
                 [--scale F] [--html-only]"
            );
            return std::process::ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(report) => {
            println!("{report}");
            std::process::ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("preview-probe: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut positional = Vec::new();
    let (mut width, mut height, mut scale, mut html_only) = (1280, 800, 1.0, false);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--width" => width = number(&value("--width")?)?,
            "--height" => height = number(&value("--height")?)?,
            "--scale" => scale = number(&value("--scale")?)?,
            "--html-only" => html_only = true,
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => positional.push(arg),
        }
    }
    let [input, out] = <[String; 2]>::try_from(positional)
        .map_err(|_| "expected an input file and an output directory".to_owned())?;
    if width == 0 || height == 0 || scale <= 0.0 {
        return Err("the viewport must not be empty".to_owned());
    }
    Ok(Args {
        input: input.into(),
        out: out.into(),
        width,
        height,
        scale,
        html_only,
    })
}

fn number<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("{text:?} is not a number"))
}

/// The page a preview shows for `source`: its embedded HTML, every block
/// marked with its byte range, under the reference stylesheet. The wrapper
/// is the browser editor's (`editor-core/src/preview.ts`).
pub fn preview_page(source: &str) -> String {
    let result = adoctra_core::parse(source);
    let root = adoctra_core::SourceId(0);
    let body = HtmlBackend::embedded()
        .with_source_positions(move |span| {
            (span.source_id == root).then_some((span.start, span.end))
        })
        .render(&result.document)
        .html;
    let style = adoctra_html::STYLESHEET.replace("</style", "<\\/style");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>{style}</style></head>\
         <body class=\"article\">{body}</body></html>"
    )
}

/// A marked block as the engine laid it out, in CSS pixels from the page's
/// top left.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockRect {
    pub start: usize,
    pub end: usize,
    pub tag: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The page laid out by the engine.
pub struct Rendered {
    document: HtmlDocument,
    width: u32,
    height: u32,
    scale: f32,
}

impl Rendered {
    /// Parse `page` and lay it out in a viewport of `width`×`height` CSS
    /// pixels at `scale` device pixels per CSS pixel.
    pub fn new(page: &str, width: u32, height: u32, scale: f32) -> Self {
        let physical = |css: u32| (css as f32 * scale).round() as u32;
        let viewport = Viewport::new(physical(width), physical(height), scale, ColorScheme::Light);
        // Chrome reads the original page. Only Blitz gets the editor's
        // layout workarounds, so differences from the reference stay visible.
        let page = page.replacen(
            "</head>",
            concat!(
                "<style>",
                include_str!("../../../assets/blitz.css"),
                "</style></head>"
            ),
            1,
        );
        let mut document = HtmlDocument::from_html(
            &page,
            DocumentConfig {
                viewport: Some(viewport),
                html_parser_provider: Some(Arc::new(HtmlProvider)),
                ..Default::default()
            },
        );
        blitz_layout::prepare(&mut document, &page);
        document.resolve(0.0);
        Self {
            document,
            width: physical(width),
            height: physical(height),
            scale,
        }
    }

    fn base(&self) -> &BaseDocument {
        &self.document
    }

    /// Replace the body's markup and lay the page out again (what the
    /// preview does on every edit).
    pub fn set_body(&mut self, body: &str) {
        let target = self
            .base()
            .query_selector("body")
            .ok()
            .flatten()
            .expect("the page has a body");
        self.document.mutate().set_inner_html(target, body);
        blitz_layout::prepare(&mut self.document, body);
        self.document.resolve(0.0);
    }

    /// The marked blocks in document order. The engine's rectangles are
    /// CSS pixels whatever the scale.
    pub fn blocks(&self) -> Vec<BlockRect> {
        let document = self.base();
        let scroll = document.viewport_scroll();
        let marked = document
            .query_selector_all("[data-source-start]")
            .unwrap_or_default();
        marked
            .into_iter()
            .filter_map(|id| {
                let element = document.get_node(id)?.element_data()?;
                let start = element
                    .attr(LocalName::from("data-source-start"))?
                    .parse()
                    .ok()?;
                let end = element
                    .attr(LocalName::from("data-source-end"))?
                    .parse()
                    .ok()?;
                let rect = blitz_layout::block_rect(document, id)?;
                Some(BlockRect {
                    start,
                    end,
                    tag: element.name.local.to_string(),
                    x: rect.x + scroll.x,
                    y: rect.y + scroll.y,
                    width: rect.width,
                    height: rect.height,
                })
            })
            .collect()
    }

    /// The height of the laid out page in CSS pixels: the root's box plus
    /// how far it scrolls.
    pub fn content_height(&self) -> f64 {
        let layout = self.base().root_element().final_layout();
        f64::from(layout.size.height + layout.scroll_height())
    }

    /// The first viewport as RGBA8 rows, with its size in device pixels.
    pub fn paint(&mut self) -> (Vec<u8>, u32, u32) {
        let (width, height, scale) = (self.width, self.height, f64::from(self.scale));
        let mut renderer = VelloCpuImageRenderer::new(width, height);
        let mut pixels = Vec::new();
        let document: &mut BaseDocument = &mut self.document;
        renderer.render_to_vec(
            |scene| paint_scene(scene, document, scale, width, height, 0, 0),
            &mut pixels,
        );
        (pixels, width, height)
    }
}

fn run(args: &Args) -> Result<String, String> {
    let source = std::fs::read_to_string(&args.input)
        .map_err(|error| format!("{}: {error}", args.input.display()))?;
    let name = args
        .input
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or("the input has no file name")?;
    std::fs::create_dir_all(&args.out)
        .map_err(|error| format!("{}: {error}", args.out.display()))?;

    let started = Instant::now();
    let page = preview_page(&source);
    let convert_ms = millis(started);
    let html = args.out.join(format!("{name}.html"));
    write(&html, page.as_bytes())?;
    if args.html_only {
        return Ok(format!(
            "{{\"html\":{},\"html_bytes\":{}}}",
            json_string(&html.to_string_lossy()),
            page.len()
        ));
    }

    let started = Instant::now();
    let mut rendered = Rendered::new(&page, args.width, args.height, args.scale);
    let layout_ms = millis(started);
    let blocks = rendered.blocks();
    let content_height = rendered.content_height();

    let started = Instant::now();
    let (pixels, width, height) = rendered.paint();
    let paint_ms = millis(started);
    // The steady state of scrolling: the document is laid out, only painted.
    let started = Instant::now();
    let _ = rendered.paint();
    let repaint_ms = millis(started);
    write_png(
        &args.out.join(format!("{name}.png")),
        &pixels,
        width,
        height,
    )?;

    // An edit: the same body set again on the laid out page.
    let body = page
        .split_once("<body class=\"article\">")
        .and_then(|(_, rest)| rest.rsplit_once("</body>"))
        .map_or("", |(body, _)| body);
    let started = Instant::now();
    rendered.set_body(body);
    let update_ms = millis(started);
    let stable = rendered.blocks() == blocks;

    let mut report = format!(
        "{{\"engine\":\"blitz\",\"html\":{},\"html_bytes\":{},\"width\":{},\"height\":{},\
         \"scale\":{},\"content_height\":{},\"update_keeps_layout\":{stable},\"ms\":{{\
         \"convert\":{convert_ms:.2},\"layout\":{layout_ms:.2},\"paint\":{paint_ms:.2},\
         \"repaint\":{repaint_ms:.2},\"update\":{update_ms:.2}}},\"blocks\":[",
        json_string(&html.to_string_lossy()),
        page.len(),
        args.width,
        args.height,
        args.scale,
        round(content_height),
    );
    for (index, block) in blocks.iter().enumerate() {
        if index > 0 {
            report.push(',');
        }
        report.push_str(&format!(
            "{{\"start\":{},\"end\":{},\"tag\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{}}}",
            block.start,
            block.end,
            json_string(&block.tag),
            round(block.x),
            round(block.y),
            round(block.width),
            round(block.height)
        ));
    }
    report.push_str("]}");
    Ok(report)
}

fn millis(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

/// One decimal, like the browser side of the comparison.
fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    adoctra_core::json::escape_into(text, &mut out);
    out
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()))
}

fn write_png(path: &Path, rgba: &[u8], width: u32, height: u32) -> Result<(), String> {
    let file =
        std::fs::File::create(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    writer
        .write_image_data(rgba)
        .map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_marks_blocks_with_byte_ranges_under_the_reference_stylesheet() {
        let page = preview_page("Привет\n\n== Раздел\n\ntext\n");
        assert!(page.starts_with("<!doctype html><html><head><meta charset=\"utf-8\"><style>"));
        assert!(page.contains("<body class=\"article\">"), "{page}");
        // «Привет» is 12 bytes: the ranges are bytes, not characters.
        assert!(
            page.contains("data-source-start=\"0\" data-source-end=\"12\""),
            "{page}"
        );
        assert!(page.ends_with("</body></html>"));
    }

    #[test]
    fn marked_blocks_are_laid_out_top_to_bottom_inside_the_viewport_width() {
        let page = preview_page("first\n\nsecond\n\n----\ncode\n----\n");
        let rendered = Rendered::new(&page, 800, 600, 1.0);
        let blocks = rendered.blocks();
        let starts: Vec<_> = blocks.iter().map(|block| block.start).collect();
        assert_eq!(starts, [0, 7, 15]);
        for pair in blocks.windows(2) {
            assert!(pair[0].y + pair[0].height <= pair[1].y, "{blocks:?}");
        }
        for block in &blocks {
            assert!(block.height > 0.0 && block.width > 0.0, "{block:?}");
            assert!(
                block.x >= 0.0 && block.x + block.width <= 800.0,
                "{block:?}"
            );
        }
        assert!(rendered.content_height() >= blocks[2].y + blocks[2].height);
    }

    #[test]
    fn the_scale_changes_device_pixels_and_keeps_css_geometry() {
        let page = preview_page("a paragraph\n\nanother one\n");
        let mut one = Rendered::new(&page, 400, 300, 1.0);
        let mut two = Rendered::new(&page, 400, 300, 2.0);
        assert_eq!(one.blocks(), two.blocks());
        let first = &one.blocks()[0];
        assert_eq!(first.x, 16.0);
        assert_eq!(first.x + first.width, 400.0 - 16.0);
        assert_eq!(one.content_height(), two.content_height());
        let (pixels, width, height) = one.paint();
        assert_eq!((width, height, pixels.len()), (400, 300, 400 * 300 * 4));
        let (pixels, width, height) = two.paint();
        assert_eq!((width, height, pixels.len()), (800, 600, 800 * 600 * 4));
        // Text was painted: the frame is not one colour.
        assert!(pixels.chunks(4).any(|pixel| pixel != &pixels[..4]));
    }

    #[test]
    fn setting_the_same_body_again_keeps_the_layout() {
        let source = "one\n\n* a\n* b\n\n|===\n|c\n|===\n";
        let page = preview_page(source);
        let mut rendered = Rendered::new(&page, 800, 600, 1.0);
        let before = rendered.blocks();
        assert!(before.len() >= 3, "{before:?}");
        let body = page
            .split_once("<body class=\"article\">")
            .and_then(|(_, rest)| rest.rsplit_once("</body>"))
            .unwrap()
            .0;
        rendered.set_body(body);
        assert_eq!(rendered.blocks(), before);
        rendered.set_body("<div class=\"paragraph\"><p data-source-start=\"0\" data-source-end=\"3\">new</p></div>");
        let after = rendered.blocks();
        assert_eq!(after.len(), 1, "{after:?}");
        assert_eq!((after[0].start, after[0].end), (0, 3));
    }

    #[test]
    fn arguments_name_the_input_the_output_and_the_viewport() {
        let args = parse_args(
            [
                "a.adoc", "out", "--width", "390", "--height", "844", "--scale", "2",
            ]
            .map(str::to_owned)
            .into_iter(),
        )
        .unwrap();
        assert_eq!(
            (
                args.input.to_str(),
                args.out.to_str(),
                args.width,
                args.height,
                args.scale
            ),
            (Some("a.adoc"), Some("out"), 390, 844, 2.0)
        );
        assert!(parse_args(["a.adoc".to_owned()].into_iter()).is_err());
        assert!(parse_args(["a", "b", "--bogus"].map(str::to_owned).into_iter()).is_err());
        assert!(parse_args(["a", "b", "--width", "0"].map(str::to_owned).into_iter()).is_err());
    }
}
