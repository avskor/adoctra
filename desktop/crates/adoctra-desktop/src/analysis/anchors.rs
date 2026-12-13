//! Byte ranges for anchor commands. Only tokens recognized by the parser
//! participate, so comments, code samples and link captions are left alone.
use adoctra_core::{ParseResult, SourceId, TokenKind, editor_view::EditorView};
use regex::Regex;
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Symbols {
    pub definitions: Vec<Definition>,
    pub references: Vec<Reference>,
    headings: Vec<(Range<usize>, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Definition {
    pub id: String,
    pub range: Range<usize>,
    token: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reference {
    pub id: String,
    pub range: Range<usize>,
    token: Range<usize>,
    file: Option<String>,
}

impl Reference {
    pub fn target(&self, source: &Path) -> Option<PathBuf> {
        let Some(file) = &self.file else {
            return Some(source.into());
        };
        if file.contains([':', '{', '}']) || file.starts_with(['/', '\\']) {
            return None;
        }
        let mut path = source.parent()?.to_owned();
        for part in file.split(['/', '\\']) {
            match part {
                "" | "." => {}
                ".." => {
                    if !path.pop() {
                        return None;
                    }
                }
                _ => path.push(part),
            }
        }
        if path.extension().is_none() {
            path.set_extension("adoc");
        }
        Some(path)
    }
}

fn reference(raw: &str, token: Range<usize>) -> Option<Reference> {
    let target = if let Some(value) = raw.strip_prefix("<<").and_then(|v| v.strip_suffix(">>")) {
        value.split(',').next()?
    } else {
        raw.strip_prefix("xref:")?.split_once('[')?.0
    };
    let (file, id) = match target.split_once('#') {
        Some((file, id)) => ((!file.is_empty()).then(|| file.to_owned()), id),
        None if target.ends_with(".adoc") || target.ends_with(".asciidoc") => return None,
        None => (None, target),
    };
    let id = id.trim();
    if id.is_empty() || id.contains(['{', '}']) {
        return None;
    }
    let start = token.start + if raw.starts_with("<<") { 2 } else { 5 } + target.rfind(id)?;
    Some(Reference {
        id: id.into(),
        range: start..start + id.len(),
        token,
        file,
    })
}

fn explicit(raw: &str, kind: TokenKind) -> Option<Range<usize>> {
    static NAMED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)(?:^\[|,)\s*id\s*=\s*["']?([^,"'\]\s]+)"#).unwrap());
    if kind == TokenKind::BlockAttributeList {
        if let Some(m) = NAMED.captures(raw).and_then(|c| c.get(1)) {
            return Some(m.range());
        }
        let first = raw.split(',').next()?;
        if first.contains(['=', '"', '\'']) {
            return None;
        }
        let start = first.find('#')? + 1;
        let id = first[start..].split(['.', '%', ']']).next()?.trim_end();
        return Some(start..start + id.len());
    }
    let value = raw
        .strip_prefix("[[")
        .or_else(|| raw.strip_prefix("anchor:"))?;
    let id = value.split([',', ']', '[']).next()?.trim();
    let start = raw.len() - value.trim_start().len();
    Some(start..start + id.len())
}

impl Symbols {
    pub fn parse(source: &str) -> Self {
        let mut result = adoctra_core::parse(source);
        let view = EditorView::new(&mut result, source, SourceId(0));
        Self::collect(source, &result, &view)
    }

    pub fn collect(source: &str, result: &ParseResult, view: &EditorView) -> Self {
        let mut symbols = Self::default();
        for t in &result.tokens {
            if t.span.source_id != SourceId(0) {
                continue;
            }
            let token = t.span.start..t.span.end;
            let Some(raw) = source.get(token.clone()) else {
                continue;
            };
            match t.kind {
                TokenKind::Anchor | TokenKind::BlockAttributeList => {
                    if let Some(r) = explicit(raw, t.kind)
                        && !r.is_empty()
                    {
                        let id = &raw[r.clone()];
                        symbols.definitions.push(Definition {
                            id: id.into(),
                            range: token.start + r.start..token.start + r.end,
                            token,
                        });
                    }
                }
                TokenKind::CrossReference | TokenKind::InlineMacro => {
                    if let Some(r) = reference(raw, token) {
                        symbols.references.push(r);
                    }
                }
                _ => {}
            }
        }
        let mut ids: std::collections::HashSet<_> =
            symbols.definitions.iter().map(|d| d.id.clone()).collect();
        for h in &view.outline {
            let Some(id) = &h.id else { continue };
            let start = h.span.start;
            let end = source[start..]
                .find('\n')
                .map_or(source.len(), |i| start + i);
            symbols.headings.push((start..end, id.clone()));
            if ids.insert(id.clone()) {
                symbols.definitions.push(Definition {
                    id: id.clone(),
                    range: start..start,
                    token: start..end,
                });
            }
        }
        symbols
    }

    pub fn at(&self, file: &Path, at: usize) -> Option<(PathBuf, String)> {
        let contains = |r: &Range<usize>| r.start <= at && at <= r.end;
        if let Some(r) = self.references.iter().find(|r| contains(&r.token)) {
            return Some((r.target(file)?, r.id.clone()));
        }
        let id = self
            .definitions
            .iter()
            .find(|d| contains(&d.token))
            .map(|d| &d.id)
            .or_else(|| {
                self.headings
                    .iter()
                    .find(|(r, _)| contains(r))
                    .map(|(_, id)| id)
            })?;
        Some((file.into(), id.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn anchor_ranges_preserve_unicode_captions_and_ignore_examples() {
        let src = "= Book\n\n[[intro,Name]]\n== Intro\n\nПривет <<intro,текст>> xref:#intro[] xref:chapter.adoc#intro[] <<chapter#intro,name>>\n\n// <<intro>>\n\n----\n<<intro>>\n----";
        let s = Symbols::parse(src);
        assert_eq!(s.references.len(), 4, "{s:?}");
        let path = Path::new("docs/main.adoc");
        assert_eq!(
            s.at(path, src.find("Intro").unwrap()),
            Some((path.into(), "intro".into()))
        );
        for (i, r) in s.references.iter().enumerate() {
            assert_eq!(&src[r.range.clone()], "intro");
            assert_eq!(
                r.target(path).unwrap(),
                if i < 2 {
                    path
                } else {
                    Path::new("docs/chapter.adoc")
                }
            );
        }
    }

    #[test]
    fn anchor_spellings() {
        let src = "= Book\n\n[#one]\n== One\n\n[id=\"two\"]\nText\n\nSome anchor:three[third] and [[four]] here.";
        let s = Symbols::parse(src);
        for id in ["one", "two", "three", "four"] {
            assert!(
                s.definitions
                    .iter()
                    .any(|d| d.id == id && &src[d.range.clone()] == id),
                "{id} {s:?}"
            );
        }
    }
}
