//! An ID belongs to one source file. Resolve inter-document links from
//! their own file, including the extensionless <<chapter#id>> spelling.
use super::{Action, Event, Query, Workspace, event, route, scan, tr};
use crate::{analysis::anchors::Symbols, menu};
use iced::{
    Length, Task,
    widget::{Column, button, column, operation, row, text, text_input},
};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

const FIELD: &str = "anchor-name";

#[derive(Clone)]
pub(super) struct Anchor {
    pub file: PathBuf,
    pub id: String,
    pub new: Option<String>,
    pub project: bool,
}

type Edit = (Range<usize>, Option<String>);
impl Anchor {
    pub fn matches(&self, path: &Path, source: &str) -> Result<Vec<Edit>, String> {
        if path != self.file && !source.contains(&self.id) {
            return Ok(vec![]);
        }
        let symbols = Symbols::parse(source);
        let mut edits = Vec::new();
        if path == self.file {
            let mut defs = symbols.definitions.iter().filter(|d| d.id == self.id);
            let Some(def) = defs.next() else {
                return Err(ui_format!(
                    "Якорь «{}» не найден",
                    "Anchor “{}” not found",
                    self.id
                ));
            };
            if defs.next().is_some() {
                return Err(ui_format!(
                    "Якорь «{}» объявлен несколько раз",
                    "Anchor “{}” is defined more than once",
                    self.id
                ));
            }
            if let Some(new) = &self.new {
                if symbols.definitions.iter().any(|d| d.id == *new) {
                    return Err(ui_format!(
                        "Идентификатор «{new}» уже занят в этом документе",
                        "ID “{new}” is already used in this document"
                    ));
                }
                let replacement = if def.range.is_empty() {
                    format!("[[{new}]]\n")
                } else {
                    new.clone()
                };
                let mut proposed = source.to_owned();
                proposed.replace_range(def.range.clone(), &replacement);
                let check = Symbols::parse(&proposed);
                let mut expected = symbols
                    .definitions
                    .iter()
                    .map(|d| {
                        if d.id == self.id {
                            new.as_str()
                        } else {
                            d.id.as_str()
                        }
                    })
                    .collect::<Vec<_>>();
                let mut actual = check
                    .definitions
                    .iter()
                    .map(|d| d.id.as_str())
                    .collect::<Vec<_>>();
                expected.sort_unstable();
                actual.sort_unstable();
                if actual != expected {
                    return Err(tr(
                        "Новый идентификатор меняет другие якоря. Проверьте разметку.",
                        "The new ID affects other anchors. Check the markup.",
                    )
                    .into());
                }
                edits.push((def.range.clone(), Some(replacement)));
            }
        }
        for r in symbols.references {
            if r.id == self.id && r.target(path).as_deref() == Some(&self.file) {
                edits.push((r.range, self.new.clone()));
            }
        }
        edits.sort_by_key(|(r, _)| r.start);
        edits.dedup_by_key(|(r, _)| r.start);
        Ok(edits)
    }

    pub fn controls(&self, done: bool) -> Column<'_, Event> {
        let title = if self.new.is_some() {
            tr("Переименовать якорь", "Rename anchor")
        } else {
            tr("Ссылки на якорь", "Anchor references")
        };
        let scope = if self.project {
            tr("Весь проект", "Entire project")
        } else {
            tr("Открытые документы", "Open documents")
        };
        let label = self
            .file
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or(tr("Без имени", "Untitled"));
        let mut body = column![
            row![
                text(title).size(20).width(Length::Fill),
                button(tr("Закрыть (Esc)", "Close (Esc)"))
                    .style(button::text)
                    .on_press(Event::DismissDialog)
            ],
            text(format!("{label}#{}  ·  {scope}", self.id)).size(14),
        ]
        .spacing(8);
        if let Some(name) = &self.new
            && !done
        {
            body = body.push(
                row![
                    text_input(tr("Новый идентификатор", "New ID"), name)
                        .id(FIELD)
                        .on_input(|s| event(Action::AnchorName(s)))
                        .on_submit(event(Action::AnchorPreview))
                        .padding(7),
                    button(tr("Предпросмотр", "Preview")).on_press(event(Action::AnchorPreview))
                ]
                .spacing(8),
            );
        }
        body
    }
}

impl Workspace {
    pub(in crate::tabs) fn anchor_command(&mut self, cmd: menu::Action) -> Task<Event> {
        let tab = &mut self.tabs[self.active];
        let Some(doc) = &tab.document else {
            return Task::none();
        };
        if tab.prompting() || tab.parsing {
            return Task::none();
        }
        let path = tab.file.path.clone().unwrap_or_default();
        if matches!(cmd, menu::Action::Definition)
            && tab.analysis.antora.is_some()
            && let Some(link) = tab.analysis.links.iter().find(|link| {
                let start = tab.analysis.line_starts[link.line];
                (start + link.range.start..=start + link.range.end).contains(&doc.range().start)
            })
            && let crate::analysis::links::Target::Document(target, anchor) = &link.target
        {
            let action = super::super::antora::Action::Open(target.clone(), anchor.clone());
            return self.antora_action(action);
        }
        let Some((file, id)) = tab.analysis.symbols.at(&path, doc.range().start) else {
            tab.file.error = Some(
                tr(
                    "Поставьте каретку на якорь, заголовок или перекрёстную ссылку.",
                    "Place the cursor on an anchor, heading or cross-reference.",
                )
                .into(),
            );
            return Task::none();
        };
        let project = self.project.root.as_ref().filter(|r| path.starts_with(r));
        if file != path {
            let root = project.map(PathBuf::as_path).or_else(|| path.parent());
            if !root.is_some_and(|root| {
                file.starts_with(root)
                    && root
                        .canonicalize()
                        .is_ok_and(|base| file.canonicalize().is_ok_and(|p| p.starts_with(base)))
            }) || !file.is_file()
            {
                tab.file.error = Some(
                    tr(
                        "Документ ссылки недоступен.",
                        "The referenced document is unavailable.",
                    )
                    .into(),
                );
                return Task::none();
            }
        }
        if matches!(cmd, menu::Action::Definition) {
            if file == path {
                return route(tab.id, tab.go_anchor(id));
            }
            return self.open_anchor(file, Some(id));
        }
        let replacing = matches!(cmd, menu::Action::RenameAnchor);
        let dialog = &mut self.project_search;
        dialog.close();
        dialog.open = true;
        dialog.replacing = replacing;
        dialog.anchor = Some(Anchor {
            file,
            new: replacing.then(|| id.clone()),
            id,
            project: project.is_some(),
        });
        if replacing {
            Task::batch([operation::focus(FIELD), operation::select_all(FIELD)])
        } else {
            self.preview_anchor()
        }
    }

    pub(super) fn preview_anchor(&mut self) -> Task<Event> {
        let active = self.active;
        let d = &mut self.project_search;
        let Some(anchor) = d.anchor.clone() else {
            return Task::none();
        };
        d.reset();
        if let Some(name) = &anchor.new {
            if name == &anchor.id {
                d.error = Some(tr("Введите другой идентификатор.", "Enter a different ID.").into());
                return Task::none();
            }
            if !name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                || !name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
            {
                d.error = Some(
                    tr(
                        "Начните с буквы или _. Допустимы буквы, цифры и символы _ - . :",
                        "Start with a letter or _. Use letters, digits and _ - . :",
                    )
                    .into(),
                );
                return Task::none();
            }
        }
        let root = if anchor.project {
            self.project.root.clone().unwrap()
        } else {
            anchor.file.parent().unwrap_or(Path::new("")).to_owned()
        };
        let buffers = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(i, tab)| {
                let path = match &tab.file.path {
                    Some(p)
                        if !anchor.file.as_os_str().is_empty()
                            && (!anchor.project || p.starts_with(&root)) =>
                    {
                        p.clone()
                    }
                    None if i == active && anchor.file.as_os_str().is_empty() => PathBuf::new(),
                    _ => return None,
                };
                Some((path, tab.text.clone()))
            })
            .collect();
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        d.pending = Some(owner);
        Task::perform(
            blocking::unblock(move || {
                let results = scan(
                    root,
                    buffers,
                    Query::Anchor(anchor),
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
    use std::fs;
    fn rename(file: PathBuf, id: &str) -> Anchor {
        Anchor {
            file,
            id: id.into(),
            new: Some("start".into()),
            project: true,
        }
    }
    #[test]
    fn anchor_generated_and_conflicts() {
        let file = Path::new("main.adoc");
        let a = rename(file.into(), "_intro");
        let src = "= Book\n\n== Intro\n\n<<_intro>>";
        let edits = a.matches(file, src).unwrap();
        let mut next = src.to_owned();
        for (range, value) in edits.into_iter().rev() {
            next.replace_range(range, &value.unwrap());
        }
        assert_eq!(next, "= Book\n\n[[start]]\n== Intro\n\n<<start>>");
        let a = rename(file.into(), "intro");
        for src in [
            "[[intro]]\nOne\n\n[[start]]\nTwo",
            "[[intro]]\nOne\n\n[[intro]]\nTwo",
            "Nothing",
        ] {
            assert!(a.matches(file, src).is_err(), "{src}");
        }
    }
    #[test]
    fn anchor_scope_includes_open_drafts_and_only_matching_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let book = root.join("main.adoc");
        let other = root.join("sub/other.adoc");
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(&book, "old").unwrap();
        fs::write(
            &other,
            "[[intro]]\nSee <<intro>> xref:../main.adoc#intro[Intro] <<../main#intro,Intro>>",
        )
        .unwrap();
        let owner = Arc::new(());
        let r = scan(
            root.to_owned(),
            [(book.clone(), "[[intro]]\nSee <<intro>>".into())].into(),
            Query::Anchor(rename(book.clone(), "intro")),
            Default::default(),
            &Arc::downgrade(&owner),
        );
        assert!(r.failure.is_none(), "{r:?}");
        assert_eq!(r.hits.len(), 4, "{r:?}");
        r.save_closed(&Default::default(), "", vec![book.clone()]);
        assert_eq!(
            fs::read_to_string(other).unwrap(),
            "[[intro]]\nSee <<intro>> xref:../main.adoc#start[Intro] <<../main#start,Intro>>"
        );
        assert_eq!(fs::read_to_string(book).unwrap(), "old");
    }

    #[test]
    fn anchor_stale_reference_blocks_all_writes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let book = root.join("main.adoc");
        let other = root.join("z.adoc");
        fs::write(&book, "[[intro]]\nOriginal").unwrap();
        fs::write(&other, "xref:main.adoc#intro[]").unwrap();
        let owner = Arc::new(());
        let r = scan(
            root.to_owned(),
            Default::default(),
            Query::Anchor(rename(book.clone(), "intro")),
            Default::default(),
            &Arc::downgrade(&owner),
        );
        assert_eq!(r.hits.len(), 2);
        fs::write(&other, "edited").unwrap();
        r.save_closed(&Default::default(), "", vec![]);
        assert_eq!(fs::read_to_string(other).unwrap(), "edited");
        assert_eq!(fs::read_to_string(book).unwrap(), "[[intro]]\nOriginal");
    }
    #[test]
    fn anchor_partial_scan_cannot_be_applied() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let book = root.join("main.adoc");
        fs::write(
            &book,
            format!("[[intro]]\n{}", "<<intro>> ".repeat(super::super::MAX_HITS)),
        )
        .unwrap();
        let owner = Arc::new(());
        let r = scan(
            root.to_owned(),
            Default::default(),
            Query::Anchor(rename(book, "intro")),
            Default::default(),
            &Arc::downgrade(&owner),
        );
        assert!(r.limited && r.failure.is_some());
    }
}
