//! Resolve only parser-recognized macros, once per source revision.
use super::{LineIndex, Run, TokenKind};
use adoctra_host::canonicalize;
use std::{
    collections::BTreeMap,
    ops::Range,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub line: usize,
    pub range: Range<usize>,
    pub target: Target,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Here(String, (usize, usize)),
    Document(PathBuf, Option<String>),
    Image(PathBuf),
}

impl Target {
    pub fn hint(&self) -> String {
        match self {
            Self::Here(id, (line, _)) => ui_format!("{id} · строка {}", "{id} · line {}", line + 1),
            Self::Document(path, Some(id)) => format!("{}#{id}", path.display()),
            Self::Document(path, None) | Self::Image(path) => path.display().to_string(),
        }
    }
}

pub(super) fn collect(
    text: &str,
    index: &LineIndex,
    runs: &[Run],
    locations: &BTreeMap<String, (usize, usize)>,
    path: Option<&Path>,
    images: &crate::resources::Images,
    doc: &adoctra_core::Document,
) -> Vec<Link> {
    let base = path.and_then(Path::parent);
    let root = std::cell::LazyCell::new(|| path.and_then(|p| canonicalize(p).ok()));
    let local = |name: &str, dir: &str, family: &str| {
        if let Some(catalog) = &images.antora {
            return catalog.resolve(path?, name, family).cloned();
        }
        let root = root.as_ref()?.parent()?;
        let mut path = root.to_owned();
        for part in [dir, name] {
            if part.contains(':') || part.starts_with(['/', '\\']) {
                return None;
            }
            path.push(part);
        }
        let path = canonicalize(&path).ok()?;
        (path.starts_with(root) && path.is_file()).then_some(path)
    };
    // Analysis already sorts the runs by source line for binary search.
    runs.iter()
        .filter_map(|run| {
            if !matches!(
                run.kind,
                TokenKind::CrossReference
                    | TokenKind::IncludeDirective
                    | TokenKind::InlineMacro
                    | TokenKind::BlockMacro
            ) {
                return None;
            }
            let start = index.starts[run.line];
            let raw = text
                .get(start + run.range.start..start + run.range.end)?
                .trim();
            let (kind, name) =
                if let Some(inner) = raw.strip_prefix("<<").and_then(|v| v.strip_suffix(">>")) {
                    ("xref", inner.split(',').next()?)
                } else {
                    let (kind, rest) = raw.split_once(':')?;
                    (
                        kind,
                        rest.strip_prefix(':').unwrap_or(rest).split_once('[')?.0,
                    )
                };
            let mut name = name.trim().to_owned();
            for _ in 0..8 {
                let Some(left) = name.find('{') else { break };
                let right = left + name[left..].find('}')?;
                let value = doc.final_attributes.get(&name[left + 1..right])?;
                name.replace_range(left..=right, value);
            }
            if name.is_empty() || name.contains('{') {
                return None;
            }
            let target = match kind {
                "image" => {
                    let dir = doc.attributes.get("imagesdir");
                    let path = images
                        .selected_path(base, &name, dir)
                        .map(Path::to_owned)
                        .or_else(|| local(&name, dir.unwrap_or_default(), "image"))?;
                    if !crate::files::is_image(&path) {
                        return None;
                    }
                    Target::Image(path)
                }
                "include" => Target::Document(local(&name, "", "page")?, None),
                "xref" => {
                    let (file, id) = match name.split_once('#') {
                        Some(pair) => pair,
                        None if name.ends_with(".adoc") || name.ends_with(".asciidoc") => {
                            (name.as_str(), "")
                        }
                        None => ("", name.as_str()),
                    };
                    if file.is_empty() {
                        Target::Here(id.into(), *locations.get(id)?)
                    } else {
                        let mut file = file.to_owned();
                        if Path::new(&file).extension().is_none() {
                            file.push_str(".adoc");
                        }
                        Target::Document(
                            local(&file, "", "page")?,
                            (!id.is_empty()).then(|| id.to_owned()),
                        )
                    }
                }
                _ => return None,
            };
            Some(Link {
                line: run.line,
                range: run.range.clone(),
                target,
            })
        })
        .collect()
}

// Only the preview receives these local fragment handles. A clicked handle
// is looked up against the same revision, never interpreted as a file path.
pub(super) fn antora_pages(
    doc: &mut adoctra_core::Document,
    sources: &adoctra_core::SourceMap,
    catalog: &adoctra_antora::Catalog,
) -> Vec<(PathBuf, Option<String>)> {
    use adoctra_core::{
        Inline,
        visit::{self, VisitorMut},
    };
    struct Resolve<'a> {
        sources: &'a adoctra_core::SourceMap,
        catalog: &'a adoctra_antora::Catalog,
        pages: Vec<(PathBuf, Option<String>)>,
    }
    impl VisitorMut for Resolve<'_> {
        fn visit_inline(&mut self, inline: &mut Inline) {
            if let Inline::CrossReference {
                xref,
                children,
                span,
            } = inline
                && let Some(src) = self.sources.get(span.source_id)
                && let Some(raw) = src.text().get(span.start..span.end)
                && let Some((id, _)) = raw.strip_prefix("xref:").and_then(|v| v.split_once('['))
                && let Some(path) = self.catalog.resolve(
                    Path::new(src.name()),
                    id.split('#').next().unwrap_or_default(),
                    "page",
                )
                && let Some(item) = self.catalog.items.get(path)
                && item.family == "page"
            {
                if raw.ends_with("[]") && !item.title.is_empty() {
                    *children = vec![Inline::Text {
                        value: item.title.clone(),
                        span: *span,
                    }];
                }
                xref.target = format!("#adoctra-page-{}", self.pages.len());
                self.pages.push((path.clone(), xref.fragment.clone()));
            }
            visit::walk_inline_mut(self, inline);
        }
    }
    let mut resolve = Resolve {
        sources,
        catalog,
        pages: vec![],
    };
    visit::walk_document_mut(&mut resolve, doc);
    resolve.pages
}
#[cfg(test)]
mod tests {
    #[test]
    fn source_links() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.adoc");
        let text = "= Book\n:imagesdir: img\n\ninclude::part.adoc[]\n\nimage::a.png[]\n\nПривет image:a.png[] xref:part.adoc#id[часть] <<here>> xref:_section[]\n\n[[here]]\n== Section\n\n// <<here>>\n\n----\n<<here>>\n----\n\n<<missing>>\n";
        std::fs::write(&path, text).unwrap();
        std::fs::write(dir.path().join("part.adoc"), "[[id]]\nText").unwrap();
        std::fs::create_dir(dir.path().join("img")).unwrap();
        std::fs::write(dir.path().join("img/a.png"), "").unwrap();
        let a = crate::analysis::analyze_file(text, Some(&path), Default::default());
        let labels: Vec<_> = a
            .links
            .iter()
            .map(|l| &text.lines().nth(l.line).unwrap()[l.range.clone()])
            .collect();
        assert_eq!(
            labels,
            [
                "include::part.adoc[]",
                "image::a.png[]",
                "image:a.png[]",
                "xref:part.adoc#id[часть]",
                "<<here>>"
            ]
        );
    }

    #[test]
    fn only_selected_images_can_escape_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("book");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("book.adoc");
        let external = dir.path().join("out.png");
        std::fs::write(&external, "").unwrap();
        let text = "image::../out.png[]\n\ninclude::../out.png[]\n\nxref:../out.png#id[] image:https://example.org/a.png[]";
        std::fs::write(&path, text).unwrap();
        let parse = |images| {
            crate::analysis::analyze_preview(text, Some(&path), Default::default(), images)
        };
        assert!(parse(Default::default()).links.is_empty());
        let mut images = crate::resources::Images::default();
        images
            .remember(Some(&path), None, "../out.png", &external)
            .unwrap();
        let a = parse(images);
        assert_eq!(a.links.len(), 1);
        assert!(matches!(a.links[0].target, super::Target::Image(_)));
    }
}
