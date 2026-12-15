//! Playbooks are data only. Resolve local worktrees without evaluating extensions.
use super::{Catalog, attributes, local, yaml};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub location: String,
    pub branches: Vec<String>,
    pub tags: Vec<String>,
    pub roots: Vec<PathBuf>,
    pub remote: bool,
}

fn list(v: &Value) -> Vec<String> {
    if let Some(a) = v.as_array() {
        return a
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect();
    }
    let Some(s) = v.as_str() else { return vec![] };
    let mut result = vec![];
    let mut depth = 0usize;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '{' | '[' | '(' => depth += 1,
            '}' | ']' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                result.push(s[start..i].trim().into());
                start = i + 1
            }
            _ => {}
        }
    }
    result.push(s[start..].trim().into());
    result
}

fn segment(pattern: &str) -> Option<globset::GlobMatcher> {
    if pattern.contains("**") || pattern.len() > 1024 {
        return None;
    }
    let mut glob = pattern.to_owned();
    if let Some((prefix, rest)) = pattern.split_once('{')
        && let Some((range, suffix)) = rest.split_once('}')
        && let Some((a, b)) = range.split_once("..")
    {
        let values = if let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.parse::<u32>()) {
            if a > b || b - a > 256 {
                return None;
            }
            (a..=b).map(|n| n.to_string()).collect::<Vec<_>>()
        } else if a.len() == 1 && b.len() == 1 && a <= b {
            (a.as_bytes()[0]..=b.as_bytes()[0])
                .map(|c| (c as char).to_string())
                .collect()
        } else {
            return None;
        };
        glob = format!("{prefix}{{{}}}{suffix}", values.join(","));
    }
    globset::Glob::new(&glob).ok().map(|g| g.compile_matcher())
}

fn expand(
    base: &Path,
    pattern: &str,
    dirs: &mut BTreeSet<PathBuf>,
    budget: &mut usize,
) -> Option<BTreeSet<PathBuf>> {
    if !super::safe_relative(pattern) {
        return None;
    }
    let mut paths = BTreeSet::from([base.to_owned()]);
    for part in pattern.split('/') {
        if part == "." {
            continue;
        }
        let mut next = BTreeSet::new();
        let wildcard = part.contains(['*', '?', '[', '{']);
        let matcher = segment(part)?;
        for path in paths {
            dirs.insert(path.clone());
            if !wildcard {
                if let Some(d) = local(&path, part).filter(|p| p.is_dir()) {
                    next.insert(d);
                }
                continue;
            }
            for e in fs::read_dir(path).ok()?.flatten() {
                *budget = budget.checked_sub(1)?;
                let name = e.file_name();
                let Some(s) = name.to_str() else { continue };
                if s == ".git" || s.starts_with('.') && !part.starts_with('.') {
                    continue;
                }
                if e.file_type().is_ok_and(|t| t.is_dir()) && matcher.is_match(s) {
                    next.insert(e.path());
                }
            }
        }
        paths = next;
    }
    Some(paths)
}

fn source_dir(root: &Path, book: &Path, url: &str) -> Option<PathBuf> {
    if url.contains([':', '\\']) || url.starts_with('/') || url.is_empty() {
        return None;
    }
    let mut dir = book.parent()?.strip_prefix(root).ok()?.to_owned();
    for piece in url.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                if !dir.pop() {
                    return None;
                }
            }
            _ => dir.push(piece),
        }
    }
    if dir.as_os_str().is_empty() {
        Some(root.into())
    } else {
        local(root, &dir.to_str()?.replace('\\', "/")).filter(|p| p.is_dir())
    }
}

impl Catalog {
    pub(super) fn sources_from(
        &mut self,
        root: &Path,
        choice: Option<&str>,
        roots: &mut BTreeSet<PathBuf>,
    ) -> BTreeMap<String, String> {
        let mut attrs = BTreeMap::new();
        let book = if let Some(name) = choice {
            if !super::safe_relative(name) || !name.ends_with(".yml") && !name.ends_with(".yaml") {
                self.warnings
                    .push((root.join(".adoctra.toml"), "playbook · invalid path".into()));
                return attrs;
            }
            root.join(name)
        } else if let Some(book) = ["antora-playbook.yml", "antora-playbook.yaml"]
            .into_iter()
            .map(|s| root.join(s))
            .find(|p| p.is_file())
        {
            book
        } else {
            return attrs;
        };
        self.playbook = true;
        self.book = Some(book.clone());
        let name = book
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if !local(root, &name).is_some_and(|p| p.is_file()) {
            self.warnings.push((book, "playbook · unavailable".into()));
            return attrs;
        }
        self.directories.insert(book.parent().unwrap().into());
        let y = match yaml(&book) {
            Ok(v) => v,
            Err(e) => {
                self.warnings.push((book, e));
                return attrs;
            }
        };
        self.site_id = y["site"]["start_page"].as_str().map(String::from);
        attrs = attributes(&y);
        let Some(sources) = y["content"]["sources"].as_array().filter(|v| !v.is_empty()) else {
            self.warnings
                .push((book, "content.sources · expected a list".into()));
            return attrs;
        };
        let mut budget = 50000;
        for (i, src) in sources.iter().enumerate() {
            let Some(url) = src["url"].as_str() else {
                self.warnings
                    .push((book.clone(), format!("content.sources[{}].url", i + 1)));
                continue;
            };
            let remote = url.contains("://") || url.contains('@') && url.contains(':');
            let location = if remote {
                format!("Remote #{}", i + 1)
            } else {
                url.into()
            };
            let mut source = Source {
                location,
                branches: list(&src["branches"]),
                tags: list(&src["tags"]),
                remote,
                ..Default::default()
            };
            if remote {
                self.warnings
                    .push((book.clone(), format!("Offline · {}", source.location)));
            } else if let Some(base) = source_dir(root, &book, url) {
                self.directories.insert(base.clone());
                let patterns = if src.get("start_paths").is_some() {
                    list(&src["start_paths"])
                } else if let Some(path) = src.get("start_path") {
                    path.as_str()
                        .map(|v| vec![v.to_owned()])
                        .unwrap_or_default()
                } else {
                    vec![".".into()]
                };
                if patterns.is_empty()
                    || src.get("start_path").is_some() && src.get("start_paths").is_some()
                {
                    self.warnings
                        .push((book.clone(), "start_paths · invalid configuration".into()));
                }
                let mut selected = BTreeSet::new();
                for pattern in patterns {
                    let exclude = pattern.strip_prefix('!');
                    match expand(
                        &base,
                        exclude.unwrap_or(&pattern),
                        &mut self.directories,
                        &mut budget,
                    ) {
                        Some(paths) if exclude.is_some() => selected.retain(|p| !paths.contains(p)),
                        Some(paths) if !paths.is_empty() => selected.extend(paths),
                        _ => self
                            .warnings
                            .push((book.clone(), format!("start_path · {pattern}"))),
                    }
                }
                for dir in selected {
                    self.directories.insert(dir.clone());
                    if dir.join("antora.yml").is_file() {
                        roots.insert(dir.clone());
                        source.roots.push(dir);
                    } else {
                        self.warnings.push((
                            book.clone(),
                            format!(
                                "antora.yml · {}",
                                dir.strip_prefix(root).unwrap_or(&dir).display()
                            ),
                        ));
                    }
                }
            } else {
                self.warnings.push((book.clone(), format!("url · {url}")));
            }
            self.sources.push(source);
        }
        attrs
    }
}
