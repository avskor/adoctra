//! Offline STEM rendering for preview and export.
use adoctra_core::StemStyle;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use roxmltree::{Document, Node};
use std::cell::RefCell;
use std::collections::VecDeque;

fn convert(style: StemStyle, source: &str, display: bool) -> Option<mathra::Output> {
    let source = source.trim();
    // Bound recursive input from partially edited and untrusted documents.
    if source.is_empty()
        || source.len() > 4096
        || source.starts_with("<math")
        || source.matches(['{', '(', '[', '\\', '^', '_']).count() > 128
    {
        return None;
    }
    let input = match style {
        StemStyle::LatexMath => mathra::Input::Latex,
        StemStyle::AsciiMath => mathra::Input::AsciiMath,
    };
    mathra::convert(
        source,
        &mathra::Options {
            input,
            display,
            strict: true,
            ..Default::default()
        },
    )
    .ok()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn image(style: StemStyle, source: &str, display: bool, raster: bool) -> Option<String> {
    let output = convert(style, source, display)?;
    let svg = Document::parse(&output.svg).ok()?;
    let root = svg.root_element();
    let em = |name| {
        root.attribute(name)?
            .strip_suffix("em")?
            .parse::<f32>()
            .ok()
    };
    let width = em("width")?;
    let height = em("height")?;
    if !(0.0..=240.0).contains(&width) || !(0.0..=64.0).contains(&height) || width * height > 2048.0
    {
        return None;
    }
    let layout = if display {
        "display:block;margin:0 auto".to_owned()
    } else {
        let baseline = root
            .attribute("style")?
            .strip_prefix("vertical-align:")?
            .trim()
            .strip_suffix("em")?
            .parse::<f32>()
            .ok()?;
        format!("vertical-align:{baseline}em")
    };
    let (mime, data) = if raster {
        let bytes = output
            .png(&mathra::PngOptions {
                dpi: 192.0,
                ..Default::default()
            })
            .ok()?;
        ("png", STANDARD.encode(bytes))
    } else {
        ("svg+xml", STANDARD.encode(&output.svg))
    };
    Some(format!(
        r#"<img class="stem" alt="{}" style="width:{width}em;height:auto;max-width:100%;{layout}" src="data:image/{mime};base64,{data}" />"#,
        escape(source)
    ))
}

fn markup(style: StemStyle, source: &str, display: bool, raster: bool) -> String {
    image(style, source, display, raster)
        .unwrap_or_else(|| format!("<code>{}</code>", escape(source)))
}

struct Entry {
    style: StemStyle,
    source: String,
    display: bool,
    markup: String,
}
thread_local! {
    static CACHE:RefCell<VecDeque<Entry>> = const { RefCell::new(VecDeque::new()) };
}

/// Reuse unchanged equations across edits on the preview worker.
pub fn preview(style: StemStyle, source: &str, display: bool) -> String {
    CACHE.with_borrow_mut(|cache| {
        if let Some(hit) = cache
            .iter()
            .find(|e| e.style == style && e.display == display && e.source == source)
        {
            return hit.markup.clone();
        }
        let markup = markup(style, source, display, true);
        if markup.len() <= 65536 && source.len() <= 4096 {
            if cache.len() >= 128 {
                cache.pop_front();
            }
            cache.push_back(Entry {
                style,
                source: source.to_owned(),
                display,
                markup: markup.clone(),
            });
        }
        markup
    })
}

/// Embed SVG as image data so each formula has its own ID and glyph scope.
pub fn html(style: StemStyle, source: &str, display: bool) -> String {
    markup(style, source, display, false)
}

/// Translate presentation MathML into editable Word equations. Decline the
/// whole expression if a construct cannot be represented faithfully.
pub fn omml(style: StemStyle, source: &str, display: bool) -> Option<String> {
    let output = convert(style, source, display)?;
    let math = Document::parse(&output.mathml).ok()?;
    let body = word(math.root_element())?;
    Some(format!(
        r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">{body}</m:oMath>"#
    ))
}

fn word(node: Node<'_, '_>) -> Option<String> {
    let children = node
        .children()
        .filter(Node::is_element)
        .map(word)
        .collect::<Option<Vec<_>>>()?;
    let name = node.tag_name().name();
    let wrap = |tag: &str, body: &str| format!("<m:{tag}>{body}</m:{tag}>");
    let pair =
        |tag: &str, a: &str, b: &str| wrap(tag, &(wrap(a, &children[0]) + &wrap(b, &children[1])));
    Some(match name {
        "math" | "mrow" | "mstyle" => children.concat(),
        "mi" | "mn" | "mo" | "mtext" if children.is_empty() => {
            let text = escape(node.text()?);
            let normal = if name == "mtext" || node.attribute("mathvariant") == Some("normal") {
                "<m:rPr><m:nor/></m:rPr>"
            } else {
                ""
            };
            format!(r#"<m:r>{normal}<m:t xml:space="preserve">{text}</m:t></m:r>"#)
        }
        "mfrac" if children.len() == 2 && node.attribute("linethickness").is_none() => {
            pair("f", "num", "den")
        }
        "msup" if children.len() == 2 => pair("sSup", "e", "sup"),
        "msub" if children.len() == 2 => pair("sSub", "e", "sub"),
        "msubsup" if children.len() == 3 => wrap(
            "sSubSup",
            &(wrap("e", &children[0]) + &wrap("sub", &children[1]) + &wrap("sup", &children[2])),
        ),
        "msqrt" => format!(
            r#"<m:rad><m:radPr><m:degHide m:val="1"/></m:radPr><m:deg/><m:e>{}</m:e></m:rad>"#,
            children.concat()
        ),
        "mroot" if children.len() == 2 => wrap(
            "rad",
            &(wrap("deg", &children[1]) + &wrap("e", &children[0])),
        ),
        "munder" if children.len() == 2 => pair("limLow", "e", "lim"),
        "mover" if children.len() == 2 => pair("limUpp", "e", "lim"),
        "munderover" if children.len() == 3 => wrap(
            "limUpp",
            &(wrap("e", &pair("limLow", "e", "lim")) + &wrap("lim", &children[2])),
        ),
        "mtable" => wrap("m", &children.concat()),
        "mtr" => wrap("mr", &children.concat()),
        "mtd" => wrap("e", &children.concat()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use StemStyle::*;
    #[test]
    fn equations() {
        for (style, source, tag) in [
            (AsciiMath, "sqrt(4)", "<m:rad>"),
            (LatexMath, r"\frac{a}{b}", "<m:f>"),
            (LatexMath, "E=mc^2", "<m:sSup>"),
        ] {
            for display in [false, true] {
                let output = convert(style, source, display).unwrap();
                assert!(
                    html(style, source, display).contains("data:image/svg+xml;base64,"),
                    "{}",
                    &output.svg[..300]
                );
                assert!(preview(style, source, display).contains("data:image/png;base64,iVBOR"));
                let xml =
                    omml(style, source, display).unwrap_or_else(|| panic!("{}", output.mathml));
                Document::parse(&xml).unwrap();
                assert!(xml.contains(tag), "{xml}");
            }
        }
    }
    #[test]
    fn fallback() {
        let source = r"\badcommand{<x&}";
        assert_eq!(
            html(LatexMath, source, false),
            r"<code>\badcommand{&lt;x&amp;}</code>"
        );
        assert!(omml(LatexMath, source, false).is_none());
    }
}
