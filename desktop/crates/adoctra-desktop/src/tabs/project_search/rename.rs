//! Suggest edits only to the path component that was renamed. The tree
//! operation has already moved the file, so reconstruct pre-rename paths.
use super::{Action, Event, Query, Workspace, event, project, scan, tr};
use adoctra_core::{MemoryResources, SourceMap, TokenKind};
use iced::Task;
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(in crate::tabs) fn document(path: &Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|ext| {
            ["adoc", "asciidoc", "asc"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e))
        })
}

pub(super) struct Rename {
    old: PathBuf,
    new: PathBuf,
    directory: bool,
    catalog: Option<Arc<adoctra_antora::Catalog>>,
}

fn local(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with(['/', '\\'])
        && !value.contains([':', '{', '}', '\n', '\r'])
}

pub(in crate::tabs) fn image_base(parent: &Path, dir: &str) -> Option<PathBuf> {
    if !dir.is_empty() && !local(dir) {
        return None;
    }
    let mut path = parent.to_owned();
    for part in dir.split(['/', '\\']) {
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
    Some(path)
}

enum Kind {
    Directory,
    File,
    Xref,
    Short,
}

impl Kind {
    fn target<'a>(&self, suffix: &'a str) -> Option<&'a str> {
        match self {
            Self::Directory => Some(suffix),
            Self::File => Some(suffix.split_once('[')?.0),
            Self::Short => Some(
                suffix
                    .trim_end()
                    .strip_suffix(">>")?
                    .split(',')
                    .next()?
                    .split_once('#')?
                    .0,
            ),
            Self::Xref => {
                let name = suffix.split_once('[')?.0;
                match name.split_once('#') {
                    Some((path, _)) => Some(path),
                    None => document(Path::new(name)).then_some(name),
                }
            }
        }
    }
}

impl Rename {
    // Match paths by component, including ../ and ./, without rewriting
    // unrelated spelling, path separators, attributes, or anchor fragments.
    fn change(&self, base: &Path, target: &str, xref: bool) -> Option<(Range<usize>, String)> {
        if !local(target) {
            return None;
        }
        let mut path = base.to_owned();
        let mut edit = None;
        let mut start = 0;
        for part in target.split(['/', '\\']) {
            let end = start + part.len();
            match part {
                "" | "." => {}
                ".." => {
                    if !path.pop() {
                        return None;
                    }
                }
                _ => {
                    path.push(part);
                    let implicit = xref && end == target.len() && path.extension().is_none();
                    if implicit {
                        path.set_extension("adoc");
                    }
                    if path == self.old {
                        let name = if implicit
                            && self.new.extension().is_some_and(|e| e == "adoc")
                            && Path::new(self.new.file_stem()?).extension().is_none()
                        {
                            self.new.file_stem()?
                        } else {
                            self.new.file_name()?
                        };
                        edit = Some((start..end, name.to_str()?.to_owned()));
                    }
                }
            }
            start = end + 1;
        }
        let edit = edit?;
        if path != self.old && !(self.directory && path.starts_with(&self.old)) {
            return None;
        }
        Some(edit)
    }

    pub(super) fn edits(&self, file: &Path, source: &str) -> Vec<(Range<usize>, String)> {
        let mut edits = Vec::new();
        let original = project::relocate(file, &self.new, Some(&self.old)).unwrap();
        let Some(parent) = original.parent() else {
            return edits;
        };
        let Some(stem) = self.old.file_stem().and_then(|s| s.to_str()) else {
            return edits;
        };
        let catalog = self
            .catalog
            .as_ref()
            .filter(|c| c.items.contains_key(&original));
        if catalog.is_none() && !source.contains(stem) {
            return edits;
        }
        // Empty provider records include directives but never reads other
        // files, runs a diagram generator, or expands a nested document.
        let mut sources = SourceMap::new();
        sources.add("document.adoc", source);
        let mut options = adoctra_core::ParseOptions::default();
        if let Some(c) = catalog {
            for (key, value) in c.attributes(&original) {
                options.attributes.set(key, value);
            }
        }
        let Ok(parsed) =
            adoctra_core::parse_resource(&mut sources, &options, &MemoryResources::new())
        else {
            return edits;
        };
        let mut images = Some(parent.to_owned());
        for token in parsed.tokens {
            let span = token.span;
            let Some(raw) = source.get(span.start..span.end) else {
                continue;
            };
            let raw = raw.trim_start();
            // Keep each suffix through the end of the token so byte offsets
            // remain exact even for repeated text and multibyte filenames.
            let (base, suffix, kind) = match token.kind {
                TokenKind::AttributeEntry => {
                    if catalog.is_some() {
                        continue;
                    }
                    if raw.trim() == ":imagesdir!:" || raw.trim() == ":!imagesdir:" {
                        images = Some(parent.to_owned());
                        continue;
                    }
                    let Some(suffix) = raw.strip_prefix(":imagesdir:") else {
                        continue;
                    };
                    let dir = suffix.trim();
                    images = image_base(parent, dir);
                    if !self.directory {
                        continue;
                    }
                    (parent, suffix, Kind::Directory)
                }
                TokenKind::IncludeDirective
                | TokenKind::BlockMacro
                | TokenKind::InlineMacro
                | TokenKind::CrossReference => {
                    if let Some(s) = raw.strip_prefix("include::") {
                        (parent, s, Kind::File)
                    } else if let Some(s) = raw
                        .strip_prefix("image::")
                        .or_else(|| raw.strip_prefix("image:"))
                    {
                        let Some(base) = images.as_deref() else {
                            continue;
                        };
                        (base, s, Kind::File)
                    } else if let Some(s) = raw.strip_prefix("xref:") {
                        (parent, s, Kind::Xref)
                    } else if let Some(s) = raw.strip_prefix("<<") {
                        (parent, s, Kind::Short)
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };
            let suffix = suffix.trim_start();
            let target = if catalog.is_some() && raw.starts_with("xref:") {
                suffix
                    .split_once('[')
                    .and_then(|(id, _)| id.split('#').next())
                    .filter(|s| s.contains(['.', '$']))
            } else {
                kind.target(suffix)
            };
            let Some(target) = target else {
                continue;
            };
            if let Some(c) = catalog {
                let kind = if raw.starts_with("image:") {
                    "image"
                } else if raw.starts_with("include::") {
                    "include"
                } else if raw.starts_with("xref:") {
                    "xref"
                } else {
                    continue;
                };
                let id = target.trim_end();
                if let Some(name) = c.moved_reference(&original, id, kind, &self.old, &self.new) {
                    let offset = span.end - suffix.len();
                    edits.push((offset..offset + id.len(), name));
                }
                continue;
            }
            if self.old == self.new {
                continue;
            }
            if let Some((range, name)) = self.change(
                base,
                target.trim_end(),
                matches!(kind, Kind::Xref | Kind::Short),
            ) {
                let offset = span.end - suffix.len();
                edits.push((offset + range.start..offset + range.end, name));
            }
        }
        edits.sort_by_key(|(range, _)| range.start);
        edits.dedup_by_key(|(range, _)| range.start);
        edits
    }
}

impl Workspace {
    pub(in crate::tabs) fn check_antora_usages(
        &self,
        path: PathBuf,
        new: PathBuf,
        token: std::sync::Weak<()>,
    ) -> Task<Event> {
        let root = self.project.root.clone().unwrap();
        let buffers = self
            .tabs
            .iter()
            .filter_map(|t| Some((t.file.path.clone()?, t.text.clone())))
            .collect();
        let moving = path != new;
        let query = Query::Rename(Rename {
            old: path,
            new,
            directory: false,
            catalog: self.antora.catalog.clone(),
        });
        Task::perform(
            blocking::unblock(move || {
                let r = scan(root, buffers, query, Default::default(), &token);
                super::super::manage::Action::Count(
                    token,
                    r.hits.len(),
                    r.incomplete || r.limited || r.skipped > 0 || r.failure.is_some(),
                    r.hits
                        .iter()
                        .map(|h| {
                            if moving {
                                format!(
                                    "{}\n{} → {}",
                                    h.label,
                                    &h.excerpt[h.highlight.clone()],
                                    h.new_name.as_deref().unwrap_or_default()
                                )
                            } else {
                                format!("{}\n{}", h.label, h.excerpt)
                            }
                        })
                        .collect(),
                )
            }),
            Event::Manage,
        )
    }

    pub(in crate::tabs) fn suggest_references(
        &mut self,
        old: &Path,
        new: &Path,
        directory: bool,
    ) -> Task<Event> {
        let Some(root) = self.project.root.clone() else {
            return Task::none();
        };
        let buffers = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let path = tab.file.path.as_ref()?;
                (document(path) && path.starts_with(&root))
                    .then(|| (path.clone(), tab.text.clone()))
            })
            .collect();
        let rename = Rename {
            old: old.into(),
            new: new.into(),
            directory,
            catalog: self
                .antora
                .catalog
                .clone()
                .filter(|c| !directory && c.items.contains_key(old)),
        };
        let d = &mut self.project_search;
        d.close();
        d.open = true;
        d.replacing = old != new;
        d.renamed = Some(ui_format!(
            "Переименовано — {} → {}",
            "Renamed — {} → {}",
            old.strip_prefix(&root).unwrap_or(old).display(),
            new.strip_prefix(&root).unwrap_or(new).display()
        ));
        if old == new {
            d.renamed = Some(old.strip_prefix(&root).unwrap_or(old).display().to_string());
        }
        if new
            .file_name()
            .and_then(|s| s.to_str())
            .is_none_or(|s| s.contains(['[', ']', '{', '}', '#', ',', '<', '>']))
        {
            d.error = Some(
                tr(
                    "Проверьте ссылки вручную. Новое имя содержит служебные символы AsciiDoc.",
                    "Check references manually. The new name contains AsciiDoc delimiters.",
                )
                .into(),
            );
            return Task::none();
        }
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        d.pending = Some(owner);
        Task::perform(
            blocking::unblock(move || {
                let results = scan(
                    root,
                    buffers,
                    Query::Rename(rename),
                    Default::default(),
                    &token,
                );
                Action::Finished(token, Arc::new(results))
            }),
            event,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn updated(file: &str, old: &str, new: &str, dir: bool, text: &str) -> String {
        let rename = Rename {
            old: old.into(),
            new: new.into(),
            directory: dir,
            catalog: None,
        };
        let mut out = text.to_owned();
        for (range, name) in rename.edits(Path::new(file), text).into_iter().rev() {
            out.replace_range(range, &name);
        }
        out
    }

    #[test]
    fn only_real_paths_change_and_anchors_and_labels_survive() {
        let text = "= Book\n\ninclude::chapters/one.adoc[lines=2..3]\n\nТекст xref:chapters/one.adoc#id[one.adoc] <<chapters/one#id,see>> xref:one.adoc[] <<one>>\n\n// xref:chapters/one.adoc[]\n\n----\nxref:chapters/one.adoc[]\n----\n\nchapters/one.adoc";
        let result = updated(
            "root/book.adoc",
            "root/chapters/one.adoc",
            "root/chapters/два.adoc",
            false,
            text,
        );
        assert_eq!(
            result,
            text.replacen("chapters/one.adoc", "chapters/два.adoc", 2)
                .replace("<<chapters/one#", "<<chapters/два#")
        );
    }

    #[test]
    fn matches_imagesdir_inline_and_block_images() {
        let text = "= Book\n:imagesdir: снимки\n\nimage::cat.png[cat.png]\n\nТекст image:cat.png[] image:https://example.org/cat.png[] image:{name}.png[]";
        assert_eq!(
            updated(
                "root/book.adoc",
                "root/снимки/cat.png",
                "root/снимки/dog.png",
                false,
                text
            ),
            text.replace("::cat.png", "::dog.png")
                .replace("image:cat.png", "image:dog.png")
        );
        assert_eq!(
            updated("root/book.adoc", "root/снимки", "root/images", true, text),
            text.replace("снимки", "images")
        );
    }

    #[test]
    fn resolves_image_base_and_preserves_a_dotted_stem() {
        let text = "= Book\n:imagesdir: ../img\n\nimage::a.png[]\n\nxref:one#id[]";
        assert_eq!(
            updated(
                "root/docs/book.adoc",
                "root/img/a.png",
                "root/img/b.png",
                false,
                text
            ),
            text.replace("a.png", "b.png")
        );
        assert_eq!(
            updated(
                "root/docs/book.adoc",
                "root/docs/one.adoc",
                "root/docs/new.v2.adoc",
                false,
                text
            ),
            text.replace("one#", "new.v2.adoc#")
        );
    }

    #[test]
    fn antora_move_preserves_both_directions_and_finds_usages() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../examples/antora")
            .canonicalize()
            .unwrap();
        let catalog = Arc::new(adoctra_antora::Catalog::discover(&root).unwrap());
        let old = root.join("modules/ROOT/pages/index.adoc");
        let new = root.join("modules/admin/pages/home.adoc");
        let nav = root.join("modules/ROOT/nav.adoc");
        let mut query = Rename {
            old: old.clone(),
            new: new.clone(),
            directory: false,
            catalog: Some(catalog),
        };
        let source = "* xref:index.adoc#intro[Home]\n* xref:admin:settings.adoc[]";
        let edits = query.edits(&nav, source);
        assert_eq!(edits, vec![(7..17, "admin:home.adoc".into())]);
        let edits = query.edits(&new, "image::modules.svg[]\n\ninclude::partial$tip.adoc[]");
        assert_eq!(
            edits.iter().map(|e| e.1.as_str()).collect::<Vec<_>>(),
            ["ROOT:modules.svg", "ROOT:partial$tip.adoc"]
        );
        query.new = old;
        assert_eq!(query.edits(&nav, source).len(), 1);
    }

    #[test]
    fn folder_rename_keeps_internal_relative_references() {
        let text = "include::part.adoc[]\n\nxref:../old/part.adoc#id[]";
        assert_eq!(
            updated("root/new/book.adoc", "root/old", "root/new", true, text),
            text.replace("../old/", "../new/")
        );
        let other = "include::old/part.adoc[]\n\nimage::old/cat.png[]\n\nxref:old/part.adoc[] image:older/cat.png[]";
        assert_eq!(
            updated("root/book.adoc", "root/old", "root/new", true, other),
            other.replace("old/", "new/")
        );
    }

    #[test]
    fn selected_edits_use_open_drafts_and_recheck_closed_files() {
        use crate::{Message, document::Input, tabs::manage};
        use std::{collections::HashMap, fs};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old = root.join("one.adoc");
        let new = root.join("two.adoc");
        let book = root.join("book.adoc");
        let other = root.join("other.adoc");
        let stale = root.join("stale.adoc");
        let original = "include::one.adoc[]";
        fs::write(&old, "Chapter").unwrap();
        fs::write(&book, original).unwrap();
        fs::write(&other, "xref:one#id[Chapter]").unwrap();
        fs::write(&stale, original).unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.set_folder(Some(root.into()));
        let _ = w.open(book.clone());
        let id = w.current().id;
        let _ = w.update(Event::Tab(
            id,
            Message::Document(Input::Insert("xref:one.adoc#id[]\n\n".into())),
        ));
        let draft = w.current().text.clone();
        let _ = w.update(Workspace::item_actions(&old, false));
        for action in [
            manage::Action::Choose(manage::Operation::Rename),
            manage::Action::Name("two.adoc".into()),
            manage::Action::Apply,
        ] {
            let _ = w.update(Event::Manage(action));
        }
        assert!(new.is_file() && !old.exists());
        let token = Arc::downgrade(w.project_search.pending.as_ref().unwrap());
        let results = Arc::new(scan(
            root.into(),
            HashMap::from([(book.clone(), draft.clone())]),
            Query::Rename(Rename {
                old,
                new,
                directory: false,
                catalog: None,
            }),
            Default::default(),
            &token,
        ));
        assert_eq!(results.hits.len(), 4);
        let _ = w.update(event(Action::Finished(token, results.clone())));
        let _ = w.update(event(Action::Toggle(0)));
        let _ = w.update(event(Action::Review));
        assert!(w.project_search.confirming);
        fs::write(&stale, "external").unwrap();
        let _ = w.update(event(Action::Apply));
        let report = results.save_closed(&w.project_search.excluded, "", vec![book.clone()]);
        let _ = w.update(event(Action::Applied(Arc::new(report))));
        assert!(
            w.project_search
                .report
                .as_ref()
                .unwrap()
                .contains("stale.adoc")
        );
        assert_eq!(fs::read_to_string(stale).unwrap(), "external");
        assert_eq!(fs::read_to_string(other).unwrap(), "xref:two#id[Chapter]");
        assert_eq!(fs::read_to_string(book).unwrap(), original);
        assert_eq!(
            w.current().text,
            "xref:one.adoc#id[]\n\ninclude::two.adoc[]"
        );
        let _ = w.update(Event::DismissDialog);
        let _ = w.update(Event::Tab(id, Message::Document(Input::Undo(false))));
        assert_eq!(w.current().text, draft);
    }
}
