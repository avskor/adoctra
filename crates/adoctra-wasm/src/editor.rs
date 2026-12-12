//! The editor view: one compact JSON answer per edit.
//!
//! [`parse_json`](crate::parse_json) gives the whole tree with byte ranges; an
//! editor that reparses on every edit needs less and in its own units. This
//! view lists, for the edited source only:
//!
//! - `source_id` — the id of the edited source;
//! - `tokens` — `[start, end, kind]` highlight ranges;
//! - `blocks` — the block tree flattened in document order with a `depth`,
//!   including list items and table cells, so the host finds the block at an
//!   offset, draws a block gutter and folds without walking a tree;
//! - `outline` — the document title and the sections;
//! - `anchors` — the ids a cross-reference can name;
//! - `attributes` — the document attributes;
//! - `diagnostics`.
//!
//! Every offset is a **UTF-16 code unit** offset into the source text, the
//! unit of a JavaScript string. Nodes read from an included file are left
//! out (their include directive is a token); a diagnostic located in another
//! source keeps that source's id and its byte range there.
//!
//! The contract is `docs/editor.adoc`.

use adoctra_core::ast::Span;
use adoctra_core::diagnostic::ParseResult;
use adoctra_core::editor_view::EditorView;
use adoctra_core::json::escape_into as write_str;
use adoctra_core::SourceId;

/// The version of the view's shape, raised on an incompatible change.
pub const EDITOR_VIEW_VERSION: u32 = 1;

/// Parse `src` and return its editor view.
pub fn editor_json(src: &str) -> String {
    editor_json_with_source(src, 0)
}

/// Like [`editor_json`], with the source id assigned by the host.
pub fn editor_json_with_source(src: &str, source_id: usize) -> String {
    let options = adoctra_core::ParseOptions {
        source_id: SourceId(source_id),
        ..Default::default()
    };
    let mut result = adoctra_core::parse_with_options(src, &options);
    serialize_editor_view(&mut result, src, SourceId(source_id))
}

/// The editor view of `result`, parsed from the `source` text of `root`:
/// core's [`EditorView`] with its byte ranges as UTF-16 ranges.
///
/// The result is borrowed mutably only to walk it with the shared visitor;
/// it is not changed.
pub fn serialize_editor_view(result: &mut ParseResult, source: &str, root: SourceId) -> String {
    let view = EditorView::new(result, source, root);
    let offsets = Offsets::new(source);
    let range = |span: Span| (offsets.utf16(span.start), offsets.utf16(span.end));
    let mut s = format!(
        "{{\"version\":{EDITOR_VIEW_VERSION},\"source_id\":{},\"tokens\":[",
        root.0
    );
    let mut first = true;
    for token in result.tokens.iter().filter(|t| t.span.source_id == root) {
        let (start, end) = range(token.span);
        comma(&mut first, &mut s);
        s.push_str(&format!("[{start},{end},\"{}\"]", token.kind.as_str()));
    }
    s.push_str("],\"blocks\":[");
    let mut first = true;
    for block in &view.blocks {
        let (start, end) = range(block.span);
        comma(&mut first, &mut s);
        s.push_str(&format!(
            "{{\"start\":{start},\"end\":{end},\"depth\":{},\"kind\":\"{}\"",
            block.depth, block.kind
        ));
        if let Some(meta_start) = block.meta_start {
            s.push_str(&format!(",\"meta_start\":{}", offsets.utf16(meta_start)));
        }
        if let Some(level) = block.level {
            s.push_str(&format!(",\"level\":{level}"));
        }
        if let Some(ordered) = block.ordered {
            s.push_str(&format!(",\"ordered\":{ordered}"));
        }
        if let Some(admonition) = block.admonition {
            s.push_str(&format!(",\"admonition\":\"{admonition}\""));
        }
        if let Some(style) = &block.style {
            s.push_str(",\"style\":");
            write_str(style, &mut s);
        }
        if let Some(language) = &block.language {
            s.push_str(",\"language\":");
            write_str(language, &mut s);
        }
        s.push('}');
    }
    s.push_str("],\"outline\":[");
    let mut first = true;
    for entry in &view.outline {
        let (start, end) = range(entry.span);
        comma(&mut first, &mut s);
        s.push_str(&format!(
            "{{\"level\":{},\"start\":{start},\"end\":{end},\"id\":",
            entry.level
        ));
        match &entry.id {
            Some(id) => write_str(id, &mut s),
            None => s.push_str("null"),
        }
        s.push_str(",\"title\":");
        write_str(&entry.title, &mut s);
        s.push('}');
    }
    s.push_str("],\"anchors\":[");
    let mut first = true;
    for anchor in &view.anchors {
        let (start, end) = range(anchor.span);
        comma(&mut first, &mut s);
        s.push_str("{\"id\":");
        write_str(&anchor.id, &mut s);
        s.push_str(&format!(",\"start\":{start},\"end\":{end}}}"));
    }
    s.push_str("],\"attributes\":{");
    let mut first = true;
    for (name, value) in result.document.attributes.iter() {
        comma(&mut first, &mut s);
        write_str(name, &mut s);
        s.push(':');
        write_str(value, &mut s);
    }
    s.push_str("},\"diagnostics\":[");
    let mut first = true;
    for diagnostic in &result.diagnostics {
        comma(&mut first, &mut s);
        let span = diagnostic.span;
        let (start, end) = if span.source_id == root {
            range(span)
        } else {
            (span.start, span.end)
        };
        s.push_str(&format!(
            "{{\"source_id\":{},\"start\":{start},\"end\":{end},\"severity\":\"{}\",\"message\":",
            span.source_id.0,
            diagnostic.severity.as_str()
        ));
        write_str(&diagnostic.message, &mut s);
        s.push('}');
    }
    s.push_str("]}");
    s
}

fn comma(first: &mut bool, s: &mut String) {
    if !std::mem::take(first) {
        s.push(',');
    }
}

/// Byte offset to UTF-16 offset in one source.
pub struct Utf16Offsets(Offsets);

impl Utf16Offsets {
    pub fn new(source: &str) -> Self {
        Utf16Offsets(Offsets::new(source))
    }

    /// The UTF-16 offset of the character holding `byte` (of the end of the
    /// source past it).
    pub fn utf16(&self, byte: usize) -> usize {
        self.0.utf16(byte)
    }
}

enum Offsets {
    /// ASCII only: the offsets are equal.
    Same(usize),
    /// The UTF-16 offset of the character holding each byte, and of the end.
    Table(Vec<u32>),
}

impl Offsets {
    fn new(source: &str) -> Self {
        if source.is_ascii() {
            return Offsets::Same(source.len());
        }
        let mut table = Vec::with_capacity(source.len() + 1);
        let mut units = 0u32;
        for ch in source.chars() {
            table.extend(std::iter::repeat_n(units, ch.len_utf8()));
            units += ch.len_utf16() as u32;
        }
        table.push(units);
        Offsets::Table(table)
    }

    fn utf16(&self, byte: usize) -> usize {
        match self {
            Offsets::Same(len) => byte.min(*len),
            Offsets::Table(table) => table[byte.min(table.len() - 1)] as usize,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_tokens_blocks_and_diagnostics_in_utf16() {
        // «Я» is two bytes and one unit, the emoji four bytes and two units.
        let json = editor_json("Яя 😀 *b*\n\n----\nx");
        assert!(
            json.starts_with("{\"version\":1,\"source_id\":0,\"tokens\":["),
            "{json}"
        );
        assert!(json.contains("[6,9,\"strong\"]"), "{json}");
        assert!(
            json.contains(r#"{"start":0,"end":9,"depth":0,"kind":"paragraph"}"#),
            "{json}"
        );
        assert!(
            json.contains(r#""kind":"listing""#) && json.contains(r#""severity":"error""#),
            "{json}"
        );
        assert!(
            json.contains(r#"{"source_id":0,"start":11,"end":15,"#),
            "{json}"
        );
    }

    #[test]
    fn a_block_starts_at_its_metadata_lines() {
        let json = editor_json("p\n\n[[a]]\n.T\n[source,rust]\n----\nfn\n----\n");
        assert!(
            json.contains(
                r#"{"start":26,"end":38,"depth":0,"kind":"listing","meta_start":3,"style":"source","language":"rust"}"#
            ),
            "{json}"
        );
        assert!(json.contains(r#"{"id":"a","start":26,"end":38}"#), "{json}");
    }

    #[test]
    fn flattens_sections_lists_and_cells_with_depth() {
        let src = "= Doc\n\n== One *x*\n\n* a\n** b\n\nNOTE: n\n\n|===\n|c\n|===\n";
        let json = editor_json(src);
        assert!(
            json.contains(r#"{"start":7,"end":50,"depth":0,"kind":"section","level":1}"#),
            "{json}"
        );
        assert!(
            json.contains(r#"{"start":7,"end":17,"depth":1,"kind":"heading","level":1}"#),
            "{json}"
        );
        for part in [
            r#""depth":1,"kind":"list","ordered":false"#,
            r#""depth":2,"kind":"list-item"}"#,
            r#""depth":3,"kind":"list","ordered":false"#,
            r#""depth":4,"kind":"list-item"}"#,
            r#""depth":1,"kind":"admonition","admonition":"note""#,
            r#""depth":2,"kind":"paragraph"}"#,
            r#""depth":1,"kind":"table""#,
            r#""depth":2,"kind":"table-cell"}"#,
        ] {
            assert!(json.contains(part), "{part} in {json}");
        }
        assert!(
            json.contains(
                r#""outline":[{"level":0,"start":0,"end":5,"id":null,"title":"Doc"},{"level":1,"start":7,"end":50,"id":"_one_x","title":"One *x*"}]"#
            ),
            "{json}"
        );
        assert!(
            json.contains(r#"{"id":"_one_x","start":7,"end":17}"#),
            "{json}"
        );
    }

    #[test]
    fn lists_inline_anchors_and_attributes() {
        let json = editor_json(":k: v\n\nText [[in]]here.\n");
        assert!(
            json.contains(r#"{"id":"in","start":12,"end":18}"#),
            "{json}"
        );
        assert!(json.contains(r#""k":"v""#), "{json}");
    }

    #[test]
    fn leaves_out_nodes_of_another_source() {
        let mut workspace = crate::ResourceWorkspace::new();
        let _ = workspace.set("main.adoc", "Ё\n\ninclude::part.adoc[]\n\nend\n");
        let _ = workspace.set("part.adoc", "== In\n\ninner *b*\n\n----\nopen\n");
        let id = workspace.load("main.adoc", None).unwrap();
        let json = workspace.editor_json(id).unwrap();
        assert!(json.contains("\"include-directive\"]"), "{json}");
        assert!(!json.contains("\"strong\""), "{json}");
        assert!(json.contains(r#""kind":"paragraph""#), "{json}");
        assert!(!json.contains(r#""kind":"listing""#), "{json}");
        // The unterminated listing is reported in the included source.
        assert!(json.contains(r#"{"source_id":1,"start":18,"#), "{json}");
    }

    #[test]
    fn deep_nesting_does_not_overflow() {
        let mut src = String::new();
        for depth in 1..=5 {
            src.push_str(&format!("{} item\n", "*".repeat(depth)));
        }
        let json = editor_json(&src);
        assert!(json.contains(r#""depth":9,"kind":"list-item"}"#), "{json}");
    }
}
