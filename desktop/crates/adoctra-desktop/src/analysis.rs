//! What the window draws from one parse: colours, diagnostics, block labels
//! and the preview's HTML.
//!
//! Nothing here knows the GUI. The parser works in bytes; an editor widget
//! addresses text by line and character column, so every range is converted
//! through a [`LineIndex`] and a range over several lines is cut at the line
//! ends.

pub mod anchors;
pub mod book;
mod formulas;
pub mod links;
pub mod styles;
use adoctra_core::editor_view::{EditorView, ViewBlock};
use adoctra_core::{Severity, SourceId, Span, TokenKind};
use adoctra_html::HtmlBackend;
use unicode_segmentation::UnicodeSegmentation;

/// The colour group of a token, after the browser editor's theme
/// (`editor-core/src/theme.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Headings and block titles.
    Accent,
    /// Markup that is not text: attribute lists, macros, list markers.
    Markup,
    /// Verbatim text.
    Verbatim,
    /// Links and cross references.
    Link,
    /// Comments and lines a conditional left out.
    Comment,
    /// Delimiter lines and breaks.
    Muted,
}

/// The colour group of `kind`, or `None` for text in the default colour
/// (strong and emphasis change the font, which this widget cannot show).
pub fn tone(kind: TokenKind) -> Option<Tone> {
    Some(match kind.as_str() {
        "heading" | "block-title" => Tone::Accent,
        "monospace" | "listing-text" | "literal-text" | "pass-text" | "stem-text" => Tone::Verbatim,
        "link" | "xref" => Tone::Link,
        "comment" | "inactive" => Tone::Comment,
        "block-attribute-list"
        | "anchor"
        | "attribute-entry"
        | "attribute-ref"
        | "block-macro"
        | "inline-macro"
        | "include-directive"
        | "conditional-directive"
        | "list-marker"
        | "callout"
        | "cell-separator"
        | "admonition-label" => Tone::Markup,
        "listing-delimiter" | "literal-delimiter" | "pass-delimiter" | "stem-delimiter"
        | "example-delimiter" | "quote-delimiter" | "sidebar-delimiter" | "open-delimiter"
        | "table-delimiter" | "thematic-break" | "page-break" | "line-break" => Tone::Muted,
        _ => return None,
    })
}

/// A coloured range of one line, in character columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paint {
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub tone: Tone,
}

/// A diagnostic of the edited text, in lines and character columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub spelling: bool,
    pub bytes: std::ops::Range<usize>,
    /// Grapheme column for display in the native editor.
    pub display_col: usize,
    pub start: (usize, usize),
    pub end: (usize, usize),
    pub severity: Severity,
    pub message: String,
}

/// The label of the block that starts on a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub line: usize,
    pub text: String,
}

/// Byte ranges within a source line for the proportional editor.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub line: usize,
    pub range: std::ops::Range<usize>,
    pub kind: TokenKind,
}

/// Parent indexes into the source-ordered outline, including the document title.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    /// Local line including attached anchors and block attributes.
    pub start_line: usize,
    pub destination: Option<book::Destination>,
    pub level: u8,
    pub title: String,
    pub line: usize,
    pub parent: Option<usize>,
    pub depth: usize,
}

/// Everything drawn from one parse of the text.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Analysis {
    pub antora_pages: Vec<(std::path::PathBuf, Option<String>)>,
    pub antora: Option<(std::sync::Arc<adoctra_antora::Catalog>, std::path::PathBuf)>,
    pub words: usize,
    pub characters: usize,
    pub has_diagrams: bool,
    pub offer_kroki: bool,
    pub attribute_names: Vec<String>,
    pub dependencies: crate::resources::Dependencies,
    pub resource_dirs: std::collections::BTreeSet<std::path::PathBuf>,
    pub symbols: anchors::Symbols,
    pub links: Vec<links::Link>,
    pub locations: std::collections::BTreeMap<String, (usize, usize)>,
    pub anchors: Vec<(String, String)>,
    pub images_dir: Option<String>,
    pub runs: Vec<Run>,
    pub outline: Vec<Heading>,
    pub sections: Vec<(usize, usize)>,
    pub tables: Vec<std::ops::Range<usize>>,
    pub paints: Vec<Paint>,
    pub marks: Vec<Mark>,
    pub labels: Vec<Label>,
    /// The preview's markup: the embedded HTML with each block marked by its
    /// byte range (`data-source-start`/`data-source-end`).
    pub body: String,
    pub book: Option<book::Map>,
    /// Where each line starts, for the preview to follow the cursor.
    pub line_starts: Vec<usize>,
}

/// Parse `text` and derive what the window draws.
#[cfg(test)]
pub fn analyze(text: &str) -> Analysis {
    analyze_file(text, None, Default::default())
}

#[cfg(test)]
pub fn analyze_file(
    text: &str,
    path: Option<&std::path::Path>,
    buffers: crate::resources::Buffers,
) -> Analysis {
    analyze_preview(text, path, buffers, Default::default())
}

pub fn analyze_preview(
    text: &str,
    path: Option<&std::path::Path>,
    buffers: crate::resources::Buffers,
    images: crate::resources::Images,
) -> Analysis {
    analyze_source(text, path, buffers, images, false)
}

pub fn spelling_input(text: &str, tokens: &[adoctra_core::Token]) -> Analysis {
    let index = LineIndex::new(text);
    Analysis {
        runs: token_runs(text, &index, tokens, SourceId(0), None),
        line_starts: index.starts,
        ..Default::default()
    }
}
fn token_runs(
    text: &str,
    index: &LineIndex,
    tokens: &[adoctra_core::Token],
    root: SourceId,
    mut paints: Option<&mut Vec<Paint>>,
) -> Vec<Run> {
    let mut runs = Vec::new();

    for token in tokens {
        let colour = tone(token.kind);
        if token.span.source_id != root
            || (colour.is_none() && !matches!(token.kind, TokenKind::Strong | TokenKind::Emphasis))
        {
            continue;
        }
        index.each_line(text, token.span, |line, start, end| {
            let base = index.starts[line];
            runs.push(Run {
                line,
                range: token.span.start.saturating_sub(base)
                    ..(token.span.end.min(index.line_end(text, line)) - base),
                kind: token.kind,
            });
            let Some(tone) = colour else { return };
            if let Some(paints) = paints.as_deref_mut() {
                paints.push(Paint {
                    line,
                    start,
                    end,
                    tone,
                });
            }
        });
    }

    runs.sort_by_key(|run| run.line);
    runs
}

fn analyze_source(
    text: &str,
    path: Option<&std::path::Path>,
    buffers: crate::resources::Buffers,
    images: crate::resources::Images,
    main: bool,
) -> Analysis {
    let root = SourceId(0);
    let diagrams = images.diagrams.clone();
    let input = crate::resources::Input::new(path, buffers, images.clone());
    let backend = HtmlBackend::embedded().with_math_renderer(adoctra_math::preview);
    let (mut result, backend, start, sources) = input.html(text, backend);
    let antora_pages = images
        .antora
        .as_ref()
        .map(|catalog| links::antora_pages(&mut result.document, &sources, catalog))
        .unwrap_or_default();
    let sources = main.then_some(sources);
    let index = LineIndex::new(text);

    let mut paints = Vec::new();
    let runs = token_runs(text, &index, &result.tokens, root, Some(&mut paints));
    let mut marks: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.span.source_id == root)
        .map(|diagnostic| {
            let start = index.position(text, diagnostic.span.start);
            let display_col = text
                .get(index.starts[start.0]..diagnostic.span.start)
                .map_or(start.1, |prefix| prefix.graphemes(true).count());
            Mark {
                spelling: false,
                display_col,
                bytes: diagnostic.span.start..diagnostic.span.end,
                start,
                end: index.position(text, diagnostic.span.end),
                severity: diagnostic.severity,
                message: diagnostic.message.clone(),
            }
        })
        .collect();

    formulas::collect(&mut result.document, text, &index, &mut marks);
    marks.sort_by_key(|m| m.start);
    let view = EditorView::new(&mut result, text, root);
    let symbols = anchors::Symbols::collect(text, &result, &view);
    let labels = labels(&view.blocks, &index, text);

    let (mut body, book) =
        book::render(backend, &result.document, &start, sources, root, text.len());

    styles::document(&input, &result.document, &mut body, &mut marks);
    let tables = view
        .blocks
        .iter()
        .filter(|b| b.kind == "table")
        .map(|b| b.span.start..b.span.end)
        .collect();
    let mut metadata = std::collections::BTreeMap::new();
    let sections = view
        .blocks
        .iter()
        .filter(|b| b.kind == "section")
        .filter_map(|b| {
            let start = index.line(b.span.start);
            if let Some(meta) = b.meta_start {
                metadata.insert(b.span.start, index.line(meta));
            }
            let last = index.line(b.span.end.saturating_sub(1));
            (last > start).then_some((start, last))
        })
        .collect();
    let mut anchors = std::collections::BTreeMap::new();
    let mut locations = std::collections::BTreeMap::new();
    for a in view.anchors {
        locations.insert(a.id.clone(), index.position(text, a.span.start));
        anchors.insert(a.id, String::new());
    }
    for h in &view.outline {
        if let Some(id) = &h.id {
            locations
                .entry(id.clone())
                .or_insert_with(|| index.position(text, h.span.start));
            anchors.insert(id.clone(), h.title.clone());
        }
    }
    let mut outline = Vec::with_capacity(view.outline.len());
    let mut ancestors = Vec::new();
    for entry in view.outline {
        while ancestors
            .last()
            .is_some_and(|&(level, _)| level >= entry.level)
        {
            ancestors.pop();
        }
        let line = index.line(entry.span.start);
        let parent = ancestors.last().map(|&(_, i)| i);
        outline.push(Heading {
            start_line: metadata.get(&entry.span.start).copied().unwrap_or(line),
            destination: None,
            level: entry.level,
            title: entry.title,
            line,
            parent,
            depth: ancestors.len(),
        });
        ancestors.push((entry.level, outline.len() - 1));
    }
    let dependencies = input.take_dependencies();
    // iced rebuilds subscriptions on every update. Deduplicate directories
    // here once per parse, even for books with thousands of images.
    let resource_dirs = dependencies
        .keys()
        .filter_map(|path| path.parent())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(std::path::Path::to_owned)
        .collect();
    Analysis {
        words: text.unicode_words().count(),
        characters: text.graphemes(true).count(),
        offer_kroki: diagrams.is_some_and(|d| d.missing()),
        has_diagrams: text.lines().any(|line| {
            ["graphviz::", "mermaid::", "plantuml::"]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        }) || view.blocks.iter().any(|b| {
            matches!(b.kind, "listing" | "literal" | "open")
                && matches!(
                    b.style.as_deref(),
                    Some("graphviz" | "plantuml" | "mermaid")
                )
        }),
        dependencies,
        symbols,
        resource_dirs,
        antora_pages,
        antora: images
            .antora
            .clone()
            .zip(path.map(std::path::Path::to_owned)),
        links: links::collect(
            text,
            &index,
            &runs,
            &locations,
            path,
            &images,
            &result.document,
        ),
        locations,
        anchors: anchors.into_iter().collect(),
        attribute_names: result
            .document
            .final_attributes
            .iter()
            .map(|(name, _)| name.to_owned())
            .collect(),
        images_dir: result
            .document
            .attributes
            .get("imagesdir")
            .map(str::to_owned),
        outline,
        sections,
        tables,
        runs,
        paints,
        marks,
        labels,
        body,
        book,
        line_starts: index.starts,
    }
}

/// Byte offsets to lines and character columns.
pub struct LineIndex {
    /// The byte offset each line starts at.
    starts: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
        Self { starts }
    }

    /// The line holding `byte`.
    pub fn line(&self, byte: usize) -> usize {
        self.starts.partition_point(|start| *start <= byte) - 1
    }

    /// The line and character column of `byte` (clamped to the text and to
    /// a character boundary).
    pub fn position(&self, text: &str, byte: usize) -> (usize, usize) {
        let mut byte = byte.min(text.len());
        while !text.is_char_boundary(byte) {
            byte -= 1;
        }
        let line = self.line(byte);
        (line, text[self.starts[line]..byte].chars().count())
    }

    /// The end of `line`'s text, before its line break.
    fn line_end(&self, text: &str, line: usize) -> usize {
        let end = self
            .starts
            .get(line + 1)
            .map_or(text.len(), |next| next - 1);
        if text[..end].ends_with('\r') {
            end - 1
        } else {
            end
        }
    }

    /// The part of `span` on each line it covers, as `(line, start column,
    /// end column)`; empty parts are skipped.
    pub fn each_line(&self, text: &str, span: Span, mut part: impl FnMut(usize, usize, usize)) {
        let end = span.end.min(text.len());
        if span.start >= end {
            return;
        }
        let (first, last) = (self.line(span.start), self.line(end.saturating_sub(1)));
        for line in first..=last {
            let from = span.start.max(self.starts[line]);
            let to = end.min(self.line_end(text, line));
            if from < to {
                let (_, start) = self.position(text, from);
                let (_, end) = self.position(text, to);
                part(line, start, end);
            }
        }
    }
}

/// The label of the outermost block starting on each line, like the browser
/// editor's gutter (`editor-core/src/blocks.ts`): a section rather than its
/// heading, a list by its items, no labels for table cells and the preamble.
fn labels(blocks: &[ViewBlock], index: &LineIndex, text: &str) -> Vec<Label> {
    // The outermost block of each line: (line, index into `blocks`).
    let mut outer: Vec<(usize, usize)> = Vec::new();
    for (at, block) in blocks.iter().enumerate() {
        if matches!(block.kind, "table-cell" | "preamble") {
            continue;
        }
        let line = index.line(block.meta_start.unwrap_or(block.span.start).min(text.len()));
        match outer.last_mut() {
            Some((last, found)) if *last == line => {
                // A list is labelled by its first item.
                let list = matches!(blocks[*found].kind, "list" | "colist");
                if block.depth < blocks[*found].depth || (list && block.kind == "list-item") {
                    *found = at;
                }
            }
            _ => outer.push((line, at)),
        }
    }
    outer
        .into_iter()
        .map(|(line, at)| Label {
            line,
            text: label(blocks, at),
        })
        .collect()
}

/// A short name of a block's type (`blockLabel` of the browser editor).
fn label(blocks: &[ViewBlock], at: usize) -> String {
    let block = &blocks[at];
    match block.kind {
        "section" | "heading" => match block.style.as_deref() {
            Some("discrete" | "float") => "heading".to_owned(),
            _ => format!("H{}", block.level.unwrap_or(0) + 1),
        },
        "paragraph" => "¶".to_owned(),
        "listing" => block.language.clone().unwrap_or_else(|| {
            if block.style.as_deref() == Some("source") {
                "source".to_owned()
            } else {
                "listing".to_owned()
            }
        }),
        "admonition" => block.admonition.unwrap_or("admonition").to_owned(),
        "list" => if block.ordered == Some(true) {
            "ol"
        } else {
            "ul"
        }
        .to_owned(),
        "dlist" => "dl".to_owned(),
        "colist" => "callouts".to_owned(),
        "list-item" => {
            // The lists the item is nested in, outermost first.
            let mut lists: Vec<&ViewBlock> = Vec::new();
            let mut depth = block.depth;
            for other in blocks[..at].iter().rev() {
                if other.depth < depth {
                    depth = other.depth;
                    if matches!(other.kind, "list" | "colist") {
                        lists.insert(0, other);
                    }
                }
            }
            let level = lists.len().max(1);
            match lists.last() {
                Some(own) if own.kind == "colist" => "<1>".to_owned(),
                Some(own) if own.ordered == Some(true) && level == 1 => "1.".to_owned(),
                Some(own) if own.ordered == Some(true) => format!("1{}", ".1".repeat(level - 1)),
                _ => "•".repeat(level.min(5)),
            }
        }
        "description" => "dd".to_owned(),
        "open" => match block.style.as_deref() {
            Some(style) if style != "open" => style.to_owned(),
            _ => "open".to_owned(),
        },
        kind => kind.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: usize, end: usize) -> Span {
        Span::in_source(SourceId(0), start, end)
    }

    #[test]
    fn positions_are_lines_and_character_columns() {
        // «Я» is two bytes, the emoji four.
        let text = "Яя 😀 x\nsecond\r\nlast";
        let index = LineIndex::new(text);
        assert_eq!(index.position(text, 0), (0, 0));
        assert_eq!(index.position(text, 4), (0, 2));
        assert_eq!(index.position(text, 9), (0, 4));
        assert_eq!(index.position(text, 12), (1, 0));
        assert_eq!(index.position(text, text.len()), (2, 4));
        // Inside a character: its start. Past the end: the end.
        assert_eq!(index.position(text, 1), (0, 0));
        assert_eq!(index.position(text, 999), (2, 4));
    }

    #[test]
    fn a_range_over_several_lines_is_cut_at_the_line_ends() {
        let text = "ab\r\ncdé\n\nxyz";
        let index = LineIndex::new(text);
        let mut parts = Vec::new();
        index.each_line(text, span(1, text.len() - 1), |line, start, end| {
            parts.push((line, start, end));
        });
        // The line breaks and the empty line give no parts.
        assert_eq!(parts, [(0, 1, 2), (1, 0, 3), (3, 0, 2)]);
        let mut none = Vec::new();
        index.each_line(text, span(3, 3), |line, start, end| {
            none.push((line, start, end))
        });
        assert!(none.is_empty());
    }

    #[test]
    fn tokens_are_painted_by_tone_in_character_columns() {
        let analysis = analyze("== Раздел\n\n// note\n*b* `m`\n");
        assert_eq!(
            analysis.paints,
            [
                Paint {
                    line: 0,
                    start: 0,
                    end: 9,
                    tone: Tone::Accent
                },
                Paint {
                    line: 2,
                    start: 0,
                    end: 7,
                    tone: Tone::Comment
                },
                Paint {
                    line: 3,
                    start: 4,
                    end: 7,
                    tone: Tone::Verbatim
                },
            ]
        );
        assert_eq!(analysis.line_starts, [0, 16, 17, 25, 33]);
    }

    #[test]
    fn a_verbatim_block_is_painted_line_by_line() {
        let analysis = analyze("----\none\n\ntwo\n----\n");
        let lines: Vec<_> = analysis
            .paints
            .iter()
            .map(|p| (p.line, p.start, p.end, p.tone))
            .collect();
        assert_eq!(
            lines,
            [
                (0, 0, 4, Tone::Muted),
                (1, 0, 3, Tone::Verbatim),
                (3, 0, 3, Tone::Verbatim),
                (4, 0, 4, Tone::Muted),
            ]
        );
    }

    #[test]
    fn diagnostics_keep_their_severity_and_message() {
        let analysis = analyze("Привет <<missing>>\n");
        assert_eq!(analysis.marks.len(), 1, "{:?}", analysis.marks);
        let mark = &analysis.marks[0];
        assert_eq!((mark.start, mark.end), ((0, 7), (0, 18)));
        assert_eq!(mark.severity, Severity::Warning);
        assert!(mark.message.contains("missing"), "{}", mark.message);
    }

    #[test]
    fn each_line_is_labelled_by_the_outermost_block_starting_there() {
        let text = "= Doc\n\n== One\n\ntext\n\n* a\n** b\n. c\n\nNOTE: n\n\n[source,rust]\n----\nfn\n----\n\n|===\n|c\n|===\n";
        let labels: Vec<_> = analyze(text)
            .labels
            .into_iter()
            .map(|label| (label.line, label.text))
            .collect();
        let expected = [
            (0, "H1"),
            (2, "H2"),
            (4, "¶"),
            (6, "•"),
            (7, "••"),
            // An ordered list inside two unordered ones: its level shows.
            (8, "1.1.1"),
            (10, "note"),
            (12, "rust"),
            (17, "table"),
        ];
        assert_eq!(labels, expected.map(|(line, text)| (line, text.to_owned())),);
    }

    #[test]
    fn preview_highlights_listings_and_honors_the_header() {
        let code = "[source,rust]\n----\nfn main() { let n = 3; }\n----";
        let a = analyze(code);
        assert!(
            a.body.contains("rouge highlight") && a.body.contains("<span style="),
            "{}",
            a.body
        );
        assert!(a.body.contains(&format!(
            "data-source-start=\"{}\"",
            code.find("----").unwrap()
        )));
        let custom = analyze(&format!(
            "= Пример\n:rouge-css: class\n:rouge-style: monokai\n\n{code}"
        ));
        assert!(custom.body.contains("<style>") && custom.body.contains("<span class="));
        let off = analyze(&format!("= Пример\n:source-highlighter!:\n\n{code}"));
        assert!(!off.body.contains("rouge"), "{}", off.body);
    }

    #[test]
    fn the_preview_markup_carries_byte_ranges() {
        let analysis = analyze("Привет\n");
        assert!(
            analysis
                .body
                .contains("data-source-start=\"0\" data-source-end=\"12\""),
            "{}",
            analysis.body
        );
    }
}
