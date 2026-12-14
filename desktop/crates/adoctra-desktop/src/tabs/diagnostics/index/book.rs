//! Resolve the active book once, in reading order. Neither a chapter parsed in
//! isolation nor a union of all project IDs can represent conditional includes.
pub(in crate::tabs) mod report;
use super::{File, Index, Issue, MAX_BYTES, Paths, Target, image_base};
use adoctra_core::{
    Block, BlockKind, Inline, Resource, ResourceError, ResourceErrorKind, ResourceProvider,
    ResourceRequest, ResourceResult, SourceId, SourceMap, Span, visit,
};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Weak,
};

#[derive(Default)]
pub(super) struct Checked {
    pub members: Paths,
    pub issues: BTreeSet<Issue>,
    pub partial: bool,
    pub limited: bool,
}

struct Reader<'a> {
    root: &'a Path,
    files: &'a Paths,
    draft: &'a dyn Fn(&Path) -> Option<String>,
    base: &'a Path,
    token: &'a Weak<()>,
    partial: Cell<bool>,
}
impl Reader<'_> {
    fn text(&self, path: &Path) -> Option<String> {
        self.token.upgrade()?;
        if !path.starts_with(self.base) {
            return None;
        }
        if let Some(text) = (self.draft)(path) {
            return Some(text);
        }
        if !self.files.contains(path)
            || crate::tabs::manage::check_entry(self.root, path, false).is_err()
            || path.symlink_metadata().ok()?.len() > MAX_BYTES
        {
            return None;
        }
        Some(File::read(path.to_owned()).ok()?.saved)
    }
}
impl ResourceProvider for Reader<'_> {
    fn document_path(&self, name: &str) -> Option<String> {
        Some(adoctra_core::posixify_path(name))
    }
    fn load(&self, req: ResourceRequest<'_>) -> ResourceResult<Resource> {
        let missing = || ResourceError::new(ResourceErrorKind::NotFound, req.target, "missing");
        let parent = req
            .referrer
            .and_then(|p| Path::new(p).parent())
            .unwrap_or(self.base);
        let path = image_base(parent, req.target)
            .filter(|p| p.starts_with(self.base))
            .ok_or_else(missing)?;
        let text = self.text(&path).ok_or_else(|| {
            if self.files.contains(&path) {
                self.partial.set(true);
            }
            missing()
        })?;
        Ok(Resource {
            name: path.to_string_lossy().into_owned(),
            text,
        })
    }
}

struct Links<'a> {
    checked: Checked,
    index: &'a Index,
    root: &'a Path,
    base: &'a Path,
    sources: &'a SourceMap,
}
impl Links<'_> {
    fn report(&mut self, span: Span, message: String) {
        let Some(file) = self.sources.get(span.source_id) else {
            return;
        };
        let Some(pos) = file.position(span.start) else {
            return;
        };
        let path = Path::new(file.name());
        if !self.checked.members.contains(path) {
            return;
        }
        let issue = Issue {
            path: path.to_owned(),
            point: (pos.line - 1, pos.column - 1),
            message,
        };
        if self.checked.issues.len() < 1000 {
            self.checked.issues.insert(issue);
        } else if !self.checked.issues.contains(&issue) {
            self.checked.limited = true;
        }
    }
    fn missing_attribute(&mut self, span: Span, value: &str) -> bool {
        if let Some((_, rest)) = value.split_once('{')
            && let Some((name, _)) = rest.split_once('}')
            && !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        {
            self.report(
                span,
                ui_format!("Не задан атрибут «{name}»", "Undefined attribute “{name}”"),
            );
            return true;
        }
        false
    }
    fn link(&mut self, span: Span, target: Target) {
        let Some(file) = self.sources.get(span.source_id) else {
            return;
        };
        if let Some(message) = self
            .index
            .problem(self.root, Path::new(file.name()), &target)
        {
            self.report(span, message);
        }
    }
    fn image(&mut self, span: Span, src: &str) {
        if !self.missing_attribute(span, src)
            && let Some(path) = image_base(self.base, src)
        {
            self.link(span, Target::Image(path));
        }
    }
}
impl visit::VisitorMut for Links<'_> {
    fn enter_block(&mut self, block: &mut Block) -> bool {
        if let BlockKind::Image { src, .. } = &block.kind {
            self.image(block.span, src);
        }
        !self.checked.limited
    }
    fn visit_inline(&mut self, inline: &mut Inline) {
        match inline {
            Inline::Image { span, image } if !image.icon => self.image(*span, &image.src),
            Inline::CrossReference { span, xref, .. } => {
                if let Some(id) = xref.refid.as_deref()
                    && !self.missing_attribute(*span, id)
                    && xref.path.is_some()
                {
                    let name = id.split('#').next().unwrap_or_default();
                    if let Some(mut path) = image_base(self.base, name) {
                        // The core strips .adoc from a source reference, including
                        // names with dots such as guide.v2.adoc.
                        let source = path.with_added_extension("adoc");
                        if path.extension().is_none()
                            || (!self.index.inventory.files.contains(&path)
                                && (self.index.records.contains_key(&source)
                                    || self.index.inventory.files.contains(&source)))
                        {
                            path = source;
                        }
                        self.link(
                            *span,
                            Target::Reference(path, xref.fragment.clone().unwrap_or_default()),
                        );
                    }
                }
            }
            _ => {}
        }
        visit::walk_inline_mut(self, inline);
    }
}

pub(super) fn check(index: &Index, root: &Path, main: &Path, token: &Weak<()>) -> Option<Checked> {
    let base = main.parent()?;
    let reader = Reader {
        root,
        files: &index.inventory.files,
        draft: &|path| index.records.get(path).and_then(|(_, r)| r.draft.clone()),
        base,
        token,
        partial: Cell::new(false),
    };
    let Some(text) = reader.text(main) else {
        return Some(Checked {
            partial: true,
            ..Default::default()
        });
    };
    let mut sources = SourceMap::new();
    sources.add(main.to_string_lossy().into_owned(), text);
    let Ok(mut parsed) = adoctra_core::parse_resource(&mut sources, &Default::default(), &reader)
    else {
        return Some(Checked {
            partial: true,
            ..Default::default()
        });
    };
    token.upgrade()?;
    let mut checked = Checked {
        partial: reader.partial.get(),
        ..Default::default()
    };
    for file in (0..).map_while(|i| sources.get(SourceId(i))) {
        checked.members.insert(file.name().into());
    }
    let mut links = Links {
        checked,
        index,
        root,
        base,
        sources: &sources,
    };
    // A block diagnostic points at the heading or paragraph. The ID can
    // live in a separate metadata line, even in a different included file.
    let mut metadata = None;
    for d in parsed.diagnostics {
        let msg = d.message.as_str();
        let span = d.span;
        if msg.starts_with("maximum include depth")
            || msg.starts_with("maximum included byte count")
        {
            links.checked.partial = true;
            links.report(
                span,
                super::tr(
                    "Превышен лимит включений книги",
                    "Book include limit exceeded",
                )
                .into(),
            );
        } else if let Some(target) = msg.strip_prefix("cyclic include: ") {
            links.report(
                span,
                ui_format!(
                    "Циклическое включение · {target}",
                    "Cyclic include · {target}"
                ),
            );
        } else if msg.starts_with("id assigned to ")
            && let Some((_, id)) = msg.split_once(" already in use: ")
        {
            let blocks = metadata.get_or_insert_with(|| {
                parsed
                    .document
                    .flat_blocks()
                    .into_iter()
                    .filter_map(|b| Some(((b.span.source_id.0, b.span.start), b.meta_span?)))
                    .collect::<BTreeMap<_, _>>()
            });
            let mut location = blocks
                .get(&(span.source_id.0, span.start))
                .copied()
                .unwrap_or(span);
            if let Some(offset) = sources.slice(location).and_then(|s| s.find(id)) {
                location.start += offset;
            }
            links.link(location, Target::Duplicate(id.to_owned()));
        } else if let Some(id) = msg
            .strip_prefix("unresolved cross reference: '")
            .and_then(|s| s.strip_suffix('\''))
        {
            if !links.missing_attribute(span, id) {
                links.report(
                    span,
                    ui_format!(
                        "Якорь «{id}» не найден в книге",
                        "Anchor “{id}” not found in book"
                    ),
                );
            }
        } else if let Some(rest) = msg.strip_prefix("include failed (NotFound): ")
            && let Some(target) = rest.strip_suffix(": missing")
            && !links.missing_attribute(span, target)
            && let Some(parent) = sources
                .get(span.source_id)
                .and_then(|s| Path::new(s.name()).parent())
            && let Some(path) = image_base(parent, target)
        {
            links.link(span, Target::Include(path, false));
        }
    }
    visit::walk_document_mut(&mut links, &mut parsed.document);
    Some(links.checked)
}

#[cfg(test)]
mod tests {
    use super::super::Drafts;
    use super::*;
    use std::{fs, sync::Arc};
    fn run(root: &Path, drafts: Drafts) -> Index {
        let owner = Arc::new(());
        Index::default()
            .build(
                root,
                Some(&root.join("main.adoc")),
                drafts,
                &Paths::new(),
                &Arc::downgrade(&owner),
            )
            .unwrap()
    }
    #[test]
    fn configured_book_resolves_external_documents_and_tagged_includes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("main.adoc"),
            "= Book\n:guide: guide.v2.adoc\n\ninclude::part.adoc[tag=published]",
        )
        .unwrap();
        fs::write(root.join("guide.v2.adoc"), "[[intro]]\n== Intro").unwrap();
        fs::write(root.join("part.adoc"),"include::main.adoc[]\n\n// tag::published[]\nxref:{guide}#intro[]\n\nxref:{guide}#missing[]\n// end::published[]").unwrap();
        let result = run(root, Drafts::new());
        assert_eq!(result.issues.len(), 1, "{:?}", result.issues);
        assert!(result.issues[0].message.contains("missing"));
        assert_eq!(result.issues[0].point, (5, 0));
    }
    #[test]
    fn configured_book_reuses_open_main_and_checks_only_selected_lines() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let main = root.join("main.adoc");
        let chapter = root.join("part.adoc");
        fs::write(&main, "include::part.adoc[]").unwrap();
        fs::write(&chapter, "<<omitted>>\n\nТест <<bad>>").unwrap();
        let draft = "= Book\n:chapter: part\n\ninclude::{chapter}.adoc[lines=3]";
        let result = run(
            root,
            Drafts::from([(main.clone(), ((1, 1), Some(draft.into())))]),
        );
        assert_eq!(result.issues.len(), 1, "{:?}", result.issues);
        assert_eq!(result.issues[0].point, (2, 5));
        assert_eq!(result.issues[0].path, chapter);
        let token = Arc::new(());
        let fixed = result
            .build(
                root,
                Some(&main),
                Drafts::from([
                    (main.clone(), ((1, 1), None)),
                    (
                        chapter.clone(),
                        ((2, 1), Some("<<omitted>>\n\nИсправлено".into())),
                    ),
                ]),
                &Paths::new(),
                &Arc::downgrade(&token),
            )
            .unwrap();
        assert!(fixed.issues.is_empty(), "{:?}", fixed.issues);
        let standalone = fixed
            .build(
                root,
                None,
                Drafts::from([(main, ((1, 1), None)), (chapter, ((2, 1), None))]),
                &Paths::new(),
                &Arc::downgrade(&token),
            )
            .unwrap();
        assert_eq!(standalone.issues.len(), 1);
        assert!(standalone.issues[0].message.contains("omitted"));
    }

    #[test]
    fn configured_book_resolves_attributes_and_skips_inactive_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("chapters")).unwrap();
        fs::create_dir(root.join("images")).unwrap();
        fs::write(root.join("images/photo.png"), "").unwrap();
        fs::write(root.join("main.adoc"),"= Book\n:chap: chapters\n:imagesdir: images\n:pic: photo\n:dest: good\n\ninclude::{chap}/a.adoc[]\n\ninclude::{chap}/b.adoc[]\n\ninclude::{chap}/optional.adoc[opts=optional]").unwrap();
        fs::write(root.join("chapters/a.adoc"),"== First\n\n<<{dest}>> image:{pic}.png[]\n\nimage::{pic}.png[]\n\nifdef::hidden[]\n<<missing>>\n\ninclude::no.adoc[]\nendif::[]").unwrap();
        fs::write(root.join("chapters/b.adoc"), "[[good]]\n== Second").unwrap();
        fs::write(root.join("other.adoc"), "[[good]]\nHello").unwrap();
        let result = run(root, Drafts::new());
        assert!(
            result.issues.is_empty() && !result.incomplete(),
            "{:?}",
            result.issues
        );
    }
    #[test]
    fn configured_book_checks_cycles_and_duplicates_at_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("main.adoc"),
            "= Book\n:part: b\n\ninclude::a.adoc[]\n\ninclude::{part}.adoc[]",
        )
        .unwrap();
        fs::write(root.join("a.adoc"), "[[same]]\n== First").unwrap();
        fs::write(root.join("b.adoc"), "== Second").unwrap();
        let chapter = root.join("b.adoc");
        let draft = "// тест\n\n[[same]]\n== Second\n\ninclude::main.adoc[]";
        let result = run(
            root,
            Drafts::from([(chapter.clone(), ((1, 1), Some(draft.into())))]),
        );
        assert_eq!(result.issues.len(), 2, "{:?}", result.issues);
        assert!(result.issues.iter().all(|i| i.path == chapter));
        assert_eq!(result.issues[0].point, (2, 2), "{:?}", result.issues);
        assert!(result.issues[0].message.contains("same"));
        assert_eq!(result.issues[1].point, (5, 0));
        assert!(result.issues[1].message.contains("main.adoc"));
    }
    #[test]
    fn configured_book_reports_missing_attributes_targets_and_unrelated_anchors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("main.adoc"),
            "= Book\n:folder: docs\n:link: outside\n\ninclude::a.adoc[]",
        )
        .unwrap();
        fs::write(
            root.join("other.adoc"),
            "[[outside]]\nOther\n\ninclude::a.adoc[]",
        )
        .unwrap();
        fs::write(root.join("a.adoc"),"== First\n\nТест <<{link}>>\n\ninclude::{folder}/lost.adoc[]\n\nimage::{folder}/lost.png[]\n\nxref:{folder}/gone.adoc#none[]\n\ninclude::{unknown}/file.adoc[]\n\nimage:{pic}.png[]\n\nxref:{missing}[]").unwrap();
        let result = run(root, Drafts::new());
        let issues = &result.issues;
        assert_eq!(issues.len(), 7, "{issues:#?}");
        assert_eq!(issues[0].point, (2, 5));
        for (i, key) in [
            "outside",
            "lost.adoc",
            "lost.png",
            "gone.adoc",
            "unknown",
            "pic",
            "missing",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(issues[i].point.0, 2 * i + 2, "{issues:#?}");
            assert!(issues[i].message.contains(key), "{issues:#?}");
        }
    }
}
