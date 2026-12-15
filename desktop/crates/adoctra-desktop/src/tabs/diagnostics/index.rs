//! Index individual files and overlay the configured book's semantic checks.
pub(in crate::tabs) mod antora;
pub(in crate::tabs) mod book;
use super::super::{
    project,
    project_search::{MAX_BYTES, document, image_base},
};
use super::{Paths, Spell, Version};
use crate::{
    analysis::{LineIndex, anchors::Symbols},
    files::File,
    i18n::tr,
};
use adoctra_core::{MemoryResources, SourceId, SourceMap, TokenKind, editor_view::EditorView};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::SystemTime,
};

type Point = (usize, usize);
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Issue {
    pub path: PathBuf,
    pub point: Point,
    pub message: String,
}
#[derive(Debug)]
enum Target {
    Include(PathBuf, bool),
    Image(PathBuf),
    Reference(PathBuf, String),
    Duplicate(String),
    Unresolved(String),
}
#[derive(Debug, Default)]
struct Record {
    draft: Option<String>,
    typos: Vec<(Point, String)>,
    ids: HashSet<String>,
    includes: Vec<PathBuf>,
    links: Vec<(Point, Target)>,
    macros: BTreeMap<Point, String>,
}
fn target(path: &Path, raw: &str, images: Option<&Path>) -> Option<Target> {
    let base = path.parent()?;
    let arg = |s: &str| s.split_once('[').map(|(name, _)| name.trim().to_owned());
    if let Some(s) = raw.strip_prefix("include::") {
        let (name, opts) = s.split_once('[')?;
        let optional = opts
            .split([',', ']', '=', '"', '\''])
            .any(|s| matches!(s.trim(), "optional" | "%optional"));
        return Some(Target::Include(image_base(base, name.trim())?, optional));
    }
    if let Some(s) = raw
        .strip_prefix("image::")
        .or_else(|| raw.strip_prefix("image:"))
    {
        return Some(Target::Image(image_base(images?, &arg(s)?)?));
    }
    let name = if let Some(s) = raw.strip_prefix("xref:") {
        arg(s)?
    } else {
        raw.strip_prefix("<<")?
            .strip_suffix(">>")?
            .split(',')
            .next()?
            .trim()
            .to_owned()
    };
    if name.contains(['{', '}']) {
        return None;
    }
    let (file, id) = match name.split_once('#') {
        Some(pair) => pair,
        None if document(Path::new(&name)) => (name.as_str(), ""),
        None => ("", name.as_str()),
    };
    let dest = if file.is_empty() {
        path.to_owned()
    } else {
        let mut p = image_base(base, file)?;
        if p.extension().is_none() {
            p.set_extension("adoc");
        }
        p
    };
    Some(Target::Reference(dest, id.trim().to_owned()))
}

fn catalog_target(
    c: &adoctra_antora::Catalog,
    path: &Path,
    raw: &str,
    doc: &adoctra_core::Document,
) -> Option<Target> {
    if raw.starts_with("<<") {
        return target(path, raw, None);
    }
    let (kind, rest) = raw.split_once(':')?;
    if !matches!(kind, "image" | "include" | "xref") {
        return None;
    }
    let (id, options) = rest.strip_prefix(':').unwrap_or(rest).split_once('[')?;
    let mut name = id.trim().to_owned();
    for _ in 0..8 {
        let Some(left) = name.find('{') else { break };
        let right = left + name[left..].find('}')?;
        name.replace_range(
            left..=right,
            doc.final_attributes.get(&name[left + 1..right])?,
        );
    }
    if name.contains("://") || name.starts_with("//") {
        return None;
    }
    let (file, anchor) = name.split_once('#').unwrap_or((&name, ""));
    if kind == "xref" && (file.is_empty() || !file.contains(['.', ':', '$'])) {
        return target(path, raw, None);
    }
    let optional = kind == "include"
        && options
            .split([',', ']', '=', '"', '\''])
            .any(|s| matches!(s.trim(), "optional" | "%optional"));
    let Some(p) = c.resolve(path, file, if kind == "image" { "image" } else { "page" }) else {
        return (!optional).then_some(Target::Unresolved(name));
    };
    let family = c.items.get(p)?.family.as_str();
    if !matches!(
        (kind, family),
        ("image", "image")
            | ("include", "page" | "partial" | "example")
            | ("xref", "page" | "attachment")
    ) {
        return (!optional).then_some(Target::Unresolved(name));
    }
    Some(match kind {
        "include" => Target::Include(p.clone(), optional),
        "image" => Target::Image(p.clone()),
        _ => Target::Reference(p.clone(), anchor.into()),
    })
}

impl Record {
    fn parse(
        path: &Path,
        src: &str,
        spell: Option<&Spell>,
        catalog: Option<&adoctra_antora::Catalog>,
    ) -> Option<Self> {
        let catalog = catalog.filter(|c| c.items.contains_key(path));
        let mut options = adoctra_core::ParseOptions::default();
        if let Some(c) = catalog {
            for (k, v) in c.attributes(path) {
                options.attributes.set(k, v);
            }
        }
        let mut sources = SourceMap::new();
        sources.add("document.adoc", src);
        let mut parsed =
            adoctra_core::parse_resource(&mut sources, &options, &MemoryResources::new()).ok()?;
        if let Some(spell) = spell {
            let mut input = crate::analysis::spelling_input(src, &parsed.tokens);
            let mut checker = spell.checker.clone();
            if let Some(words) = spell.ignored.get(path) {
                checker.terms.ignored = words.clone();
            }
            checker.check_limited(src, &mut input, 1001);
            let typos = input
                .marks
                .into_iter()
                .filter(|m| m.spelling)
                .map(|m| (m.start, m.message))
                .collect();
            return Some(Self {
                typos,
                ..Default::default()
            });
        }
        let view = EditorView::new(&mut parsed, src, SourceId(0));
        let index = LineIndex::new(src);
        let mut rec = Self::default();
        for d in Symbols::collect(src, &parsed, &view).definitions {
            if !rec.ids.insert(d.id.clone()) {
                rec.links
                    .push((index.position(src, d.range.start), Target::Duplicate(d.id)));
            }
        }
        rec.ids.extend(view.anchors.iter().map(|a| a.id.clone()));
        rec.ids.extend(view.outline.iter().map(|h| h.title.clone()));
        let base = path.parent()?;
        let mut images = Some(base.to_owned());
        for t in &parsed.tokens {
            if t.span.source_id != SourceId(0) {
                continue;
            }
            let Some(raw) = src.get(t.span.start..t.span.end) else {
                continue;
            };
            let raw = raw.trim();
            match t.kind {
                TokenKind::AttributeEntry => {
                    if let Some(dir) = raw.strip_prefix(":imagesdir:") {
                        images = image_base(base, dir.trim());
                    } else if matches!(raw, ":imagesdir!:" | ":!imagesdir:") {
                        images = Some(base.to_owned());
                    }
                }
                TokenKind::IncludeDirective
                | TokenKind::InlineMacro
                | TokenKind::BlockMacro
                | TokenKind::CrossReference => {
                    let link = if let Some(catalog) = catalog {
                        catalog_target(catalog, path, raw, &parsed.document)
                    } else {
                        target(path, raw, images.as_deref())
                    };
                    if let Some(link) = link {
                        if let Target::Include(p, _) = &link {
                            rec.includes.push(p.clone());
                        }
                        let point = index.position(src, t.span.start);
                        if catalog.is_some() {
                            rec.macros.insert(point, raw.to_owned());
                        }
                        rec.links.push((point, link));
                    }
                }
                _ => {}
            }
        }
        rec.links.sort_by_key(|(point, _)| *point);
        Some(rec)
    }
}

#[derive(Default, Debug)]
struct Inventory {
    files: Paths,
    dirs: Paths,
    incomplete: bool,
}
impl Inventory {
    fn read(root: &Path, token: &Weak<()>) -> Self {
        let mut inv = Inventory::default();
        inv.dirs.insert(root.into());
        let scan = project::scan_filtered(root.into(), token, |rel, dir| {
            if dir
                && matches!(
                    rel.file_name().and_then(|n| n.to_str()),
                    Some("target" | "node_modules" | ".venv")
                )
            {
                return false;
            }
            if dir {
                inv.dirs.insert(root.join(rel));
            } else {
                inv.files.insert(root.join(rel));
            }
            true
        });
        inv.incomplete = scan.incomplete;
        inv
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Stamp {
    Open(Version),
    Disk(SystemTime, u64),
}
#[derive(Default, Debug)]
pub struct Index {
    pub(super) catalog: Option<Arc<adoctra_antora::Catalog>>,
    inventory: Arc<Inventory>,
    records: BTreeMap<PathBuf, (Stamp, Arc<Record>)>,
    parents: BTreeMap<PathBuf, Vec<PathBuf>>,
    pub issues: Vec<Issue>,
    pub notice: Option<String>,
    pub skipped: usize,
    pub limited: bool,
}
pub(super) type Drafts = BTreeMap<PathBuf, (Version, Option<String>)>;
impl Index {
    pub(super) fn with_catalog(catalog: Option<Arc<adoctra_antora::Catalog>>) -> Self {
        Self {
            catalog,
            ..Default::default()
        }
    }
    pub fn dirs(&self) -> &Paths {
        &self.inventory.dirs
    }
    pub fn incomplete(&self) -> bool {
        self.inventory.incomplete || self.limited || self.skipped > 0
    }
    pub(super) fn build(
        &self,
        root: &Path,
        main: Option<&Path>,
        drafts: Drafts,
        dirty: &Paths,
        token: &Weak<()>,
    ) -> Option<Self> {
        self.build_with(root, main, drafts, dirty, token, None)
    }
    pub(super) fn build_with(
        &self,
        root: &Path,
        main: Option<&Path>,
        mut drafts: Drafts,
        dirty: &Paths,
        token: &Weak<()>,
        spell: Option<&Spell>,
    ) -> Option<Self> {
        let mut notice = None;
        if let Some(spell) = spell {
            if !spell.checker.enabled() {
                return Some(Self {
                    notice: Some(
                        tr(
                            "Включите словари в настройках редактора",
                            "Enable dictionaries in editor settings",
                        )
                        .into(),
                    ),
                    ..Default::default()
                });
            }
            let mut input = crate::analysis::Analysis::default();
            spell.checker.check("", &mut input);
            notice = input.marks.into_iter().next().map(|m| m.message);
        }
        // A regular file notification only invalidates that file. Directory
        // notifications (including watcher overflow) reconcile the tree.
        let incremental = !self.dirs().is_empty()
            && !self.inventory.incomplete
            && dirty.iter().all(|p| {
                self.inventory.files.contains(p) && p.symlink_metadata().is_ok_and(|m| m.is_file())
            });
        let inventory = if incremental {
            self.inventory.clone()
        } else {
            Arc::new(Inventory::read(root, token))
        };
        let mut next = Self {
            inventory,
            catalog: self.catalog.clone(),
            notice,
            ..Default::default()
        };
        let paths: Paths = next
            .inventory
            .files
            .iter()
            .filter(|p| document(p))
            .chain(drafts.keys())
            .cloned()
            .collect();
        for p in paths {
            token.upgrade()?;
            let old = self.records.get(&p);
            let draft = drafts.remove(&p);
            let entry = if let Some((version, src)) = draft {
                let stamp = Stamp::Open(version);
                old.filter(|(s, _)| *s == stamp)
                    .map(|(_, r)| r.clone())
                    .or_else(|| {
                        let text = src?;
                        let mut record = Record::parse(&p, &text, spell, self.catalog.as_deref())?;
                        if spell.is_none() {
                            record.draft = Some(text);
                        }
                        Some(Arc::new(record))
                    })
                    .map(|r| (stamp, r))
            } else if incremental
                && !dirty.contains(&p)
                && let Some((Stamp::Disk(time, len), r)) = old
            {
                Some((Stamp::Disk(*time, *len), r.clone()))
            } else {
                disk(&p, old, dirty.contains(&p), spell, self.catalog.as_deref())
            };
            if let Some(entry) = entry {
                for (point, message) in &entry.1.typos {
                    if next.issues.len() >= 1000 {
                        next.limited = true;
                        return Some(next);
                    }
                    next.issues.push(Issue {
                        path: p.clone(),
                        point: *point,
                        message: message.clone(),
                    });
                }
                for child in &entry.1.includes {
                    next.parents
                        .entry(child.clone())
                        .or_default()
                        .push(p.clone());
                }
                next.records.insert(p, entry);
            } else {
                next.skipped += 1;
            }
        }
        if spell.is_some() {
            return Some(next);
        }
        if let Some(c) = &self.catalog {
            for (p, msg) in c.warnings.iter().take(1000) {
                next.issues.push(Issue {
                    path: p.clone(),
                    point: (0, 0),
                    message: format!("Antora · {msg}"),
                });
            }
        }
        let mut members = Paths::new();
        if let Some(main) = main {
            let checked = book::check(&next, root, main, token)?;
            members = checked.members;
            next.skipped += usize::from(checked.partial);
            next.limited = checked.limited;
            next.issues.extend(checked.issues);
        }
        'files: for (path, (_, rec)) in &next.records {
            if members.contains(path) {
                continue;
            }
            token.upgrade()?;
            for (point, link) in &rec.links {
                if let Some(message) = next.problem(root, path, link) {
                    if next.issues.len() >= 1000 {
                        next.limited = true;
                        break 'files;
                    }
                    next.issues.push(Issue {
                        path: path.clone(),
                        point: *point,
                        message,
                    });
                }
            }
        }
        next.issues.sort();
        Some(next)
    }
    pub(super) fn cached(&self, p: &Path, v: Version) -> bool {
        self.records
            .get(p)
            .is_some_and(|(stamp, _)| *stamp == Stamp::Open(v))
    }
    fn problem(&self, root: &Path, source: &Path, target: &Target) -> Option<String> {
        if let Some(cat) = &self.catalog
            && cat.skip_cross_checks
            && let Some(item) = cat.items.get(source)
        {
            let name = &cat.components[item.component].name;
            let cross = match target {
                Target::Unresolved(id) => id
                    .split_once('@')
                    .map_or(id.as_str(), |(_, rest)| rest)
                    .split_once(':')
                    .is_some_and(|(n, r)| r.contains(':') && n != name),
                Target::Image(p) | Target::Include(p, _) | Target::Reference(p, _) => cat
                    .items
                    .get(p)
                    .is_some_and(|i| cat.components[i.component].name != *name),
                Target::Duplicate(_) => false,
            };
            if cross {
                return None;
            }
        }
        let path = match target {
            Target::Unresolved(id) => {
                if let Some(cat) = &self.catalog
                    && let Some(item) = cat.items.get(source)
                    && let Err(reason) = cat.component_for(item.component, id)
                {
                    use adoctra_antora::Resolution::*;
                    let label = match reason {
                        Offline => return None,
                        MissingVersion => tr("Нет версии компонента", "Missing component version"),
                        MissingComponent => tr("Нет компонента", "Missing component"),
                        Ambiguous => tr(
                            "Неоднозначная версия компонента",
                            "Ambiguous component version",
                        ),
                    };
                    return Some(format!("{label} · {id}"));
                }
                return Some(ui_format!(
                    "Не удалось разрешить ресурс Antora · {id}",
                    "Unresolved Antora resource · {id}"
                ));
            }
            Target::Duplicate(id) => {
                return Some(ui_format!(
                    "Повторный якорь «{id}»",
                    "Duplicate anchor “{id}”"
                ));
            }
            Target::Image(p) | Target::Include(p, _) | Target::Reference(p, _) => p,
        };
        let rel = path.strip_prefix(root).ok()?;
        if !self.inventory.files.contains(path) && !self.records.contains_key(path) {
            if self.inventory.incomplete {
                return None;
            }
            let label = match target {
                Target::Image(_) => tr("Нет изображения", "Missing image"),
                Target::Include(_, true) => return None,
                Target::Include(_, false) => tr("Нет включаемого файла", "Missing include"),
                _ => tr("Нет документа", "Missing document"),
            };
            return Some(format!("{label} · {}", rel.display()));
        }
        if let Target::Reference(_, id) = target
            && !id.is_empty()
            && self.records.contains_key(path)
            && !self.resolves(path, id, source == path)
        {
            return Some(ui_format!(
                "Якорь «{id}» не найден · {}",
                "Anchor “{id}” not found · {}",
                rel.display()
            ));
        }
        None
    }
    fn resolves(&self, path: &Path, id: &str, local: bool) -> bool {
        if self
            .records
            .get(path)
            .is_some_and(|(_, rec)| rec.ids.contains(id))
        {
            return true;
        }
        // An unqualified reference in a chapter can use anchors from a
        // containing book. Only ascend from this chapter, never from a sibling
        // that might also be included in an unrelated book.
        let mut pending = vec![path];
        let mut seen = HashSet::new();
        if local && self.parents.contains_key(path) {
            let mut cursor = 0;
            while let Some(&p) = pending.get(cursor) {
                cursor += 1;
                if seen.insert(p)
                    && let Some(parents) = self.parents.get(p)
                {
                    pending.extend(parents.iter().map(PathBuf::as_path));
                }
            }
            seen.clear();
        }
        while let Some(p) = pending.pop() {
            if !seen.insert(p) {
                continue;
            }
            let Some((_, rec)) = self.records.get(p) else {
                continue;
            };
            if rec.ids.contains(id) {
                return true;
            }
            pending.extend(rec.includes.iter().map(PathBuf::as_path));
        }
        false
    }
}
fn disk(
    path: &Path,
    old: Option<&(Stamp, Arc<Record>)>,
    changed: bool,
    spell: Option<&Spell>,
    catalog: Option<&adoctra_antora::Catalog>,
) -> Option<(Stamp, Arc<Record>)> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let stamp = Stamp::Disk(meta.modified().ok()?, meta.len());
    if !changed
        && let Some((s, r)) = old
        && *s == stamp
    {
        return Some((stamp, r.clone()));
    }
    let file = File::read(path.to_owned()).ok()?;
    Some((
        stamp,
        Arc::new(Record::parse(path, &file.saved, spell, catalog)?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn check(root: &Path) -> Index {
        let owner = Arc::new(());
        Index::default()
            .build(
                root,
                None,
                Default::default(),
                &Paths::new(),
                &Arc::downgrade(&owner),
            )
            .unwrap()
    }
    #[test]
    fn antora_catalog_distinguishes_valid_links_and_missing_resources() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../examples/antora")
            .canonicalize()
            .unwrap();
        let owner = Arc::new(());
        let index = Index::with_catalog(adoctra_antora::Catalog::discover(&root).map(Arc::new));
        let base = index
            .build(
                &root,
                None,
                Default::default(),
                &Paths::new(),
                &Arc::downgrade(&owner),
            )
            .unwrap();
        assert!(base.issues.is_empty(), "{:?}", base.issues);
        let draft = "xref:admin:settings.adoc#absent[]\n\ninclude::partial$lost.adoc[]\n\nimage::lost.svg[]\n\ninclude::partial$optional.adoc[opts=optional]";
        let drafts = BTreeMap::from([(
            root.join("modules/ROOT/pages/index.adoc"),
            ((1, 1), Some(draft.into())),
        )]);
        let result = base
            .build(&root, None, drafts, &Paths::new(), &Arc::downgrade(&owner))
            .unwrap();
        assert_eq!(result.issues.len(), 3, "{:?}", result.issues);
    }

    #[test]
    fn project_issues_are_grouped_and_have_unicode_positions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.adoc"),"= Book\n:imagesdir: img\n\ninclude::missing.adoc[]\n\nПривет <<absent>> xref:b.adoc#missing[] xref:lost.adoc[]\n\nimage::lost.png[]\n\n[[dup]]\nFirst\n\n[[dup]]\nSecond").unwrap();
        fs::write(root.join("b.adoc"), "[[dup]]\nПривет image:missing.svg[]").unwrap();
        let r = check(root);
        assert_eq!(
            r.issues.iter().map(|i| i.point).collect::<Vec<_>>(),
            vec![(3, 0), (5, 7), (5, 18), (5, 40), (7, 0), (12, 2), (1, 7)],
            "{:?}",
            r.issues
        );
        assert!(r.issues[4].message.contains("lost.png"));
        assert!(r.issues[6].path.ends_with("b.adoc"));
    }
    #[test]
    fn project_issues_resolve_includes_and_skip_examples_and_remote_resources() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/pic.png"), "").unwrap();
        fs::write(root.join("main.adoc"),"= Book\n:imagesdir: sub\n\ninclude::sub/part.adoc[]\n\ninclude::optional.adoc[opts=optional]\n\n<<intro>> <<sub/part#intro>> xref:sub/part.adoc#_details[]\n\nimage::pic.png[]\n\nimage:https://example.org/a.png[]\n\n// <<absent>>\n\n----\nimage::lost.png[]\n<<absent>>\n----").unwrap();
        fs::write(
            root.join("sub/part.adoc"),
            "== Details\n\n[[intro]]\nHello\n\ninclude::../main.adoc[]",
        )
        .unwrap();
        let r = check(root);
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert!(r.dirs().contains(&root.join("sub")));
    }
    #[test]
    fn project_issues_resolve_local_references_in_the_containing_book_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("book.adoc"),
            "[[book]]\nBook\n\ninclude::a.adoc[]\n\ninclude::b.adoc[]",
        )
        .unwrap();
        fs::write(
            root.join("a.adoc"),
            "<<book>> <<other>> <<unrelated>> xref:b.adoc#book[]",
        )
        .unwrap();
        fs::write(root.join("b.adoc"), "[[other]]\nChapter").unwrap();
        fs::write(
            root.join("another.adoc"),
            "[[unrelated]]\nAnother\n\ninclude::b.adoc[]",
        )
        .unwrap();
        let index = check(root);
        assert_eq!(index.issues.len(), 2, "{:?}", index.issues);
        assert!(index.issues[0].message.contains("unrelated"));
        assert!(index.issues[1].message.contains("book"));
    }
    #[test]
    fn project_issues_refresh_after_draft_close_and_disk_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let main = root.join("main.adoc");
        let part = root.join("part.adoc");
        fs::write(&main, "xref:part.adoc#ok[]").unwrap();
        fs::write(&part, "[[no]]\nText").unwrap();
        let r = check(root);
        assert_eq!(r.issues.len(), 1);
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        let draft = Drafts::from([(part.clone(), ((1, 2), Some("[[ok]]\nText".into())))]);
        let edited = r.build(root, None, draft, &Paths::new(), &token).unwrap();
        assert!(edited.issues.is_empty());
        assert!(Arc::ptr_eq(&edited.records[&main].1, &r.records[&main].1));
        let closed = edited
            .build(root, None, Default::default(), &Paths::new(), &token)
            .unwrap();
        assert_eq!(closed.issues.len(), 1);
        fs::write(&part, "[[ok]]\nText").unwrap();
        let fixed = closed
            .build(
                root,
                None,
                Default::default(),
                &Paths::from([part.clone()]),
                &token,
            )
            .unwrap();
        assert!(fixed.issues.is_empty());
        fs::remove_file(&part).unwrap();
        let deleted = fixed
            .build(root, None, Default::default(), &Paths::from([part]), &token)
            .unwrap();
        assert_eq!(deleted.issues.len(), 1);
        assert!(!deleted.issues[0].message.contains("ok"));
    }
}
