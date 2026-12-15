//! Read a local Antora workspace without executing a playbook or fetching sources.
mod playbook;
mod version;
pub use playbook::Source;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};
pub use version::Resolution;

#[derive(PartialEq, Debug, Clone, Default)]
pub struct Component {
    pub name: String,
    pub version: String,
    pub display_version: String,
    pub prerelease: bool,
    pub title: String,
    pub root: PathBuf,
    pub start: String,
    pub attributes: BTreeMap<String, String>,
    pub nav: Vec<PathBuf>,
}
#[derive(PartialEq, Debug, Clone)]
pub struct Item {
    pub component: usize,
    pub module: String,
    pub family: String,
    pub file: String,
    pub title: String,
    pub anchors: Vec<String>,
}
#[derive(PartialEq, Debug, Clone)]
pub struct Nav {
    pub raw: String,
    pub depth: usize,
    pub label: String,
    pub path: Option<PathBuf>,
    pub anchor: Option<String>,
    pub source: PathBuf,
    pub line: usize,
}
#[derive(Default, Debug, PartialEq)]
pub struct Catalog {
    pub components: Vec<Component>,
    pub items: BTreeMap<PathBuf, Item>,
    pub nav: Vec<Nav>,
    pub warnings: Vec<(PathBuf, String)>,
    pub directories: BTreeSet<PathBuf>,
    pub playbook: bool,
    pub skip_cross_checks: bool,
    pub book: Option<PathBuf>,
    pub site_id: Option<String>,
    pub site_start: Option<PathBuf>,
    pub sources: Vec<Source>,
    watched: BTreeMap<PathBuf, Option<(std::time::SystemTime, u64)>>,
    versions_by_name: BTreeMap<String, Vec<usize>>,
    ids: BTreeMap<(usize, String, String, String), PathBuf>,
}
fn text(p: &Path, limit: u64) -> Option<String> {
    let meta = p.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut s = String::new();
    fs::File::open(p)
        .ok()?
        .take(limit + 1)
        .read_to_string(&mut s)
        .ok()?;
    (s.len() <= limit as usize).then_some(s)
}
fn yaml(path: &Path) -> Result<Value, String> {
    serde_saphyr::from_str(&text(path, 1024 * 1024).ok_or("cannot read YAML (1 MiB limit)")?)
        .map_err(|e| e.to_string())
}
fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(true) => "true".into(),
        _ => String::new(),
    }
}
fn attributes(y: &Value) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    if let Some(attrs) = y["asciidoc"]["attributes"].as_object() {
        for (k, v) in attrs {
            let value = scalar(v);
            let name = if v == false {
                format!("{k}!")
            } else if value.ends_with('@') {
                format!("{k}@")
            } else {
                k.clone()
            };
            result.insert(name, value.strip_suffix('@').unwrap_or(&value).to_owned());
        }
    }
    result
}
fn safe_relative(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(['\\', ':'])
        && !s.starts_with('/')
        && !s.split('/').any(|p| matches!(p, ".." | ".git" | ""))
}
fn local(root: &Path, s: &str) -> Option<PathBuf> {
    if !safe_relative(s) {
        return None;
    }
    let mut path = root.to_owned();
    for part in s.split('/') {
        if part == "." {
            continue;
        }
        path.push(part);
        if path.symlink_metadata().ok()?.is_symlink() {
            return None;
        }
    }
    Some(path)
}
pub fn ancestor(doc: &Path) -> Option<PathBuf> {
    doc.parent()?
        .ancestors()
        .find(|p| p.join("antora.yml").is_file() && p.join("modules").is_dir())
        .map(Path::to_owned)
}

fn stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = path.symlink_metadata().ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl Catalog {
    /// Directory events are hints. Check actual files too, because edits in
    /// place need not change the modification time of the parent directory.
    pub fn changed_in(&self, dirs: &BTreeSet<PathBuf>) -> bool {
        self.watched.iter().any(|(path, before)| {
            (dirs.contains(path) || path.parent().is_some_and(|p| dirs.contains(p)))
                && stamp(path) != *before
        })
    }

    pub fn discover(root: &Path) -> Option<Self> {
        Self::discover_with(root, None)
    }

    pub fn discover_with(root: &Path, choice: Option<&str>) -> Option<Self> {
        Self::discover_options(root, choice, true)
    }
    pub fn discover_options(
        root: &Path,
        choice: Option<&str>,
        use_attributes: bool,
    ) -> Option<Self> {
        let mut catalog = Self::default();
        let mut roots = BTreeSet::new();
        let mut attrs = catalog.sources_from(root, choice, &mut roots);
        if !use_attributes {
            attrs.clear();
        }
        if !catalog.playbook || catalog.sources.is_empty() {
            for folder in [".", "docs", "documentation"] {
                if let Some(d) = local(root, folder)
                    && d.join("antora.yml").is_file()
                {
                    roots.insert(d);
                }
            }
        }
        if roots.is_empty() && !catalog.playbook {
            return None;
        }
        let mut remaining = 20000;
        let mut budget = 32 * 1024 * 1024;
        let mut starts = BTreeSet::new();
        for dir in roots {
            let file = dir.join("antora.yml");
            let y = match yaml(&file) {
                Ok(y) => y,
                Err(e) => {
                    catalog.warnings.push((file, e));
                    continue;
                }
            };
            let name = scalar(&y["name"]);
            if name.is_empty() || y.get("version").is_none() {
                catalog
                    .warnings
                    .push((file, "antora.yml · name / version".into()));
                continue;
            }
            let mut merged = attrs.clone();
            for (key, value) in attributes(&y) {
                let bare = key.trim_end_matches(['@', '!']);
                if !merged.contains_key(bare) && !merged.contains_key(&format!("{bare}!")) {
                    merged.remove(&format!("{bare}@"));
                    merged.insert(key, value);
                }
            }
            if y.get("nav").is_some_and(|v| {
                v.as_array()
                    .is_none_or(|a| a.iter().any(|entry| !entry.is_string()))
            }) {
                catalog
                    .warnings
                    .push((file.clone(), "nav · expected a list of paths".into()));
            }
            if y.get("start_page").is_some_and(|v| !v.is_string()) {
                catalog
                    .warnings
                    .push((file.clone(), "start_page · expected a page ID".into()));
            }
            let nav = y["nav"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .filter_map(|p| {
                    if let Some(path) = local(&dir, p).filter(|path| path.is_file()) {
                        Some(path)
                    } else {
                        catalog.warnings.push((file.clone(), format!("nav · {p}")));
                        None
                    }
                })
                .collect();
            let id = catalog.components.len();
            if y["start_page"].is_string() {
                starts.insert(id);
            }
            catalog.directories.insert(dir.clone());
            catalog.components.push(Component {
                name,
                title: scalar(&y["title"]),
                version: scalar(&y["version"]),
                display_version: scalar(&y["display_version"]),
                prerelease: y["prerelease"] == true
                    || y["prerelease"].as_str().is_some_and(|s| !s.is_empty()),
                start: y["start_page"].as_str().unwrap_or("ROOT:index.adoc").into(),
                attributes: merged,
                root: dir.clone(),
                nav,
            });
            let Some(modules) = local(&dir, "modules") else {
                catalog.warnings.push((file, "modules/".into()));
                continue;
            };
            let mut todo = vec![modules.clone()];
            while let Some(folder) = todo.pop() {
                catalog.directories.insert(folder.clone());
                let Ok(entries) = fs::read_dir(&folder) else {
                    continue;
                };
                for entry in entries.flatten() {
                    if remaining == 0 {
                        break;
                    }
                    remaining -= 1;
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    let path = entry.path();
                    if entry.file_name().to_string_lossy().starts_with('.') {
                        continue;
                    }
                    if kind.is_dir() {
                        todo.push(path);
                        continue;
                    }
                    if !kind.is_file() {
                        continue;
                    }
                    let rel = path
                        .strip_prefix(&modules)
                        .ok()?
                        .to_string_lossy()
                        .replace('\\', "/");
                    let Some((module, tail)) = rel.split_once('/') else {
                        continue;
                    };
                    let (family, file) = if let Some((folder, file)) = tail.split_once('/') {
                        match folder {
                            "pages" if file.ends_with(".adoc") => ("page", file),
                            "partials" => ("partial", file),
                            "examples" => ("example", file),
                            "images" => ("image", file),
                            "attachments" => ("attachment", file),
                            _ => continue,
                        }
                    } else if catalog.components[id].nav.contains(&path) {
                        ("nav", tail)
                    } else {
                        continue;
                    };
                    let mut item = Item {
                        component: id,
                        module: module.into(),
                        family: family.into(),
                        file: file.into(),
                        title: String::new(),
                        anchors: vec![],
                    };
                    if family == "page"
                        && let Some(s) = text(&path, budget.min(512 * 1024))
                    {
                        budget -= s.len() as u64;
                        for line in s.lines() {
                            if let Some(t) = line.strip_prefix("= ")
                                && item.title.is_empty()
                            {
                                item.title = t.into()
                            }
                            if let Some(a) = line
                                .strip_prefix("[[")
                                .or_else(|| line.strip_prefix("[#"))
                                .and_then(|v| v.split([']', ',']).next())
                                && !a.is_empty()
                            {
                                item.anchors.push(a.into());
                            }
                        }
                    }
                    catalog.ids.insert(
                        (id, module.into(), family.into(), file.into()),
                        path.clone(),
                    );
                    catalog.items.insert(path, item);
                }
                if remaining == 0 {
                    catalog.warnings.push((file.clone(), "20 000".into()));
                    break;
                }
            }
        }
        catalog.index_versions();
        if let Some(id) = &catalog.site_id
            && let Some(book) = &catalog.book
        {
            let (version, rest) = id
                .split_once('@')
                .map_or((None, id.as_str()), |(v, t)| (Some(v), t));
            catalog.site_start = rest.split_once(':').and_then(|(name, tail)| {
                let i = catalog.select_version(name, version).ok()?;
                if !tail.contains(':') {
                    return None;
                }
                catalog
                    .lookup(i, "ROOT", id, "page")
                    .filter(|p| catalog.items[*p].family == "page")
                    .cloned()
            });
            if catalog.site_start.is_none() {
                catalog
                    .warnings
                    .push((book.clone(), format!("site.start_page · {id}")));
            }
        }
        let mut seen = BTreeSet::new();
        for i in 0..catalog.components.len() {
            let component = &catalog.components[i];
            if !seen.insert((component.name.clone(), component.version.clone())) {
                catalog.warnings.push((
                    component.root.join("antora.yml"),
                    format!("duplicate · {}@{}", component.version, component.name),
                ));
            }
            if starts.contains(&i)
                && catalog
                    .lookup(i, "ROOT", &component.start, "page")
                    .is_none()
            {
                catalog.warnings.push((
                    component.root.join("antora.yml"),
                    format!("start_page · {}", component.start),
                ));
            }
            let files = catalog.components[i].nav.clone();
            for path in files {
                catalog.read_nav(i, path)
            }
        }
        catalog.directories.insert(root.into());
        for path in catalog.directories.iter().chain(catalog.items.keys()) {
            catalog.watched.insert(path.clone(), stamp(path));
        }
        for path in catalog
            .components
            .iter()
            .map(|c| c.root.join("antora.yml"))
            .chain(catalog.book.iter().cloned())
            .chain([root.join("antora.yml")])
        {
            catalog.watched.insert(path.clone(), stamp(&path));
        }
        Some(catalog)
    }
    fn read_nav(&mut self, component: usize, path: PathBuf) {
        let Some(s) = text(&path, 1024 * 1024) else {
            return;
        };
        self.items.entry(path.clone()).or_insert_with(|| Item {
            component,
            module: "ROOT".into(),
            family: "nav".into(),
            file: String::new(),
            title: String::new(),
            anchors: vec![],
        });
        let nodes = self.nav_nodes(&path, &s);
        for n in &nodes {
            if n.path.is_none()
                && let Some((id, _)) = n
                    .raw
                    .trim_start_matches('*')
                    .trim()
                    .strip_prefix("xref:")
                    .and_then(|v| v.split_once('['))
            {
                self.warnings.push((path.clone(), format!("xref · {id}")));
            }
        }
        self.nav.extend(nodes);
    }

    pub fn nav_nodes(&self, path: &Path, s: &str) -> Vec<Nav> {
        let mut nodes = Vec::new();
        for (line, raw) in s.lines().enumerate() {
            let raw = raw.trim();
            let depth = raw.bytes().take_while(|b| *b == b'*').count();
            let value = if depth > 0 {
                raw[depth..].trim()
            } else if let Some(title) = raw.strip_prefix('.') {
                title
            } else {
                continue;
            };
            let mut label = value.to_owned();
            let mut target = None;
            let mut anchor = None;
            if let Some((id, caption)) = value.strip_prefix("xref:").and_then(|s| s.split_once('['))
            {
                let (name, fragment) = id.split_once('#').unwrap_or((id, ""));
                if !fragment.is_empty() {
                    anchor = Some(fragment.into())
                }
                target = self.resolve(path, name, "page").cloned();
                let title = target
                    .as_ref()
                    .and_then(|p| self.items.get(p))
                    .map(|item| item.title.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                label = caption
                    .split(']')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(title)
                    .into();
            }
            nodes.push(Nav {
                raw: raw.into(),
                depth: depth.min(12),
                label,
                path: target,
                anchor,
                source: path.to_owned(),
                line,
            });
        }
        nodes
    }

    pub fn attributes(&self, path: &Path) -> BTreeMap<String, String> {
        let Some(item) = self.items.get(path) else {
            return BTreeMap::new();
        };
        let c = &self.components[item.component];
        let mut attrs = c.attributes.clone();
        for (k, v) in [
            ("page-component-name", &c.name),
            ("page-component-title", &c.title),
            ("page-version", &c.version),
            ("page-module", &item.module),
            ("page-relative-src-path", &item.file),
        ] {
            attrs.insert(k.into(), v.clone());
        }
        attrs.insert("env-antora".into(), String::new());
        attrs.insert("page-component-version".into(), c.version.clone());
        attrs
    }

    pub fn resolve(&self, path: &Path, id: &str, default: &str) -> Option<&PathBuf> {
        let item = self.items.get(path)?;
        self.lookup(item.component, &item.module, id, default)
    }

    pub fn lookup(
        &self,
        current: usize,
        module: &str,
        id: &str,
        default: &str,
    ) -> Option<&PathBuf> {
        self.ids
            .get(&self.coordinates(current, module, id, default)?)
    }

    /// Offer creation only for literal files in a known local module.
    pub fn missing_page(&self, source: &Path, id: &str) -> Option<PathBuf> {
        let here = self.items.get(source)?;
        let (component, module, family, file) =
            self.coordinates(here.component, &here.module, id.split('#').next()?, "page")?;
        if family != "page"
            || !file.ends_with(".adoc")
            || file.contains(['{', '}', '[', ']', '@', '$'])
            || module.starts_with('.')
            || module.contains(['/', '\\'])
        {
            return None;
        }
        let base = self.components[component].root.join("modules").join(module);
        if !self.directories.contains(&base) {
            return None;
        }
        let dest = base.join("pages").join(file);
        if self.items.contains_key(&dest)
            || !(dest.parent()? == base.join("pages") || self.directories.contains(dest.parent()?))
        {
            return None;
        }
        Some(dest)
    }

    fn coordinates(
        &self,
        current: usize,
        module: &str,
        id: &str,
        default: &str,
    ) -> Option<(usize, String, String, String)> {
        let rest = id.split_once('@').map_or(id, |(_, t)| t);
        // Accept xref::file.adoc like the editor's inline macro parser.
        // Keep component::file.adoc as an explicit reference to ROOT.
        let rest = rest
            .strip_prefix(':')
            .filter(|s| !s.contains(':'))
            .unwrap_or(rest);
        let mut parts = rest.rsplitn(3, ':');
        let tail = parts.next()?;
        let module = parts
            .next()
            .map(|m| if m.is_empty() { "ROOT" } else { m })
            .unwrap_or(module);
        let index = self.component_for(current, id).ok()?;
        let (family, file) = tail.split_once('$').unwrap_or((default, tail));
        let file = file.strip_prefix("./").unwrap_or(file);
        if !safe_relative(file) {
            return None;
        }
        Some((index, module.into(), family.into(), file.into()))
    }

    /// Resolve against the old catalog, then describe the same resource from
    /// the new location. Only literal references affected by the move change.
    pub fn moved_reference(
        &self,
        from: &Path,
        id: &str,
        kind: &str,
        old: &Path,
        new: &Path,
    ) -> Option<String> {
        let target = self.resolve(from, id, if kind == "image" { "image" } else { "page" })?;
        if old == new {
            return (target == old).then(|| id.to_owned());
        }
        if target != old && from != old {
            return None;
        }
        let mut moved = self.items.get(old)?.clone();
        let base = self.components.get(moved.component)?.root.join("modules");
        let mut parts = new.strip_prefix(base).ok()?.iter();
        let module = parts.next()?.to_str()?;
        parts.next()?;
        moved.file = parts.collect::<PathBuf>().to_str()?.replace('\\', "/");
        if module == moved.module {
            if target != old {
                return None;
            }
            let start = id.rfind([':', '$', '/']).map_or(0, |p| p + 1);
            return Some(format!("{}{}", &id[..start], new.file_name()?.to_str()?));
        }
        moved.module = module.into();
        let here = if from == old {
            &moved
        } else {
            self.items.get(from)?
        };
        let dest = if target == old {
            &moved
        } else {
            self.items.get(target)?
        };
        if from == old
            && target != old
            && (id.contains(':') || self.items.get(old)?.module != dest.module)
        {
            return None;
        }
        let result = self.resource_id(here, dest, kind, false)?;
        (result != id).then_some(result)
    }

    pub fn reference(&self, from: &Path, to: &Path, kind: &str) -> Option<String> {
        let id = self.resource_id(self.items.get(from)?, self.items.get(to)?, kind, false)?;
        if id.contains(['[', ']', '\n', '\r']) {
            return None;
        }
        let default = if kind == "image" { "image" } else { "page" };
        (self.resolve(from, &id, default)? == to).then_some(id)
    }

    fn resource_id(&self, here: &Item, item: &Item, kind: &str, qualified: bool) -> Option<String> {
        let family = match (kind, item.family.as_str()) {
            ("xref", "page") | ("image", "image") => String::new(),
            ("xref", "attachment") | ("include", "page" | "partial" | "example") => {
                format!("{}$", item.family)
            }
            _ => return None,
        };
        let c = &self.components[item.component];
        let prefix = if item.component != here.component {
            let v = if c.version.is_empty() && c.name != self.components[here.component].name {
                String::new()
            } else {
                format!("{}@", c.version)
            };
            format!("{v}{}:{}:", c.name, item.module)
        } else if item.module != here.module || qualified {
            format!("{}:", item.module)
        } else {
            String::new()
        };
        Some(format!("{prefix}{family}{}", item.file))
    }

    pub fn suggestions(&self, path: &Path, kind: &str, query: &str) -> Vec<(String, String)> {
        let Some(here) = self.items.get(path) else {
            return vec![];
        };
        if let Some((page, prefix)) = query.split_once('#')
            && kind == "xref"
        {
            return self
                .resolve(path, page, "page")
                .and_then(|p| self.items.get(p))
                .map(|item| {
                    item.anchors
                        .iter()
                        .filter(|id| id.starts_with(prefix))
                        .take(60)
                        .map(|id| (format!("{page}#{id}"), item.title.clone()))
                        .collect()
                })
                .unwrap_or_default();
        }
        let query = query.to_lowercase();
        let mut out = vec![];
        let current = &self.components[here.component];
        let mut prefixes = BTreeSet::new();
        let implicit: Vec<bool> = self
            .components
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if c.name == current.name {
                    i == here.component
                } else {
                    self.select_version(&c.name, None) == Ok(i)
                }
            })
            .collect();
        for item in self.items.values() {
            let Some(id) = self.resource_id(here, item, kind, query.contains(':')) else {
                continue;
            };
            let c = &self.components[item.component];
            let mut candidates = vec![id];
            if !query.is_empty() {
                let full = self.resource_id(here, item, kind, true).unwrap();
                let file = full.rsplit(':').next().unwrap();
                let module = if item.module == "ROOT" {
                    ""
                } else {
                    &item.module
                };
                let simple = format!("{}:{module}:{file}", c.name);
                if implicit[item.component] {
                    candidates.push(simple.clone());
                    if module.is_empty() {
                        candidates.push(format!("{}:ROOT:{file}", c.name));
                    }
                }
                if !c.version.is_empty() {
                    candidates.push(format!("{}@{simple}", c.version));
                    if c.name == self.components[here.component].name {
                        candidates.push(format!("{}@{}:{file}", c.version, item.module));
                        if item.module == here.module {
                            candidates.push(format!("{}@{file}", c.version));
                        }
                    }
                }
            }
            if let Some(id) = candidates
                .into_iter()
                .find(|id| id.to_lowercase().starts_with(&query))
            {
                if self.components.len() > 1
                    && !query.is_empty()
                    && let Some(rest) = id.get(query.len()..)
                    && let Some(pos) = rest.find(['@', ':'])
                {
                    prefixes.insert((id[..query.len() + pos + 1].to_owned(), String::new()));
                }
                out.push((id, item.title.chars().take(32).collect()));
                if out.len() == 60 {
                    break;
                }
            }
        }
        prefixes.into_iter().chain(out).take(60).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn write(root: &Path, s: &str, data: &str) {
        let path = root.join(s);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    #[test]
    fn component_catalog_and_navigation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert!(Catalog::discover(root).is_none());
        write(
            root,
            "docs/antora.yml",
            "name: demo\nversion: '1.0'\nnav: [modules/ROOT/menu.adoc]\nasciidoc:\n  attributes:\n    product: Widget\n    soft: Default@\n    unused: false",
        );
        write(
            root,
            "docs/modules/ROOT/menu.adoc",
            "* xref:index.adoc[]\n** xref:admin:install.adoc#start[Install]\n",
        );
        write(root, "docs/modules/ROOT/pages/index.adoc", "= Home");
        write(
            root,
            "docs/modules/admin/pages/install.adoc",
            "= Guide\n\n[[start]]\n== Start",
        );
        write(root, "docs/modules/admin/partials/p.adoc", "Part");
        write(root, "docs/modules/ROOT/examples/c.rs", "code");
        write(root, "docs/modules/ROOT/images/icon.svg", "svg");
        write(root, "docs/modules/ROOT/attachments/a.zip", "zip");
        let p = root.join("docs/modules/ROOT/pages/index.adoc");
        assert_eq!(ancestor(&p), Some(root.join("docs")));
        let c = Catalog::discover(root).unwrap();
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
        assert_eq!(c.nav[0].label, "Home");
        assert_eq!(c.nav[1].anchor.as_deref(), Some("start"));
        assert_eq!(c.nav[1].depth, 2);
        let attrs = c.attributes(&p);
        assert_eq!(attrs["product"], "Widget");
        assert_eq!(attrs["soft@"], "Default");
        assert!(attrs.contains_key("unused!"));
        for id in [
            "admin:install.adoc",
            "demo:admin:install.adoc",
            "1.0@demo:admin:page$install.adoc",
        ] {
            assert_eq!(c.resolve(&p, id, "page"), c.nav[1].path.as_ref());
        }
        for id in [
            "admin:partial$p.adoc",
            "example$c.rs",
            "image$icon.svg",
            "attachment$a.zip",
        ] {
            assert!(c.resolve(&p, id, "page").is_some())
        }
        for (kind, id) in [("image", "icon.svg"), ("include", "admin:partial$p.adoc")] {
            let target = c.resolve(&p, id, kind).unwrap();
            assert_eq!(c.reference(&p, target, kind).as_deref(), Some(id));
        }
        assert!(c.resolve(&p, "../antora.yml", "page").is_none());
        assert_eq!(
            c.suggestions(&p, "xref", "admin:install.adoc#s")[0].0,
            "admin:install.adoc#start"
        );
    }

    #[test]
    fn watcher_registration_does_not_invalidate_an_unchanged_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(root, "antora.yml", "name: demo\nversion: ~");
        write(root, "modules/ROOT/pages/a.adoc", "= A");
        let catalog = Catalog::discover(root).unwrap();
        assert!(!catalog.changed_in(&catalog.directories));
        write(root, "modules/ROOT/pages/a.adoc", "= New title");
        assert!(catalog.changed_in(&catalog.directories));
        assert!(!catalog.changed_in(&BTreeSet::from([root.to_owned()])));
    }

    #[test]
    fn navigation_uses_the_same_module_as_inline_xrefs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "antora.yml",
            "name: demo\nversion: ~\nnav: [modules/admin/nav.adoc]",
        );
        write(
            root,
            "modules/admin/nav.adoc",
            "* xref::install.adoc[]\n* xref:demo::install.adoc[]\n* xref::missing.adoc[]",
        );
        write(root, "modules/ROOT/pages/install.adoc", "= Home");
        write(root, "modules/admin/pages/install.adoc", "= Admin");
        let catalog = Catalog::discover(root).unwrap();
        assert_eq!(catalog.nav[0].label, "Admin");
        assert_eq!(catalog.nav[1].label, "Home");
        assert_eq!(catalog.warnings.len(), 1);
        assert!(catalog.warnings[0].1.contains("missing.adoc"));
    }

    #[test]
    fn versioned_workspace_uses_latest_stable_and_respects_selected_playbook() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../examples/antora-workspace")
            .canonicalize()
            .unwrap();
        let cat = Catalog::discover(&root).unwrap();
        assert!(cat.warnings.is_empty(), "{:?}", cat.warnings);
        let guide = root.join("guide/modules/ROOT/pages/index.adoc");
        let old = root.join("api-2.9/modules/ROOT/pages/index.adoc");
        let latest = root.join("api-2.10/modules/ROOT/pages/index.adoc");
        assert_eq!(cat.site_start.as_ref(), Some(&guide));
        assert_eq!(cat.attributes(&guide)["product"], "Adoctra");
        assert_eq!(
            cat.resolve(&guide, "api::index.adoc", "page"),
            Some(&latest)
        );
        assert_eq!(
            cat.resolve(&guide, "2.9@api::index.adoc", "page"),
            Some(&old)
        );
        assert_eq!(cat.resolve(&old, "index.adoc", "page"), Some(&old));
        assert_eq!(cat.resolve(&old, "2.10@index.adoc", "page"), Some(&latest));
        for id in [
            "api::index.adoc",
            "2.9@api::index.adoc",
            "2.9@api::index.adoc#setup",
        ] {
            assert!(
                cat.suggestions(&guide, "xref", id)
                    .iter()
                    .any(|(s, _)| s == id),
                "{id}"
            );
        }
        assert!(
            cat.suggestions(&guide, "xref", "2.9@a")
                .iter()
                .any(|(s, _)| s == "2.9@api:")
        );
        assert!(
            !Catalog::discover_options(&root, None, false)
                .unwrap()
                .attributes(&guide)
                .contains_key("product")
        );
        let legacy = Catalog::discover_with(&root, Some("legacy.yml")).unwrap();
        assert_eq!(legacy.site_start, Some(old));
        assert_eq!(legacy.components.len(), 2);
    }

    #[test]
    fn playbook_expands_globs_and_excludes_prereleases_from_default() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "config/site.yml",
            "content:\n  sources:\n  - url: ..\n    start_paths: 'docs/v{1..3}, docs/private, !docs/private'\n    branches: [main, stable]\n    tags: 'v*'\nasciidoc:\n  attributes:\n    hard: top\n    soft: top@",
        );
        for (dir, version) in [
            ("v1", "2.9"),
            ("v2", "2.10"),
            ("v3", "3.0"),
            ("private", "5"),
        ] {
            write(
                root,
                &format!("docs/{dir}/antora.yml"),
                &format!(
                    "name: api\nversion: '{version}'\nprerelease: {}\nasciidoc:\n  attributes:\n    hard: local\n    soft: local",
                    dir == "v3"
                ),
            );
            write(
                root,
                &format!("docs/{dir}/modules/ROOT/pages/index.adoc"),
                "= Start",
            );
        }
        let cat = Catalog::discover_with(root, Some("config/site.yml")).unwrap();
        assert!(cat.warnings.is_empty(), "{:?}", cat.warnings);
        assert_eq!(cat.components.len(), 3);
        assert_eq!(cat.sources[0].branches, ["main", "stable"]);
        let c = &cat.components[cat.select_version("api", None).unwrap()];
        assert_eq!(c.version, "2.10");
        assert_eq!(c.attributes["hard"], "top");
        assert_eq!(c.attributes["soft"], "local");
        assert_eq!(
            cat.select_version("api", Some("5")),
            Err(Resolution::MissingVersion)
        );
        assert_eq!(
            cat.select_version("foo", None),
            Err(Resolution::MissingComponent)
        );
        write(root, "docs/v3/antora.yml", "name: api\nversion: '2.10'");
        let cat = Catalog::discover_with(root, Some("config/site.yml")).unwrap();
        assert_eq!(cat.select_version("api", None), Err(Resolution::Ambiguous));
        assert!(cat.warnings.iter().any(|(_, s)| s.contains("duplicate")));
    }

    #[test]
    fn playbook_reads_only_local_components_and_treats_unknown_versions_as_unresolved() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "antora-playbook.yml",
            "content:\n  sources:\n  - url: .\n    start_paths: [one, two]\n  - url: https://example.invalid/repo.git\n",
        );
        for name in ["one", "two"] {
            write(
                root,
                &format!("{name}/antora.yml"),
                &format!("name: {name}\nversion: ~"),
            );
            write(
                root,
                &format!("{name}/modules/ROOT/pages/index.adoc"),
                "= Start",
            );
        }
        let c = Catalog::discover(root).unwrap();
        let path = root.join("one/modules/ROOT/pages/index.adoc");
        assert_eq!(c.components.len(), 2);
        assert_eq!(c.warnings.len(), 1);
        assert!(c.resolve(&path, "two::index.adoc", "page").is_some());
        assert!(c.resolve(&path, "3@two::index.adoc", "page").is_none());
    }
    #[cfg(unix)]
    #[test]
    fn ignores_symlinks_outside_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "antora.yml",
            "name: demo\nversion: ~\nnav: [modules/ROOT/nav.adoc]",
        );
        write(root, "modules/ROOT/pages/index.adoc", "= Start");
        std::os::unix::fs::symlink("/etc", root.join("modules/ROOT/examples")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("modules/ROOT/nav.adoc")).unwrap();
        let c = Catalog::discover(root).unwrap();
        assert_eq!(c.items.len(), 1);
        assert!(c.nav.is_empty());
    }
}
