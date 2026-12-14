//! The editor view: what an editor draws from one parse.
//!
//! A [`ParseResult`] gives the whole tree; an editor that reparses on every
//! edit needs three things derived from it, for the edited source only:
//!
//! - [`EditorView::blocks`] — the block tree flattened in document order
//!   with a `depth`, including list items and table cells, so the host finds
//!   the block at an offset, draws a block gutter and folds without walking
//!   a tree;
//! - [`EditorView::outline`] — the document title and the sections;
//! - [`EditorView::anchors`] — the ids a cross-reference can name.
//!
//! The tokens, the diagnostics and the document attributes are read from
//! the result itself. Every range is a [`Span`] of **bytes** in the edited
//! source; nodes read from an included file are left out (their include
//! directive is a token). `adoctra-wasm` serializes this view as JSON in
//! UTF-16 units for the browser editor (`docs/editor.adoc`); a native
//! editor uses it as it is.

use crate::ast::{Block, BlockKind, CellContent, Inline, ListItem, Span, TableCell};
use crate::diagnostic::ParseResult;
use crate::source::SourceId;

/// Closing delimiter for a complete AsciiDoc opening line without its line ending.
pub fn block_terminator(line: &str) -> Option<String> {
    crate::lists::delimited(line)
}

/// The blocks, outline and anchors of one source of a parse.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EditorView {
    /// The flattened block tree, in document order.
    pub blocks: Vec<ViewBlock>,
    /// The document title (level 0) and the sections.
    pub outline: Vec<OutlineEntry>,
    /// The block ids and inline anchors, sorted by id and position, without
    /// duplicates.
    pub anchors: Vec<Anchor>,
}

/// One node of the flattened block tree: a block, a list item, a
/// description or a table cell.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewBlock {
    pub span: Span,
    /// The nesting depth, 0 for a top-level block.
    pub depth: usize,
    /// The block's name as `parse_json` gives it (`paragraph`, `listing`,
    /// `section`, …), or `list-item`, `description`, `table-cell`.
    pub kind: &'static str,
    /// Where the block's metadata lines (anchor, title, attribute list)
    /// start, when it has any; a section's are its heading's.
    pub meta_start: Option<usize>,
    /// The level of a heading or a section.
    pub level: Option<u8>,
    /// Whether a list is ordered.
    pub ordered: Option<bool>,
    /// The kind of an admonition (`note`, `tip`, …).
    pub admonition: Option<&'static str>,
    /// The block's style (`source`, `abstract`, …).
    pub style: Option<String>,
    /// The language of a source listing.
    pub language: Option<String>,
}

/// The document title or a section, for an outline.
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineEntry {
    /// 0 for the document title, otherwise the section's level.
    pub level: u8,
    /// The title line for the document title, the whole section otherwise.
    pub span: Span,
    pub id: Option<String>,
    /// The title's source text, markup included.
    pub title: String,
}

/// An id a cross-reference can name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub id: String,
    /// The block the id names (a section's heading), or the inline anchor.
    pub span: Span,
}

impl EditorView {
    /// The view of `result`, parsed from the `source` text of `root`.
    ///
    /// The result is borrowed mutably only to walk it with the shared
    /// visitor; it is not changed.
    pub fn new(result: &mut ParseResult, source: &str, root: SourceId) -> Self {
        let walk = Walk { source, root };
        let mut view = EditorView::default();
        if let Some(header) = &result.document.header {
            if let Some(title) = walk.slice(header.title_span) {
                view.outline.push(OutlineEntry {
                    level: 0,
                    span: header.title_span,
                    id: None,
                    title: title.trim_start_matches(['=', '#']).trim().to_owned(),
                });
            }
        }
        walk.blocks(&result.document.blocks, &mut view);
        walk.inline_anchors(result, &mut view.anchors);
        view.anchors.sort_by(|a, b| {
            (&a.id, a.span.start, a.span.end).cmp(&(&b.id, b.span.start, b.span.end))
        });
        view.anchors.dedup();
        view
    }
}

/// A node of the flattened block tree still to list.
enum Node<'a> {
    Block(&'a Block),
    Item(&'a ListItem, &'static str),
    Cell(&'a TableCell),
}

struct Walk<'a> {
    source: &'a str,
    root: SourceId,
}

impl Walk<'_> {
    fn own(&self, span: Span) -> bool {
        span.source_id == self.root
    }

    fn slice(&self, span: Span) -> Option<&str> {
        self.own(span)
            .then(|| self.source.get(span.start..span.end))
            .flatten()
    }

    /// The source text of a run of inline nodes.
    fn inline_source(&self, inlines: &[Inline]) -> &str {
        let (Some(first), Some(last)) = (inlines.first(), inlines.last()) else {
            return "";
        };
        let (first, last) = (first.span(), last.span());
        if !self.own(first) || !self.own(last) {
            return "";
        }
        self.source.get(first.start..last.end).unwrap_or("").trim()
    }

    /// The blocks in document order on an explicit stack (no recursion: a
    /// document may nest arbitrarily deep).
    fn blocks(&self, blocks: &[Block], view: &mut EditorView) {
        let mut stack: Vec<(Node<'_>, usize)> =
            blocks.iter().rev().map(|b| (Node::Block(b), 0)).collect();
        while let Some((node, depth)) = stack.pop() {
            let mut children = Vec::new();
            match node {
                Node::Block(block) => {
                    block_children(block, &mut children);
                    if self.own(block.span) {
                        self.block(block, depth, view);
                    }
                }
                Node::Item(item, kind) => {
                    children.extend(item.blocks.iter().map(Node::Block));
                    if self.own(item.span) {
                        view.blocks.push(plain(item.span, depth, kind));
                    }
                }
                Node::Cell(cell) => {
                    if let CellContent::Blocks { blocks, .. } = &cell.content {
                        children.extend(blocks.iter().map(Node::Block));
                    }
                    if self.own(cell.span) {
                        view.blocks.push(plain(cell.span, depth, "table-cell"));
                    }
                }
            }
            stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        }
    }

    /// A block of the edited source, with its anchor and outline entry.
    fn block(&self, block: &Block, depth: usize, view: &mut EditorView) {
        // A section's metadata lines and id are its heading's.
        let heading = match &block.kind {
            BlockKind::Section { blocks, .. } => blocks.first(),
            _ => None,
        };
        let meta = heading.unwrap_or(block).meta_span;
        let id = heading.unwrap_or(block).id.as_deref();
        let mut entry = plain(block.span, depth, kind_name(block));
        entry.meta_start = meta.filter(|meta| self.own(*meta)).map(|meta| meta.start);
        match &block.kind {
            BlockKind::Heading { level, .. } | BlockKind::Section { level, .. } => {
                entry.level = Some(*level);
            }
            BlockKind::List { ordered, .. } => entry.ordered = Some(*ordered),
            BlockKind::Admonition { kind, .. } => entry.admonition = Some(kind.as_str()),
            _ => {}
        }
        entry.style = block.attrs.style.clone();
        entry.language = block.attrs.named.get("language").cloned();
        view.blocks.push(entry);

        let anchor = match heading {
            Some(heading) => self.own(heading.span).then_some(heading.span),
            None => Some(block.span),
        };
        if let (Some(id), Some(span)) = (id, anchor) {
            view.anchors.push(Anchor {
                id: id.to_owned(),
                span,
            });
        }
        if let (BlockKind::Section { level, .. }, Some(heading)) = (&block.kind, heading) {
            let title = match &heading.kind {
                BlockKind::Heading { inlines, .. } => self.inline_source(inlines),
                _ => "",
            };
            view.outline.push(OutlineEntry {
                level: *level,
                span: block.span,
                id: id.map(str::to_owned),
                title: title.to_owned(),
            });
        }
    }

    /// The inline anchors (`[[id]]` in text) of the edited source.
    fn inline_anchors(&self, result: &mut ParseResult, anchors: &mut Vec<Anchor>) {
        struct Collect<'v, 'a>(&'v Walk<'a>, &'v mut Vec<Anchor>);
        impl crate::visit::VisitorMut for Collect<'_, '_> {
            fn visit_inline(&mut self, inline: &mut Inline) {
                if let Inline::Anchor { id, span, .. } = inline {
                    if self.0.own(*span) {
                        self.1.push(Anchor {
                            id: id.clone(),
                            span: *span,
                        });
                    }
                }
                crate::visit::walk_inline_mut(self, inline);
            }
        }
        crate::visit::walk_document_mut(&mut Collect(self, anchors), &mut result.document);
    }
}

fn plain(span: Span, depth: usize, kind: &'static str) -> ViewBlock {
    ViewBlock {
        span,
        depth,
        kind,
        meta_start: None,
        level: None,
        ordered: None,
        admonition: None,
        style: None,
        language: None,
    }
}

fn block_children<'b>(block: &'b Block, children: &mut Vec<Node<'b>>) {
    match &block.kind {
        BlockKind::Section { blocks, .. }
        | BlockKind::Preamble { blocks }
        | BlockKind::Admonition { blocks, .. }
        | BlockKind::Example { blocks }
        | BlockKind::Quote { blocks, .. }
        | BlockKind::Sidebar { blocks }
        | BlockKind::Open { blocks } => children.extend(blocks.iter().map(Node::Block)),
        BlockKind::List { items, .. } => {
            children.extend(items.iter().map(|item| Node::Item(item, "list-item")));
        }
        BlockKind::CalloutList { items } => {
            children.extend(
                items
                    .iter()
                    .map(|entry| Node::Item(&entry.item, "list-item")),
            );
        }
        BlockKind::DescriptionList { items } => children.extend(
            items
                .iter()
                .filter_map(|item| item.description.as_ref())
                .map(|item| Node::Item(item, "description")),
        ),
        BlockKind::Table(table) => children.extend(
            table
                .head
                .iter()
                .chain(&table.body)
                .chain(&table.foot)
                .flatten()
                .map(Node::Cell),
        ),
        _ => {}
    }
}

/// The block names of `parse_json`.
fn kind_name(block: &Block) -> &'static str {
    match &block.kind {
        BlockKind::Heading { .. } => "heading",
        BlockKind::Paragraph { .. } => "paragraph",
        BlockKind::Listing { .. } => "listing",
        BlockKind::Literal { .. } => "literal",
        BlockKind::Passthrough { .. } => "pass",
        BlockKind::Stem { .. } => "stem",
        BlockKind::List { .. } => "list",
        BlockKind::CalloutList { .. } => "colist",
        BlockKind::DescriptionList { .. } => "dlist",
        BlockKind::Admonition { .. } => "admonition",
        BlockKind::Example { .. } => "example",
        BlockKind::Quote { .. } => "quote",
        BlockKind::Verse { .. } => "verse",
        BlockKind::Sidebar { .. } => "sidebar",
        BlockKind::Open { .. } => "open",
        BlockKind::ThematicBreak | BlockKind::PageBreak => "break",
        BlockKind::Toc => "toc",
        BlockKind::Image { .. } => "image",
        BlockKind::Video { .. } => "video",
        BlockKind::Audio { .. } => "audio",
        BlockKind::Table(_) => "table",
        BlockKind::Section { .. } => "section",
        BlockKind::Preamble { .. } => "preamble",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(src: &str) -> EditorView {
        EditorView::new(&mut crate::parse(src), src, SourceId(0))
    }

    fn span(start: usize, end: usize) -> Span {
        Span::in_source(SourceId(0), start, end)
    }

    #[test]
    fn ranges_are_bytes_of_the_edited_source() {
        // «Я» is two bytes, the emoji four.
        let view = view("Яя 😀 *b*\n\n----\nx");
        let kinds: Vec<_> = view.blocks.iter().map(|b| (b.kind, b.span)).collect();
        assert_eq!(
            kinds,
            [("paragraph", span(0, 13)), ("listing", span(15, 21))]
        );
        assert!(view.outline.is_empty() && view.anchors.is_empty());
    }

    #[test]
    fn a_block_keeps_its_metadata_start_style_language_and_id() {
        let view = view("p\n\n[[a]]\n.T\n[source,rust]\n----\nfn\n----\n");
        let listing = &view.blocks[1];
        assert_eq!(
            (listing.kind, listing.span, listing.meta_start),
            ("listing", span(26, 38), Some(3))
        );
        assert_eq!(listing.style.as_deref(), Some("source"));
        assert_eq!(listing.language.as_deref(), Some("rust"));
        assert_eq!(view.blocks[0].meta_start, None);
        assert_eq!(
            view.anchors,
            [Anchor {
                id: "a".to_owned(),
                span: span(26, 38)
            }]
        );
    }

    #[test]
    fn sections_lists_and_cells_are_flattened_with_depth() {
        let src = "= Doc\n\n== One *x*\n\n* a\n** b\n\nNOTE: n\n\n|===\n|c\n|===\n";
        let view = view(src);
        let shape: Vec<_> = view.blocks.iter().map(|b| (b.depth, b.kind)).collect();
        assert_eq!(
            shape,
            [
                // The document title is a block too.
                (0, "heading"),
                (0, "section"),
                (1, "heading"),
                (1, "list"),
                (2, "list-item"),
                (3, "list"),
                (4, "list-item"),
                (1, "admonition"),
                (2, "paragraph"),
                (1, "table"),
                (2, "table-cell"),
            ]
        );
        assert_eq!(
            (view.blocks[0].span, view.blocks[0].level),
            (span(0, 5), Some(0))
        );
        assert_eq!(
            (view.blocks[1].span, view.blocks[1].level),
            (span(7, 50), Some(1))
        );
        assert_eq!(
            (view.blocks[2].span, view.blocks[2].level),
            (span(7, 17), Some(1))
        );
        assert_eq!(view.blocks[3].ordered, Some(false));
        assert_eq!(view.blocks[7].admonition, Some("note"));
        assert_eq!(
            view.outline,
            [
                OutlineEntry {
                    level: 0,
                    span: span(0, 5),
                    id: None,
                    title: "Doc".to_owned()
                },
                OutlineEntry {
                    level: 1,
                    span: span(7, 50),
                    id: Some("_one_x".to_owned()),
                    title: "One *x*".to_owned()
                },
            ]
        );
        // A section's id names its heading.
        assert_eq!(
            view.anchors,
            [Anchor {
                id: "_one_x".to_owned(),
                span: span(7, 17)
            }]
        );
    }

    #[test]
    fn inline_anchors_are_listed_once_in_id_order() {
        let view = view("[[z]]\nText [[in]]here and [[b]]there.\n");
        let ids: Vec<_> = view
            .anchors
            .iter()
            .map(|a| (a.id.as_str(), a.span))
            .collect();
        assert_eq!(
            ids,
            [
                ("b", span(26, 31)),
                ("in", span(11, 17)),
                ("z", span(6, 37))
            ]
        );
    }

    #[test]
    fn nodes_of_an_included_source_are_left_out() {
        let mut resources = crate::MemoryResources::new();
        resources
            .insert("main.adoc", "Ё\n\ninclude::part.adoc[]\n\nend\n")
            .unwrap();
        resources
            .insert("part.adoc", "[[inc]]\n== In\n\ninner [[deep]]text\n")
            .unwrap();
        let mut sources = crate::SourceMap::new();
        let root = sources.load("main.adoc", None, &resources).unwrap();
        let options = crate::ParseOptions {
            source_id: root,
            ..Default::default()
        };
        let mut result = crate::parse_resource(&mut sources, &options, &resources).unwrap();
        let text = sources.get(root).unwrap().text().to_owned();
        let view = EditorView::new(&mut result, &text, root);
        let kinds: Vec<_> = view.blocks.iter().map(|b| (b.kind, b.span)).collect();
        assert_eq!(
            kinds,
            [
                ("paragraph", Span::in_source(root, 0, 2)),
                ("paragraph", Span::in_source(root, 26, 29))
            ]
        );
        assert!(view.outline.is_empty(), "{:?}", view.outline);
        assert!(view.anchors.is_empty(), "{:?}", view.anchors);
    }

    #[test]
    fn deep_nesting_does_not_overflow() {
        let mut src = String::new();
        for depth in 1..=5 {
            src.push_str(&format!("{} item\n", "*".repeat(depth)));
        }
        let view = view(&src);
        assert_eq!(
            view.blocks.last().map(|b| (b.depth, b.kind)),
            Some((9, "list-item"))
        );
    }
}
