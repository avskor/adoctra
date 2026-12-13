//! Compose overlapping parser tokens without changing UTF-8 cursor offsets.
use super::*;
use adoctra_core::TokenKind;
use cosmic_text::{Family, Style, Weight};

// Match iced-code-editor for source text and adoctra.css for h1–h6.
pub const BODY: Metrics = Metrics::new(14., 20.);
pub fn body() -> Attrs<'static> {
    Attrs::new().family(Family::Monospace)
}

pub fn line(text: &str, runs: &[analysis::Run], active: bool, zoom: i8) -> AttrsList {
    let mut base = body();
    let mut height = BODY.line_height + zoom as f32;
    if runs.iter().any(|r| r.kind == TokenKind::Heading) {
        let size = match text.bytes().take_while(|&b| b == b'=').count() {
            1 => 28.,
            2 => 22.,
            _ => 18.,
        };
        let size = size * (BODY.font_size + zoom as f32) / BODY.font_size;
        height = size + 12.;
        base = base
            .family(Family::SansSerif)
            .weight(Weight::LIGHT)
            .color(if appearance::dark() {
                let [r, g, b, _] = appearance::HEADING.into_rgba8();
                Color::rgb(r, g, b)
            } else {
                Color::rgb(0xba, 0x39, 0x25)
            })
            .metrics(Metrics::new(size, height));
    }
    let mut attrs = AttrsList::new(&base);
    let mut hidden = Vec::new();
    for run in runs {
        let range = run.range.clone();
        let Some(token) = text.get(range.clone()) else {
            continue;
        };
        if token.is_empty() {
            continue;
        }
        let inherited = cosmic_text::AttrsOwned::new(&attrs.get_span(range.start));
        let mut a = inherited.as_attrs();
        if let Some(tone) = analysis::tone(run.kind).filter(|_| run.kind != TokenKind::Heading) {
            let [r, g, b, _] = super::super::tone_color(tone).into_rgba8();
            a = a.color(Color::rgb(r, g, b));
            if tone == analysis::Tone::Verbatim {
                a = a.family(Family::Monospace)
            }
        }
        let marker = match run.kind {
            TokenKind::Strong => {
                a = a.weight(Weight::BOLD);
                Some('*')
            }
            TokenKind::Emphasis => {
                // Noto Sans Mono has no italic face. Slant the same glyphs
                // so emphasis retains the source text's cell widths.
                a = if a.family == Family::Monospace {
                    a.cache_key_flags(cosmic_text::CacheKeyFlags::FAKE_ITALIC)
                } else {
                    a.style(Style::Italic)
                };
                Some('_')
            }
            TokenKind::Monospace => Some('`'),
            _ => None,
        };
        attrs.add_span(range.clone(), &a);
        if !active {
            if let Some(ch) = marker {
                let n = token.chars().take_while(|&c| c == ch).count().min(2);
                if n > 0 && token.len() > 2 * n && token.ends_with(&token[..n]) {
                    hidden.extend([range.start..range.start + n, range.end - n..range.end]);
                }
            } else if run.kind == TokenKind::Heading {
                let n = token.trim_start_matches('=').trim_start().len();
                if n < token.len() {
                    hidden.push(range.start..range.end - n)
                }
            }
        }
    }
    // Preserve the actual delimiters in the layout for hit testing and copying.
    for range in hidden {
        attrs.add_span(
            range,
            &base
                .clone()
                .metrics(Metrics::new(0.01, height))
                .color(Color::rgba(0, 0, 0, 0)),
        );
    }
    attrs
}
