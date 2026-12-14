//! Map renderer failures to parsed STEM nodes in the current buffer.
use crate::analysis::{LineIndex, Mark};
use adoctra_core::{
    Block, BlockKind, Document, Inline, Severity, SourceId, Span, StemStyle,
    attributes::parts_text,
    visit::{self, VisitorMut},
};
use unicode_segmentation::UnicodeSegmentation;

pub fn collect(document: &mut Document, text: &str, index: &LineIndex, marks: &mut Vec<Mark>) {
    visit::walk_document_mut(&mut Formulas { text, index, marks }, document);
}

struct Formulas<'a> {
    text: &'a str,
    index: &'a LineIndex,
    marks: &'a mut Vec<Mark>,
}

impl Formulas<'_> {
    fn check(&mut self, style: StemStyle, source: &str, display: bool, span: Span) {
        if span.source_id != SourceId(0) || self.text.get(span.start..span.end).is_none() {
            return;
        }
        let Some(reason) = adoctra_math::preview_error(style, source, display) else {
            return;
        };
        let name = match style {
            StemStyle::AsciiMath => "AsciiMath",
            StemStyle::LatexMath => "LaTeX",
        };
        let start = self.index.position(self.text, span.start);
        self.marks.push(Mark {
            spelling: false,
            bytes: span.start..span.end,
            start,
            end: self.index.position(self.text, span.end),
            display_col: self.text[self.index.starts[start.0]..span.start]
                .graphemes(true)
                .count(),
            severity: Severity::Warning,
            message: ui_format!("Формула {name}. {reason}", "Formula {name}. {reason}"),
        });
    }
}

impl VisitorMut for Formulas<'_> {
    fn visit_inline(&mut self, inline: &mut Inline) {
        if let Inline::Stem { stem, span } = inline {
            self.check(stem.style, &parts_text(&stem.parts), false, *span);
        }
        visit::walk_inline_mut(self, inline);
    }

    fn enter_block(&mut self, block: &mut Block) -> bool {
        if let BlockKind::Stem { style, inlines } = &block.kind {
            let mut source = String::new();
            for node in inlines {
                match node {
                    Inline::Text { value, .. }
                    | Inline::Raw { value, .. }
                    | Inline::Substituted { value, .. } => source.push_str(value),
                    _ => return true,
                }
            }
            let mut span = block.span;
            if let (Some(first), Some(last)) = (inlines.first(), inlines.last()) {
                span = first.span();
                span.end = last.span().end;
            }
            self.check(*style, &source, true, span);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::analysis::analyze;
    #[test]
    fn asciimath_warnings_follow_the_document_default() {
        let src = ":stem: asciimath\n\nstem:[sqrt)]";
        let a = analyze(src);
        assert_eq!(a.marks.len(), 1, "{:?}", a.marks);
        assert!(a.marks[0].message.contains("AsciiMath"));
        assert!(analyze(&src.replace("sqrt)", "sqrt(x)")).marks.is_empty());
    }
    #[test]
    fn inline_and_display_ranges_skip_literal_code() {
        let src = "Текст latexmath:[\\badcommand{z}].\n\n[latexmath]\n++++\n\\badcommand{x}\n++++\n\n----\nlatexmath:[\\badcommand]\n----";
        let a = analyze(src);
        assert_eq!(a.marks.len(), 2, "{:?}", a.marks);
        assert_eq!(
            &src[a.marks[0].bytes.clone()],
            r"latexmath:[\badcommand{z}]"
        );
        assert_eq!(&src[a.marks[1].bytes.clone()], r"\badcommand{x}");
        assert_eq!(a.marks[0].display_col, 6);
        assert!(a.marks.iter().all(|m| m.message.contains("LaTeX")));
        assert!(analyze(&src.replace("badcommand", "sqrt")).marks.is_empty());
    }
}
