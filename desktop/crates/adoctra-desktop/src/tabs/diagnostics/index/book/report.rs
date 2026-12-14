//! A one-shot inventory. Parse the main document first so included chapters
//! inherit its attributes and only active includes determine book membership.
use super::super::{Inventory, Target, document, target};
use super::*;
use adoctra_core::{MemoryResources, TokenKind};
use std::{cell::RefCell, path::PathBuf};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default, Debug)]
pub struct Report {
    pub documents: usize,
    pub words: usize,
    pub characters: usize,
    pub images: usize,
    pub unused: Vec<PathBuf>,
    pub outside: Option<Vec<PathBuf>>,
    pub edges: Vec<(PathBuf, &'static str, PathBuf)>,
    pub urls: Vec<(String, PathBuf, usize)>,
    pub partial: bool,
}

struct Includes<'a> {
    reader: &'a Reader<'a>,
    edges: RefCell<BTreeSet<(PathBuf, PathBuf)>>,
}
impl ResourceProvider for Includes<'_> {
    fn document_path(&self, name: &str) -> Option<String> {
        self.reader.document_path(name)
    }
    fn load(&self, req: ResourceRequest<'_>) -> ResourceResult<Resource> {
        let parent = req.referrer;
        let resource = self.reader.load(req)?;
        if let Some(path) = parent {
            self.edges
                .borrow_mut()
                .insert((path.into(), resource.name.clone().into()));
        }
        Ok(resource)
    }
}

struct Collect<'a> {
    report: &'a mut Report,
    sources: &'a SourceMap,
    base: &'a Path,
    used: &'a mut Paths,
}
impl Collect<'_> {
    fn link(&mut self, target: &str, span: Span) {
        if let Some(file) = self.sources.get(span.source_id)
            && let Some(pos) = file.position(span.start)
            && let Ok(mut url) = url::Url::parse(target)
            && matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
        {
            url.set_fragment(None);
            self.report
                .urls
                .push((url.into(), file.name().into(), pos.line - 1));
        }
    }
    fn image(&mut self, src: &str) {
        if let Some(p) = image_base(self.base, src) {
            self.used.insert(p);
        } else if src.contains('{') {
            self.report.partial = true;
        }
    }
}
impl visit::VisitorMut for Collect<'_> {
    fn enter_block(&mut self, block: &mut Block) -> bool {
        if let BlockKind::Image { src, .. } = &block.kind {
            self.image(src);
        }
        true
    }
    fn visit_inline(&mut self, inline: &mut Inline) {
        match inline {
            Inline::Image { image, .. } if !image.icon => self.image(&image.src),
            Inline::Link { target, span, .. } => self.link(target, *span),
            Inline::Substituted { parts, span, .. } => {
                for part in parts {
                    if let adoctra_core::AttributePart::OpenLink(link) = part {
                        self.link(&link.target.replace("&amp;", "&"), *span);
                    }
                }
            }
            _ => {}
        }
        visit::walk_inline_mut(self, inline);
    }
}

pub(in crate::tabs) fn scan(
    root: &Path,
    main: Option<&Path>,
    drafts: BTreeMap<PathBuf, String>,
    token: &Weak<()>,
) -> Option<Report> {
    let inventory = Inventory::read(root, token);
    token.upgrade()?;
    let docs: Paths = inventory
        .files
        .iter()
        .chain(drafts.keys())
        .filter(|p| document(p))
        .cloned()
        .collect();
    let images: Paths = inventory
        .files
        .iter()
        .filter(|p| crate::files::is_image(p))
        .cloned()
        .collect();
    let mut report = Report {
        images: images.len(),
        partial: inventory.incomplete,
        ..Default::default()
    };
    let mut used = Paths::new();
    let mut members = Paths::new();
    let reader = Reader {
        root,
        files: &inventory.files,
        base: root,
        token,
        partial: Cell::new(false),
        draft: &|p| drafts.get(p).cloned(),
    };
    for path in main.into_iter().chain(
        docs.iter()
            .map(PathBuf::as_path)
            .filter(|p| Some(*p) != main),
    ) {
        token.upgrade()?;
        let Some(src) = reader.text(path) else {
            report.partial = true;
            continue;
        };
        if docs.contains(path) {
            report.documents += 1;
            report.words += src.unicode_words().count();
            report.characters += src.graphemes(true).count();
        }
        if members.contains(path) {
            continue;
        }
        let book = Some(path) == main;
        let base = path.parent()?;
        let mut sources = SourceMap::new();
        sources.add(path.to_string_lossy().into_owned(), src);
        let scoped = Reader {
            base,
            partial: Cell::new(false),
            ..reader
        };
        let includes = Includes {
            reader: &scoped,
            edges: Default::default(),
        };
        let isolated = MemoryResources::new();
        let provider: &dyn ResourceProvider = if book { &includes } else { &isolated };
        let Ok(mut parsed) =
            adoctra_core::parse_resource(&mut sources, &Default::default(), provider)
        else {
            report.partial = true;
            continue;
        };
        if book {
            for file in (0..).map_while(|i| sources.get(SourceId(i))) {
                members.insert(file.name().into());
            }
            report.partial |= scoped.partial.get()
                || parsed.diagnostics.iter().any(|d| {
                    d.message.starts_with("maximum include")
                        || d.message.starts_with("include failed")
                        || d.message.starts_with("cyclic include")
                });
            for (from, to) in includes.edges.into_inner() {
                report.edges.push((from, "include", to));
            }
        }
        for t in &parsed.tokens {
            if !matches!(
                t.kind,
                TokenKind::CrossReference | TokenKind::InlineMacro | TokenKind::IncludeDirective
            ) {
                continue;
            }
            let Some(file) = sources.get(t.span.source_id) else {
                continue;
            };
            let from = PathBuf::from(file.name());
            let Some(raw) = sources.slice(t.span) else {
                continue;
            };
            let (kind, to) = match target(path, raw.trim(), None) {
                Some(Target::Include(p, _)) if !book => ("include", p),
                Some(Target::Reference(p, _)) if p != from && p != path => ("xref", p),
                _ => continue,
            };
            if docs.contains(&to) {
                report.edges.push((from, kind, to));
            }
        }
        let mut collect = Collect {
            report: &mut report,
            base,
            sources: &sources,
            used: &mut used,
        };
        visit::walk_document_mut(&mut collect, &mut parsed.document);
    }
    if main.is_some_and(|p| members.contains(p)) {
        report.outside = Some(docs.difference(&members).cloned().collect());
    }
    report.unused = images.difference(&used).cloned().collect();
    report.edges.sort();
    report.edges.dedup();
    report.urls.sort();
    report.urls.dedup_by(|a, b| a.0 == b.0);
    Some(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::Arc};

    #[test]
    fn book_uses_nested_drafts_and_active_conditions_and_counts_sources_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let main = root.join("main.adoc");
        let chapter = root.join("chapters/one.adoc");
        let sub = root.join("chapters/sub.adoc");
        let orphan = root.join("extra.adoc");
        fs::create_dir(root.join("chapters")).unwrap();
        fs::create_dir(root.join("img")).unwrap();
        for name in ["used", "inline", "unused", "extra"] {
            fs::write(root.join(format!("img/{name}.png")), "").unwrap();
        }
        let book = "= Book\n:imagesdir: img\n:part: chapters\n\ninclude::{part}/one.adoc[]\n\nifdef::none[]\ninclude::extra.adoc[]\nendif::[]\n";
        let section = "== Тест\n\ninclude::sub.adoc[]\n";
        let src = "image::used.png[]\n\nText image:inline.png[] https://example.org/a#x[One]\n\nhttps://example.org/a#y[Two]\n";
        let extra = "image::img/extra.png[]\n\n----\nimage::img/unused.png[]\nhttps://example.org/code\n----\n";
        fs::write(&main, book).unwrap();
        fs::write(&chapter, "old").unwrap();
        fs::write(&sub, src).unwrap();
        fs::write(&orphan, extra).unwrap();
        let owner = Arc::new(());
        let r = scan(
            root,
            Some(&main),
            BTreeMap::from([(chapter.clone(), section.into())]),
            &Arc::downgrade(&owner),
        )
        .unwrap();
        assert_eq!(r.documents, 4);
        assert_eq!(
            r.words,
            [book, section, src, extra]
                .iter()
                .map(|s| s.unicode_words().count())
                .sum::<usize>()
        );
        assert_eq!(r.outside, Some(vec![orphan]), "{r:?}");
        assert_eq!(r.unused, vec![root.join("img/unused.png")], "{r:?}");
        assert_eq!(
            r.urls,
            vec![("https://example.org/a".into(), sub.clone(), 2)]
        );
        assert!(
            r.edges.contains(&(main, "include", chapter.clone())),
            "{r:?}"
        );
        assert!(r.edges.contains(&(chapter, "include", sub)));
        assert!(!r.partial);
    }

    #[test]
    fn standalone_links_are_not_book_membership_and_scans_are_cancellable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = root.join("a.adoc");
        let b = root.join("b.asc");
        fs::write(&a, "xref:b.asc#target[See]\n\ninclude::b.asc[]\n").unwrap();
        fs::write(&b, "[[target]]\nTest").unwrap();
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        let r = scan(root, None, Default::default(), &token).unwrap();
        assert_eq!(r.outside, None);
        assert_eq!(
            r.edges,
            vec![(a.clone(), "include", b.clone()), (a, "xref", b)]
        );
        drop(owner);
        assert!(scan(root, None, Default::default(), &token).is_none());
    }
}
