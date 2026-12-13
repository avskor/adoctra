//! Masks are project-relative. A folder selected in the tree is a literal
//! path, never a pattern (names may contain commas and glob metacharacters).
use super::tr;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Filters {
    folder: Option<PathBuf>,
    include: GlobSet,
    exclude: GlobSet,
    excluded_dirs: GlobSet,
}

fn masks(value: &str, mut directories: Option<&mut GlobSetBuilder>) -> Result<GlobSet, String> {
    let mut set = GlobSetBuilder::new();
    if value.trim().is_empty() {
        return Ok(GlobSet::empty());
    }
    for item in value.split(',') {
        let item = item.trim().replace('\\', "/");
        let pattern = item.strip_prefix("./").unwrap_or(&item);
        if pattern.is_empty()
            || pattern.starts_with('/')
            || pattern.contains(':')
            || pattern.split('/').any(|p| p == "..")
        {
            return Err(tr(
                "Введите маски относительно папки проекта через запятую.",
                "Enter comma-separated masks relative to the project folder.",
            )
            .into());
        }
        let pattern = if pattern.ends_with('/') {
            format!("{pattern}**")
        } else if !item.contains('/') {
            format!("**/{pattern}")
        } else {
            pattern.to_owned()
        };
        let compile = |s: &str| {
            GlobBuilder::new(s)
                .literal_separator(true)
                .backslash_escape(false)
                .case_insensitive(cfg!(windows))
                .build()
                .map_err(|_| ui_format!("Неверная маска «{item}»", "Invalid mask “{item}”"))
        };
        set.add(compile(&pattern)?);
        if let Some(dirs) = directories.as_deref_mut()
            && let Some(prefix) = pattern.strip_suffix("/**")
        {
            dirs.add(compile(prefix)?);
        }
    }
    set.build().map_err(|e| e.to_string())
}

impl Filters {
    pub(super) fn new(
        folder: Option<PathBuf>,
        include: &str,
        exclude: &str,
    ) -> Result<Self, String> {
        let mut dirs = GlobSetBuilder::new();
        Ok(Self {
            folder,
            include: masks(include, None)?,
            exclude: masks(exclude, Some(&mut dirs))?,
            excluded_dirs: dirs.build().map_err(|e| e.to_string())?,
        })
    }

    pub(super) fn accepts(&self, relative: &Path, directory: bool) -> bool {
        if let Some(folder) = &self.folder
            && !(relative.starts_with(folder) && relative != folder
                || directory && folder.starts_with(relative))
        {
            return false;
        }
        if self.exclude.is_match(relative) {
            return false;
        }
        if directory {
            !self.excluded_dirs.is_match(relative)
        } else {
            self.include.is_empty() || self.include.is_match(relative)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project;
    use std::{fs, sync::Arc};

    #[test]
    fn masks_are_relative_and_exclusions_win() {
        let f = Filters::new(
            None,
            "*.adoc, *.asciidoc",
            r"build/**, **\generated\**, *.tmp.adoc",
        )
        .unwrap();
        for path in [
            "a.adoc",
            "docs/one.asciidoc",
            "docs/Раздел 1/кот.adoc",
            "docs/build/a.adoc",
        ] {
            assert!(f.accepts(Path::new(path), false), "{path}");
        }
        for path in [
            "a.txt",
            "build/a.adoc",
            "generated/one.adoc",
            "docs/generated/a.adoc",
            "docs/draft.tmp.adoc",
        ] {
            assert!(!f.accepts(Path::new(path), false), "{path}");
        }
        assert!(!f.accepts(Path::new("build"), true));
        assert!(!f.accepts(Path::new("docs/generated"), true));
        let f = Filters::new(None, "docs/*.adoc", "").unwrap();
        assert!(f.accepts(Path::new("docs/a.adoc"), false));
        assert!(!f.accepts(Path::new("docs/sub/a.adoc"), false));
        assert!(!f.accepts(Path::new("other/docs/a.adoc"), false));
    }

    #[test]
    fn literal_folder_intersects_globs_and_skips_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "docs/[a,b]/nested/one.adoc",
            "docs/[a,b]/skip/two.adoc",
            "docs/a/three.adoc",
            "other/four.adoc",
            "docs/[a,b]/note.txt",
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "test").unwrap();
        }
        let f = Filters::new(Some("docs/[a,b]".into()), "docs/**/*.adoc", "**/skip/").unwrap();
        let owner = Arc::new(());
        let scan = project::scan_filtered(root.to_owned(), &Arc::downgrade(&owner), |path, dir| {
            f.accepts(path, dir)
        });
        assert!(!scan.incomplete);
        assert_eq!(scan.paths, vec![root.join("docs/[a,b]/nested/one.adoc")]);
    }

    #[test]
    fn invalid_patterns_do_not_silently_broaden_search() {
        for value in ["../other", "/abs", "a,/", "[broken", "*.adoc,", " , "] {
            assert!(Filters::new(None, value, "").is_err(), "{value}");
            assert!(Filters::new(None, "", value).is_err(), "{value}");
        }
    }
}
