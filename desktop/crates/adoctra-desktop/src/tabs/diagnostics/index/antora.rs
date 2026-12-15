//! Component-wide checks use the same token records as project diagnostics.
//! Only files from the local Antora catalog participate in the resource graph.
use super::{File, Index, Inventory, MAX_BYTES, Paths, Point, Record, Stamp, Target, document, tr};
use adoctra_antora::Catalog;
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Level {
    #[default]
    All,
    Error,
    Warning,
    Info,
}
impl std::fmt::Display for Level {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::All => tr("Все уровни", "All levels"),
            Self::Error => tr("Ошибки", "Errors"),
            Self::Warning => tr("Предупреждения", "Warnings"),
            Self::Info => tr("Сведения", "Info"),
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Config,
    Navigation,
    Link,
    Anchor,
    Duplicate,
    Cycle,
    Tag,
    Outside,
    Unused,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Config => tr("Конфигурация", "Configuration"),
            Self::Navigation => tr("Навигация", "Navigation"),
            Self::Link => tr("Ссылки и ресурсы", "Links and resources"),
            Self::Anchor => tr("Якоря", "Anchors"),
            Self::Duplicate => tr("Повторные ID", "Duplicate IDs"),
            Self::Cycle => tr("Циклы include", "Include cycles"),
            Self::Tag => tr("Теги include", "Include tags"),
            Self::Outside => tr("Вне меню", "Outside navigation"),
            Self::Unused => tr("Нет ссылок", "Unreferenced"),
        }
    }
}
#[derive(Debug, Clone)]
pub struct Finding {
    pub path: PathBuf,
    pub point: Point,
    pub module: String,
    pub level: Level,
    pub kind: Kind,
    pub message: String,
    pub raw: Option<String>,
}
#[derive(Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub partial: bool,
    index: Index,
}
pub type Buffers = BTreeMap<PathBuf, ((u64, u64), String)>;

fn read(path: &Path, buffers: &Buffers) -> Option<String> {
    if let Some((_, s)) = buffers.get(path) {
        return Some(s.clone());
    }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file()
        || meta.len() > MAX_BYTES
        || adoctra_host::canonicalize(path).ok()?.as_path() != path
    {
        return None;
    }
    File::version_text(&std::fs::read(path).ok()?).ok()
}

fn requested(raw: &str) -> impl Iterator<Item = &str> {
    raw.split_once('[')
        .map(|p| p.1)
        .unwrap_or_default()
        .trim_end_matches(']')
        .split(',')
        .filter_map(|attr| {
            let (k, v) = attr.trim().split_once('=')?;
            matches!(k.trim(), "tag" | "tags").then_some(v.trim().trim_matches(['"', '\'']))
        })
        .flat_map(|v| v.split(';'))
        .map(str::trim)
        .filter(|v| !v.is_empty() && !v.starts_with('!') && !v.contains(['*', '{']))
}

fn tags(s: &str) -> HashSet<String> {
    s.lines()
        .filter_map(|l| {
            let (prefix, tail) = l.split_once("tag::")?;
            if prefix.ends_with(|c: char| c.is_alphanumeric()) {
                return None;
            }
            let (name, _) = tail.split_once("[]")?;
            (!name.is_empty()).then(|| name.to_owned())
        })
        .collect()
}

// Iterative DFS avoids a call stack proportional to the number of includes.
fn back_edges(index: &Index) -> HashSet<(&Path, &Path)> {
    let mut done = HashSet::new();
    let mut active = HashSet::new();
    let mut edges = HashSet::new();
    for root in index.records.keys() {
        let mut stack = vec![(root.as_path(), 0)];
        while let Some((p, i)) = stack.pop() {
            if done.contains(p) {
                continue;
            }
            active.insert(p);
            if let Some(q) = index.records.get(p).and_then(|(_, r)| r.includes.get(i)) {
                stack.push((p, i + 1));
                if active.contains(q.as_path()) {
                    edges.insert((p, q.as_path()));
                } else if !done.contains(q.as_path()) {
                    stack.push((q.as_path(), 0))
                }
            } else {
                active.remove(p);
                done.insert(p);
            }
        }
    }
    edges
}

fn nav_errors(src: &str) -> Vec<(usize, &'static str)> {
    let mut previous = 0;
    let mut errors = vec![];
    for (line, raw) in src.lines().enumerate() {
        let raw = raw.trim();
        if raw.starts_with('.') {
            previous = 0;
        }
        let depth = raw.bytes().take_while(|b| *b == b'*').count();
        if depth == 0 {
            continue;
        }
        if depth > previous + 1 {
            errors.push((line, tr("Пропущен уровень меню", "Skipped menu level")));
        }
        previous = depth;
        let item = raw[depth..].trim();
        if item.is_empty() {
            errors.push((line, tr("Пустой пункт меню", "Empty menu item")));
        } else if let Some(id) = item.strip_prefix("xref:")
            && !id
                .split_once('[')
                .is_some_and(|(target, caption)| !target.is_empty() && caption.contains(']'))
        {
            errors.push((line, tr("Неполная ссылка xref", "Incomplete xref")));
        }
    }
    errors
}

fn configuration_line(p: &Path, msg: &str) -> usize {
    let Some(s) = read(p, &Buffers::new()) else {
        return 0;
    };
    if let Some((key, value)) = msg.split_once(" · ") {
        return s
            .lines()
            .position(|l| l.contains(value))
            .or_else(|| {
                s.lines()
                    .position(|l| l.trim_start().starts_with(&format!("{key}:")))
            })
            .unwrap_or_default();
    }
    msg.split_once("line ")
        .and_then(|(_, v)| {
            v.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<usize>()
                .ok()
        })
        .unwrap_or_default()
        .saturating_sub(1)
}

impl Report {
    pub fn check(
        &self,
        cat: Arc<Catalog>,
        root: &Path,
        buffers: Buffers,
        token: &Weak<()>,
    ) -> Option<Self> {
        use Kind::*;
        use Level::*;
        let same = self.index.catalog.as_ref().is_some_and(|c| {
            Arc::ptr_eq(c, &cat)
                || (c.components == cat.components && c.items.keys().eq(cat.items.keys()))
        });
        let mut index = Index::with_catalog(Some(cat.clone()));
        index.inventory = Arc::new(Inventory {
            files: cat.items.keys().cloned().collect(),
            ..Default::default()
        });
        let mut menu = Paths::new();
        let mut used = Paths::new();
        let mut partial = false;
        let mut findings = Vec::new();
        let mut emit = |p: &Path,
                        point: Point,
                        level: Level,
                        kind: Kind,
                        message: String,
                        raw: Option<String>| {
            if findings.len() >= 5000 {
                return;
            }
            let module = cat
                .items
                .get(p)
                .map(|item| {
                    let c = &cat.components[item.component];
                    if cat.components.len() > 1 {
                        format!("{} {} · {}", c.name, c.version, item.module)
                    } else {
                        item.module.clone()
                    }
                })
                .unwrap_or_else(|| "Antora".into());
            findings.push(Finding {
                path: p.into(),
                point,
                module,
                level,
                kind,
                message,
                raw,
            });
        };
        for (p, msg) in &cat.warnings {
            if msg.starts_with("xref · ") {
                continue;
            }
            let level = if msg.starts_with("Offline") {
                partial = true;
                Info
            } else {
                Error
            };
            emit(
                p,
                (configuration_line(p, msg), 0),
                level,
                Config,
                msg.clone(),
                None,
            );
        }
        for (p, item) in &cat.items {
            token.upgrade()?;
            if !matches!(item.family.as_str(), "nav" | "page" | "partial" | "example")
                || (!document(p) && item.family != "nav")
            {
                continue;
            }
            if item.family == "nav" {
                if let Some(src) = read(p, &buffers) {
                    for (line, description) in nav_errors(&src) {
                        emit(
                            p,
                            (line, 0),
                            Error,
                            Navigation,
                            description.to_owned(),
                            None,
                        );
                    }
                } else {
                    partial = true;
                    continue;
                }
            }
            let stamp = if let Some((version, _)) = buffers.get(p) {
                Stamp::Open(*version)
            } else if let Ok(meta) = p.symlink_metadata()
                && let Ok(time) = meta.modified()
            {
                Stamp::Disk(time, meta.len())
            } else {
                partial = true;
                continue;
            };
            let previous = self
                .index
                .records
                .get(p)
                .filter(|(s, _)| same && s == &stamp);
            let record = if let Some((_, r)) = previous {
                r.clone()
            } else {
                let Some(src) = read(p, &buffers) else {
                    partial = true;
                    continue;
                };
                let Some(rec) = Record::parse(p, &src, None, Some(&cat)) else {
                    partial = true;
                    continue;
                };
                Arc::new(rec)
            };
            for q in &record.includes {
                index.parents.entry(q.clone()).or_default().push(p.clone());
            }
            index.records.insert(p.clone(), (stamp, record));
        }
        let cycles = back_edges(&index);
        let mut known_tags = BTreeMap::new();
        let mut offline = HashSet::new();
        for (p, (_, r)) in &index.records {
            token.upgrade()?;
            let nav = cat.items[p].family == "nav";
            for (point, target) in &r.links {
                let raw = r.macros.get(point);
                let kind = match target {
                    Target::Duplicate(_) => Duplicate,
                    Target::Reference(path, _) => {
                        used.insert(path.clone());
                        if nav {
                            menu.insert(path.clone());
                        }
                        Anchor
                    }
                    Target::Image(path) => {
                        used.insert(path.clone());
                        Link
                    }
                    Target::Unresolved(id) => {
                        if partial
                            && !cat.skip_cross_checks
                            && cat.component_for(cat.items[p].component, id)
                                == Err(adoctra_antora::Resolution::Offline)
                            && let Some((name, _)) = id
                                .split_once('@')
                                .map_or(id.as_str(), |(_, s)| s)
                                .split_once(':')
                            && offline.insert(name)
                        {
                            emit(
                                p,
                                *point,
                                Info,
                                Link,
                                ui_format!(
                                    "Компонент не проверен без сети · {name}",
                                    "Component not checked offline · {name}"
                                ),
                                None,
                            );
                        }
                        if nav { Navigation } else { Link }
                    }
                    Target::Include(path, _) => {
                        used.insert(path.clone());
                        let label = path.strip_prefix(root).unwrap_or(path).display();
                        if cycles.contains(&(p.as_path(), path.as_path())) {
                            emit(
                                p,
                                *point,
                                Error,
                                Cycle,
                                ui_format!(
                                    "Циклическое включение · {label}",
                                    "Include cycle · {label}"
                                ),
                                None,
                            );
                        }
                        for tag in raw.into_iter().flat_map(|s| requested(s)) {
                            let Some(known) = known_tags
                                .entry(path)
                                .or_insert_with(|| read(path, &buffers).map(|s| tags(&s)))
                            else {
                                partial = true;
                                continue;
                            };
                            if !known.contains(tag) {
                                emit(
                                    p,
                                    *point,
                                    Error,
                                    Tag,
                                    ui_format!(
                                        "Нет тега «{tag}» · {label}",
                                        "Missing tag “{tag}” · {label}"
                                    ),
                                    None,
                                );
                            }
                        }
                        Link
                    }
                };
                if let Some(message) = index.problem(root, p, target) {
                    emit(
                        p,
                        *point,
                        if kind == Duplicate { Warning } else { Error },
                        kind,
                        message,
                        raw.cloned(),
                    );
                }
            }
        }
        for (p, item) in &cat.items {
            token.upgrade()?;
            if item.family == "page" && !menu.contains(p) {
                emit(
                    p,
                    (0, 0),
                    Warning,
                    Outside,
                    tr("Страница вне меню", "Page outside navigation").into(),
                    None,
                );
            } else if !partial && !used.contains(p) {
                let (level, label) = match item.family.as_str() {
                    "image" => (Warning, tr("Изображение", "Image")),
                    "partial" => (Warning, tr("Фрагмент", "Partial")),
                    "example" => (Info, tr("Пример", "Example")),
                    "attachment" => (Info, tr("Вложение", "Attachment")),
                    _ => continue,
                };
                emit(p, (0, 0), level, Unused, label.into(), None);
            }
        }
        partial |= findings.len() >= 5000;
        findings.sort_by(|a, b| {
            (&a.module, a.kind, &a.path, a.point).cmp(&(&b.module, b.kind, &b.path, b.point))
        });
        Some(Self {
            index,
            findings,
            partial,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn antora_menu_diagnoses_malformed_items() {
        let errors =
            nav_errors(".Heading\n* Topic\n*** xref:missing.adoc[\n* \n* xref:valid.adoc[]");
        assert_eq!(
            errors.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            [2, 2, 3]
        );
    }

    #[test]
    fn antora_versioned_site_resolves_across_components() {
        let root = adoctra_host::canonicalize(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/antora-workspace"),
        )
        .unwrap();
        let cat = Arc::new(Catalog::discover(&root).unwrap());
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        let report = Report::default()
            .check(cat.clone(), &root, Buffers::new(), &token)
            .unwrap();
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        let src = "xref:bad::index.adoc[]\n\nxref:4@api::index.adoc[]";
        let drafts = Buffers::from([(cat.site_start.clone().unwrap(), ((3, 1), src.into()))]);
        let edited = report.check(cat, &root, drafts, &token).unwrap();
        assert_eq!(
            edited
                .findings
                .iter()
                .filter(|f| f.level == Level::Error)
                .count(),
            2
        );
        let mut cat = Catalog::discover(&root).unwrap();
        cat.skip_cross_checks = true;
        let drafts = Buffers::from([(
            cat.site_start.clone().unwrap(),
            ((3, 2), format!("{src}\n\nxref:missing.adoc[]")),
        )]);
        let report = edited.check(Arc::new(cat), &root, drafts, &token).unwrap();
        let errors = report
            .findings
            .iter()
            .filter(|f| f.level == Level::Error)
            .collect::<Vec<_>>();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.contains("missing.adoc"));
    }

    #[test]
    fn antora_sample_is_clean() {
        let root = adoctra_host::canonicalize(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/antora"),
        )
        .unwrap();
        let cat = Arc::new(Catalog::discover(&root).unwrap());
        let owner = Arc::new(());
        let report = Report::default()
            .check(cat, &root, Buffers::new(), &Arc::downgrade(&owner))
            .unwrap();
        assert!(!report.partial);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn antora_reports_cycles_unused_tags_and_live_references() {
        let tmp = tempfile::tempdir().unwrap();
        let root = adoctra_host::canonicalize(tmp.path()).unwrap();
        let module = root.join("modules/ROOT");
        let write = |p: &str, s: &str| {
            let path = module.join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, s).unwrap();
            path
        };
        fs::write(
            root.join("antora.yml"),
            "name: demo\nversion: ~\nnav: [modules/ROOT/nav.adoc]\nstart_page: wrong.adoc",
        )
        .unwrap();
        let nav = write("nav.adoc", "* xref:index.adoc[]\n* xref:missing.adoc[]");
        let src = "= Test\n\ninclude::partial$one.adoc[]\n\ninclude::example$file.rs[tags=ok;missing;!skip]\n\nxref:other.adoc#absent[See]\n\nimage::lost.svg[]\n\n[[again]]\nFirst\n\n[[again]]\nSecond\n\ninclude::partial$absent.adoc[opts=optional]";
        let page = write("pages/index.adoc", src);
        write("pages/other.adoc", "= Other");
        write("partials/one.adoc", "include::partial$two.adoc[]");
        write("partials/two.adoc", "include::partial$one.adoc[]");
        write("partials/unused.adoc", "unused");
        let file = write("examples/file.rs", "// tag::ok[]\nsample\n// end::ok[]");
        write("examples/unused.rs", "sample");
        write("images/unused.svg", "svg");
        write("attachments/unused.zip", "data");
        let c = Arc::new(Catalog::discover(&root).unwrap());
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        let report = Report::default()
            .check(c.clone(), &root, Buffers::new(), &token)
            .unwrap();
        let issues = &report.findings;
        assert!(!report.partial, "{issues:#?}");
        for kind in [
            Kind::Config,
            Kind::Cycle,
            Kind::Tag,
            Kind::Anchor,
            Kind::Duplicate,
            Kind::Link,
            Kind::Navigation,
            Kind::Outside,
        ] {
            assert_eq!(
                issues.iter().filter(|f| f.kind == kind).count(),
                1,
                "{kind:?} {issues:#?}"
            );
        }
        assert_eq!(issues.iter().filter(|f| f.kind == Kind::Unused).count(), 4);
        assert!(issues.iter().any(|f| f.path == nav && f.point.0 == 1));
        assert!(
            issues
                .iter()
                .any(|f| f.path == page && f.point.0 == 4 && f.message.contains("missing"))
        );
        let drafts = Buffers::from([
            (file, ((2, 1), "// tag::ok[]\n// tag::missing[]".into())),
            (
                nav,
                ((1, 3), "* xref:index.adoc[]\n* xref:other.adoc[]".into()),
            ),
        ]);
        let updated = report.check(c.clone(), &root, drafts, &token).unwrap();
        assert!(
            !updated
                .findings
                .iter()
                .any(|f| matches!(f.kind, Kind::Tag | Kind::Outside | Kind::Navigation))
        );
        drop(owner);
        assert!(report.check(c, &root, Buffers::new(), &token).is_none());
    }
}
