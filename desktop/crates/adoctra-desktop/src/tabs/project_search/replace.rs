//! Apply exactly the displayed ranges. Disk jobs never save editor buffers.
use super::{Action, Dialog, Hit, MAX_BYTES, Results, Workspace, event, fingerprint, route, tr};
use crate::{Message, document::Input, files::File, tabs::Event};
use iced::{
    Element, Length, Task,
    widget::{button, column, container, row, text},
};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

// Retain the match and relative capture offsets, not the entire document.
// Typing in the replacement field never rescans the project or moves checkmarks.
#[derive(Debug)]
pub(super) struct Groups {
    pub text: String,
    pub ranges: Vec<Option<std::ops::Range<usize>>>,
    pub names: Arc<std::collections::HashMap<String, usize>>,
}

impl Hit {
    pub(super) fn replacement<'a>(
        &'a self,
        template: &'a str,
        limit: usize,
    ) -> std::borrow::Cow<'a, str> {
        if let Some(name) = &self.new_name {
            return name.as_str().into();
        }
        let Some(groups) = &self.groups else {
            return template.into();
        };
        let mut out = String::new();
        regex_automata::util::interpolate::string(
            template,
            |i, dst| {
                if let Some(Some(range)) = groups.ranges.get(i)
                    && dst.len() <= limit
                {
                    let value = &groups.text[range.clone()];
                    let end = value.ceil_char_boundary((limit + 1 - dst.len()).min(value.len()));
                    dst.push_str(&value[..end]);
                }
            },
            |name| groups.names.get(name).copied(),
            &mut out,
        );
        out.into()
    }
}

#[derive(Default, Debug)]
pub struct Report {
    saved: usize,
    count: usize,
    errors: Vec<String>,
}

fn changed() -> String {
    tr(
        "Файл изменился. Повторите поиск.",
        "File changed. Run the search again.",
    )
    .into()
}

fn rewritten(source: &str, hits: &[&Hit], replacement: &str) -> Result<String, String> {
    if fingerprint(source) != hits[0].fingerprint {
        return Err(changed());
    }
    let mut next = String::new();
    let mut offset = 0;
    for hit in hits {
        next.push_str(source.get(offset..hit.range.start).ok_or_else(changed)?);
        let limit = source
            .len()
            .saturating_add(32 * 1024 * 1024)
            .saturating_sub(next.len());
        let value = hit.replacement(replacement, limit);
        if value.len() > limit {
            return Err(tr(
                "Слишком большой результат замены",
                "Replacement output too large",
            )
            .into());
        }
        next.push_str(&value);
        offset = hit.range.end;
    }
    next.push_str(source.get(offset..).ok_or_else(changed)?);
    Ok(next)
}

impl Results {
    fn selected(&self, excluded: &HashSet<usize>) -> BTreeMap<&Path, Vec<&Hit>> {
        let mut files = BTreeMap::<&Path, Vec<&Hit>>::new();
        for (i, hit) in self.hits.iter().enumerate() {
            if !excluded.contains(&i) {
                files.entry(&hit.path).or_default().push(hit);
            }
        }
        files
    }

    pub(super) fn save_closed(
        &self,
        excluded: &HashSet<usize>,
        replacement: &str,
        open: Vec<PathBuf>,
    ) -> Report {
        let mut report = Report::default();
        let open: HashSet<_> = open
            .into_iter()
            .map(|p| p.canonicalize().unwrap_or(p))
            .collect();
        let root = &self.canonical_root;
        // Check the whole rename before touching disk. Re-read on the write
        // pass to bound memory and catch concurrent edits.
        let files = self.selected(excluded);
        for &preflight in if self.anchor_rename {
            &[true, false][..]
        } else {
            &[false][..]
        } {
            for (&path, hits) in &files {
                if hits[0].open {
                    continue;
                }
                let save = || -> Result<bool, String> {
                    let relative = path.strip_prefix(&self.root).map_err(|_| changed())?;
                    let expected = root.as_ref().ok_or_else(changed)?.join(relative);
                    if path.canonicalize().ok().as_ref() != Some(&expected)
                        || open.contains(&expected)
                        || !path
                            .symlink_metadata()
                            .is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES)
                    {
                        return Err(changed());
                    }
                    let mut file = File::read(path.to_owned()).map_err(|e| e.to_string())?;
                    let next = rewritten(&file.saved, hits, replacement)?;
                    if next == file.saved {
                        return Ok(false);
                    }
                    if preflight {
                        file.check_encoding(&next).map_err(|e| e.to_string())?;
                        return Ok(false);
                    }
                    // File::save checks the original bytes again and persists atomically.
                    file.save(&next, false, false, &[])
                        .map_err(|e| e.to_string())
                };
                match save() {
                    Ok(true) => {
                        report.saved += 1;
                        report.count += hits.len();
                    }
                    Ok(false) => {}
                    Err(error) => report.errors.push(format!("{} — {error}", path.display())),
                }
            }
            if !report.errors.is_empty() {
                break;
            }
        }
        report
    }
}

impl Dialog {
    pub(super) fn confirmation(&self) -> Element<'_, Event> {
        let results = self.results.as_ref().unwrap();
        let files = results.selected(&self.excluded);
        let tabs = files.values().filter(|hits| hits[0].open).count();
        let disk = files.len() - tabs;
        let n = results.hits.len() - self.excluded.len();
        let mut body = column![
            text(ui_format!(
                "Заменить совпадения ({n})?",
                "Replace selected matches ({n})?"
            ))
            .size(20)
        ]
        .spacing(12);
        if disk > 0 {
            body=body.push(text(ui_format!(
                "Файлов на диске — {disk}. Изменения будут записаны сразу. Отменить их в редакторе нельзя.",
                "Files to save on disk — {disk}. These changes cannot be undone in the editor."
            )));
        }
        if tabs > 0 {
            body=body.push(text(ui_format!(
                "Открытых вкладок — {tabs}. Правки останутся несохранёнными. Их можно отменить в каждой вкладке.",
                "Open tabs — {tabs}. Changes will remain unsaved and can be undone in each tab."
            )));
        }
        if results.incomplete || results.limited {
            body = body.push(text(tr(
                "Поиск неполный. Замена коснётся только отмеченных результатов.",
                "Partial search. Only checked results will be replaced.",
            )));
        }
        if self.busy {
            body = body.push(text(tr("Выполняется замена…", "Replacing…")));
        } else {
            body = body.push(
                row![
                    button(tr("Назад", "Back")).on_press(event(Action::Cancel)),
                    button(tr("Применить замену", "Apply replacement"))
                        .on_press(event(Action::Apply))
                ]
                .spacing(12),
            );
        }
        container(
            container(body)
                .max_width(580)
                .padding(20)
                .style(container::rounded_box),
        )
        .center(Length::Fill)
        .into()
    }
}

impl Workspace {
    pub(super) fn apply_replacement(&mut self) -> Task<Event> {
        let d = &mut self.project_search;
        let Some(results) = d.results.clone() else {
            return Task::none();
        };
        if results.anchor_rename {
            for (path, hits) in results.selected(&d.excluded) {
                if !hits[0].open {
                    continue;
                }
                let tab = self.tabs.iter().enumerate().find(|(i, t)| {
                    (t.file.path.as_deref() == Some(path)
                        || path.as_os_str().is_empty()
                            && *i == self.active
                            && t.file.path.is_none())
                        && !t.prompting()
                        && t.document.is_some()
                });
                let check = tab.ok_or_else(changed).and_then(|(_, t)| {
                    let next = rewritten(&t.text, &hits, "")?;
                    t.file.check_encoding(&next).map_err(|e| e.to_string())
                });
                if let Err(e) = check {
                    d.reset();
                    d.error = Some(format!("{} — {e}", path.display()));
                    return Task::none();
                }
            }
        }
        let excluded = d.excluded.clone();
        let replacement = d.replacement.clone();
        let open = self
            .tabs
            .iter()
            .filter_map(|tab| tab.file.path.clone())
            .collect();
        d.busy = true;
        Task::perform(
            blocking::unblock(move || results.save_closed(&excluded, &replacement, open)),
            |report| event(Action::Applied(Arc::new(report))),
        )
    }

    pub(super) fn finish_replacement(&mut self, report: &Report) -> Task<Event> {
        let active_id = self.current().id;
        let d = &mut self.project_search;
        let results = d.results.as_ref().unwrap();
        let mut tasks = Vec::new();
        let mut errors = report.errors.clone();
        let mut count = report.count;
        let mut edited = 0;
        for (path, hits) in results.selected(&d.excluded) {
            if results.anchor_rename && report.saved == 0 && !report.errors.is_empty() {
                break;
            }
            if !hits[0].open {
                continue;
            }
            let Some(tab) = self.tabs.iter_mut().find(|t| {
                (t.file.path.as_deref() == Some(path)
                    || path.as_os_str().is_empty() && t.id == active_id && t.file.path.is_none())
                    && !t.prompting()
                    && t.document.is_some()
            }) else {
                errors.push(format!("{} — {}", path.display(), changed()));
                continue;
            };
            match rewritten(&tab.text, &hits, &d.replacement) {
                Ok(next) if next != tab.text => {
                    tasks.push(route(
                        tab.id,
                        tab.update(Message::Document(Input::ProjectReplace(next))),
                    ));
                    count += hits.len();
                    edited += 1;
                }
                Ok(_) => {}
                Err(e) => errors.push(format!("{} — {e}", path.display())),
            }
        }
        let saved = report.saved;
        let mut summary = ui_format!(
            "Заменено {count} · Записано файлов {saved} · Изменено вкладок {edited}",
            "Replaced {count} · Files saved {saved} · Tabs edited {edited}"
        );
        if !errors.is_empty() {
            summary.push_str(&ui_format!(
                "\nПропущено файлов {}",
                "\nFiles skipped {}",
                errors.len()
            ));
            for error in errors {
                summary.push('\n');
                summary.push_str(&error);
            }
        }
        d.busy = false;
        d.excluded.clear();
        d.reset();
        d.report = Some(summary);
        // An included tab may have changed without any filesystem event.
        if edited > 0
            && (self.current().book.is_some() || self.current().text.contains("include::"))
        {
            tasks.push(self.refresh_resources());
        }
        Task::batch(tasks)
    }
}

#[cfg(test)]
mod tests {
    use super::super::run;
    use super::*;
    use crate::{document::search::compile_pattern, menu};
    use std::{collections::HashMap, fs};

    fn search(root: &Path, query: &str, regex: bool) -> Results {
        let owner = Arc::new(());
        run(
            root.to_owned(),
            HashMap::new(),
            compile_pattern(query, regex, false, false).unwrap(),
            regex,
            Default::default(),
            &Arc::downgrade(&owner),
        )
    }

    #[test]
    fn filters_protect_excluded_files_and_open_buffers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = [
            "docs/keep.adoc",
            "docs/skip.adoc",
            "docs/note.txt",
            "other.adoc",
            "docs/open.adoc",
        ]
        .map(|name| root.join(name));
        fs::create_dir(root.join("docs")).unwrap();
        for path in &paths {
            fs::write(path, "old").unwrap();
        }
        let owner = Arc::new(());
        let filters =
            super::super::Filters::new(Some("docs".into()), "*.adoc", "skip.adoc").unwrap();
        let results = run(
            root.into(),
            HashMap::from([
                (paths[3].clone(), "old draft".into()),
                (paths[4].clone(), "old draft".into()),
            ]),
            compile_pattern("old", false, false, false).unwrap(),
            false,
            filters,
            &Arc::downgrade(&owner),
        );
        assert_eq!(results.hits.len(), 2);
        assert_eq!(results.hits[1].excerpt, "old draft");
        let report = results.save_closed(
            &HashSet::new(),
            "new",
            vec![paths[3].clone(), paths[4].clone()],
        );
        assert_eq!((report.saved, report.count), (1, 1));
        assert_eq!(
            paths.map(|p| fs::read_to_string(p).unwrap()),
            ["new", "old", "old", "old", "old"]
        );
    }

    #[test]
    fn selected_groups_match_preview_and_keep_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("part.adoc");
        let bytes = [
            0xca, 0xee, 0xf2, b'1', 13, 10, 0xca, 0xee, 0xf2, b'2', 13, 10,
        ];
        fs::write(&path, bytes).unwrap();
        let r = search(dir.path(), r"(?P<word>Кот)(\d)", true);
        let template = "${word} $$ $2";
        assert_eq!(r.hits[1].replacement(template, 512), "Кот $ 2");
        let report = r.save_closed(&HashSet::from([0]), template, vec![]);
        assert_eq!((report.count, report.saved), (1, 1));
        assert_eq!(
            fs::read(&path).unwrap(),
            [
                0xca, 0xee, 0xf2, b'1', 13, 10, 0xca, 0xee, 0xf2, b' ', b'$', b' ', b'2', 13, 10
            ]
        );
        let r = search(dir.path(), "Кот", false);
        let before = fs::read(&path).unwrap();
        assert_eq!(r.save_closed(&HashSet::new(), "🐱", vec![]).errors.len(), 1);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn changed_and_newly_open_files_are_skipped_while_other_files_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["a.adoc", "b.adoc", "c.adoc"].map(|s| dir.path().join(s));
        for path in &paths {
            fs::write(path, "abc").unwrap();
        }
        let r = search(dir.path(), "b", false);
        fs::write(&paths[0], "xyz").unwrap();
        let report = r.save_closed(&HashSet::new(), "$1", vec![paths[1].clone()]);
        assert_eq!((report.count, report.saved, report.errors.len()), (1, 1, 2));
        assert_eq!(
            paths.map(|p| fs::read_to_string(p).unwrap()),
            ["xyz", "abc", "a$1c"]
        );
    }

    #[test]
    fn zero_width_and_deletion_use_original_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.adoc");
        fs::write(&path, "я\n猫").unwrap();
        let r = search(dir.path(), "^", true);
        assert_eq!(r.save_closed(&HashSet::new(), "> ", vec![]).count, 2);
        assert_eq!(fs::read_to_string(&path).unwrap(), "> я\n> 猫");
        let r = search(dir.path(), "> ", false);
        assert_eq!(r.save_closed(&HashSet::new(), "", vec![]).count, 2);
        assert_eq!(fs::read_to_string(path).unwrap(), "я\n猫");
    }

    #[test]
    fn draft_replacement_needs_confirmation_and_is_one_undo_step() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.adoc");
        fs::write(&path, "cat").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.set_folder(Some(dir.path().into()));
        let _ = w.open(path.clone());
        let id = w.current().id;
        let _ = w.update(Event::Tab(
            id,
            Message::Document(Input::Insert("cat cat ".into())),
        ));
        let _ = w.update(Event::Menu(menu::Action::ProjectReplace));
        let owner = Arc::new(());
        let r = run(
            dir.path().into(),
            HashMap::from([(path.clone(), w.current().text.clone())]),
            compile_pattern("cat", false, false, false).unwrap(),
            false,
            Default::default(),
            &Arc::downgrade(&owner),
        );
        assert_eq!(r.hits.len(), 3);
        assert!(r.hits.iter().all(|h| h.open));
        w.project_search.results = Some(Arc::new(r));
        for a in [
            Action::All(false),
            Action::Review,
            Action::All(true),
            Action::Toggle(1),
            Action::Replacement("dog".into()),
            Action::Apply,
        ] {
            let _ = w.update(event(a));
        }
        assert!(!w.project_search.busy);
        let _ = w.update(event(Action::Review));
        assert!(w.project_search.confirming);
        let _ = w.update(event(Action::Apply));
        let _ = w.update(Event::DismissDialog);
        assert!(w.project_search.busy && w.project_search.open);
        let _ = w.update(event(Action::Applied(Default::default())));
        assert_eq!(w.current().text, "dog cat dog");
        assert!(w.current().file.dirty);
        assert_eq!(fs::read_to_string(path).unwrap(), "cat");
        let _ = w.update(Event::DismissDialog);
        let _ = w.update(Event::Tab(id, Message::Document(Input::Undo(false))));
        assert_eq!(w.current().text, "cat cat cat");
    }
}
