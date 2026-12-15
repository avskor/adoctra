//! Compose overlapping parser tokens without changing UTF-8 cursor offsets.
use super::*;
use adoctra_core::TokenKind;
use cosmic_text::{Family, FeatureTag, Style, Weight};

use crate::typography::{Face, TextStyle};

pub fn body(face: Face) -> Attrs<'static> {
    // Keep AsciiDoc delimiters such as |=== and ---- individually visible.
    let mut attrs = Attrs::new().family(face.family());
    attrs
        .font_features
        .disable(FeatureTag::CONTEXTUAL_ALTERNATES)
        .disable(FeatureTag::STANDARD_LIGATURES);
    attrs
}

pub fn line(
    text: &str,
    runs: &[analysis::Run],
    active: bool,
    style: TextStyle,
    zoom: i8,
) -> AttrsList {
    let mut base = body(style.face);
    let metrics = style.metrics(zoom);
    let mut height = metrics.line_height;
    if runs.iter().any(|r| r.kind == TokenKind::Heading) {
        let size = match text.bytes().take_while(|&b| b == b'=').count() {
            1 => 24.,
            2 => 20.,
            _ => 17.,
        };
        let size = size * metrics.font_size / TextStyle::SOURCE.size as f32;
        height = (size + 12.).max(height);
        base = base
            .family(Face::Inter.family())
            .weight(Weight::MEDIUM)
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
                a = a.family(if style.face == Face::SystemMono {
                    Family::Monospace
                } else {
                    Face::Mono.family()
                })
            }
        }
        let marker = match run.kind {
            TokenKind::Strong => {
                a = a.weight(Weight::BOLD);
                Some('*')
            }
            TokenKind::Emphasis => {
                // Some system monospace fonts lack italics. Slant the same glyphs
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
