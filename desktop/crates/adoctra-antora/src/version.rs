use super::{Catalog, Component};
use std::cmp::Ordering;

fn semantic(s: &str) -> Option<semver::Version> {
    let s = s.strip_prefix('v').unwrap_or(s);
    let at = s.find(['-', '+']).unwrap_or(s.len());
    let suffix = match s[..at].matches('.').count() {
        0 => ".0.0",
        1 => ".0",
        _ => "",
    };
    semver::Version::parse(&format!("{}{suffix}{}", &s[..at], &s[at..])).ok()
}

fn compare(a: &str, b: &str) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    match (semantic(a), semantic(b)) {
        (Some(a), Some(b)) => a.cmp_precedence(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => a.cmp(b),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    MissingComponent,
    MissingVersion,
    Ambiguous,
    Offline,
}

impl Catalog {
    pub(super) fn index_versions(&mut self) {
        for (i, c) in self.components.iter().enumerate() {
            self.versions_by_name
                .entry(c.name.clone())
                .or_default()
                .push(i);
        }
        for ids in self.versions_by_name.values_mut() {
            ids.sort_by(|&a, &b| compare(&self.components[b].version, &self.components[a].version));
        }
    }

    pub fn versions(&self, name: &str) -> Vec<usize> {
        self.versions_by_name.get(name).cloned().unwrap_or_default()
    }

    pub fn select_version(&self, name: &str, version: Option<&str>) -> Result<usize, Resolution> {
        let Some(ids) = self.versions_by_name.get(name) else {
            return Err(if self.sources.iter().any(|s| s.remote) {
                Resolution::Offline
            } else {
                Resolution::MissingComponent
            });
        };
        let version = match version {
            Some(v) => v,
            None => {
                let latest = ids
                    .iter()
                    .copied()
                    .find(|&i| !self.components[i].prerelease)
                    .unwrap_or(ids[0]);
                &self.components[latest].version
            }
        };
        let mut matching = ids
            .iter()
            .copied()
            .filter(|&i| self.components[i].version == version);
        let index = matching.next().ok_or(Resolution::MissingVersion)?;
        if matching.next().is_some() {
            return Err(Resolution::Ambiguous);
        }
        Ok(index)
    }

    pub fn component_for(&self, current: usize, id: &str) -> Result<usize, Resolution> {
        let c = self
            .components
            .get(current)
            .ok_or(Resolution::MissingComponent)?;
        let (version, rest) = id.split_once('@').map_or((None, id), |(v, t)| (Some(v), t));
        let name = rest
            .split_once(':')
            .filter(|(_, r)| r.contains(':'))
            .map_or(c.name.as_str(), |(n, _)| n);
        if name == c.name && version.is_none() {
            return Ok(current);
        }
        self.select_version(name, version)
    }

    pub fn counterpart(&self, from: &std::path::Path, to: usize) -> Option<&std::path::PathBuf> {
        let item = self.items.get(from)?;
        if self.components.get(to)?.name != self.components[item.component].name
            || item.family != "page"
        {
            return None;
        }
        self.ids.get(&(
            to,
            item.module.clone(),
            item.family.clone(),
            item.file.clone(),
        ))
    }
}

impl Component {
    pub fn version_label(&self) -> String {
        if self.display_version.is_empty() {
            if self.version.is_empty() {
                "~".into()
            } else {
                self.version.clone()
            }
        } else {
            self.display_version.clone()
        }
    }
}
