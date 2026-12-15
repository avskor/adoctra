//! Contextual AsciiDoc suggestions for the source editor.
use super::{Action, Analysis, Document, Input, Motion, format::protected};
use crate::{Message, project};
use iced::Task;
use std::{
    path::{Component, Path},
    sync::Arc,
};

const MACROS: &[(&str, &str, &str)] = &[
    ("include::", "Файл", "File"),
    ("image::", "Изображение", "Image"),
    ("image:", "В тексте", "Inline image"),
    ("xref:", "Ссылка", "Reference"),
    ("link:", "Адрес", "URL"),
    ("footnote:", "Сноска", "Footnote"),
    ("anchor:", "Якорь", "Anchor"),
    ("icon:", "Значок", "Icon"),
    ("kbd:", "Клавиши", "Keys"),
    ("btn:", "Кнопка", "Button"),
    ("menu:", "Меню", "Menu"),
    ("stem:", "Формула", "Formula"),
    ("latexmath:", "LaTeX", "LaTeX"),
    ("asciimath:", "AsciiMath", "AsciiMath"),
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Attribute,
    Reference,
    Xref,
    Macro,
    File,
    Image,
}

struct Directory {
    path: String,
    request: Option<Arc<()>>,
    files: Arc<[project::Entry]>,
}

pub(super) struct Popup {
    pub(super) entries: Vec<(String, String)>,
    pub(super) selected: usize,
    kind: Kind,
    start: usize,
    prefix: String,
    directory: Option<Directory>,
}

fn context(before: &str, explicit: bool, antora: bool) -> Option<(Kind, &str)> {
    if before.trim_start().starts_with("//") {
        return None;
    }
    // Braces in TeX and raw inline passthroughs are literal, not attributes.
    for marker in ["stem:[", "latexmath:[", "asciimath:[", "pass:["] {
        if let Some((_, tail)) = before.rsplit_once(marker)
            && !tail.contains(']')
        {
            return None;
        }
    }
    let markers = [
        ("{", Kind::Attribute),
        ("<<", Kind::Reference),
        ("xref:", Kind::Xref),
        ("include::", Kind::File),
        ("image::", Kind::Image),
        ("image:", Kind::Image),
    ];
    let last = markers
        .iter()
        .filter_map(|&(key, kind)| {
            let i = before.rfind(key)?;
            if before[..i].ends_with('\\') || (kind == Kind::File && i != 0) {
                return None;
            }
            Some((i + key.len(), kind))
        })
        .max_by_key(|&(end, _)| end);
    if let Some((at, kind)) = last {
        let query = &before[at..];
        let path = matches!(kind, Kind::File | Kind::Image);
        if (!query.contains(':') || antora && matches!(kind, Kind::Xref | Kind::File | Kind::Image))
            && !query.contains(['[', ']', '{', '}', '<', '>', '\\'])
            && (path || !query.contains([',', ' ', '\t']))
        {
            return Some((kind, query));
        }
    }
    let word = before
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_' && c != ':')
        .next()?;
    let lead = &before[..before.len() - word.len()];
    if (!lead.is_empty()
        && !lead.ends_with(|c: char| c.is_whitespace() || matches!(c, '(' | '«' | '"' | '|')))
        || (!explicit && word.len() < 3)
    {
        return None;
    }
    (word.is_ascii() && MACROS.iter().any(|(name, _, _)| name.starts_with(word)))
        .then_some((Kind::Macro, word))
}

fn files(doc: &Path, relative: &str) -> Option<Arc<[project::Entry]>> {
    let doc = adoctra_host::canonicalize(doc).ok()?;
    let root = doc.parent()?;
    let mut folder = root.to_owned();
    for component in Path::new(relative).components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(name) if !matches!(name.to_str(), Some(".git" | ".svn" | ".hg")) => {
                folder.push(name)
            }
            _ => return None,
        }
        if !folder.symlink_metadata().ok()?.is_dir() {
            return None;
        }
    }
    let folder = adoctra_host::canonicalize(&folder).ok()?;
    if !folder.starts_with(root) {
        return None;
    }
    project::read_except(&folder, Some(&doc)).ok()
}

impl Popup {
    fn filter_files(&mut self, english: bool) {
        let Some(dir) = &self.directory else { return };
        let prefix = self.prefix.to_lowercase();
        self.entries = dir
            .files
            .iter()
            .filter(|e| {
                (self.kind == Kind::File || e.directory || e.image)
                    && !e.name.contains(['[', ']', '\n', '\r', '\\'])
                    && e.name.to_lowercase().starts_with(&prefix)
            })
            .map(|e| {
                if e.directory {
                    (
                        format!("{}/", e.name),
                        if english { "Folder" } else { "Папка" }.into(),
                    )
                } else {
                    (e.name.clone(), String::new())
                }
            })
            .collect();
        self.selected = 0;
    }
}

impl Document {
    pub(super) fn complete(&mut self, text: &str, analysis: &Analysis, explicit: bool) {
        let old = self.completion.take();
        let range = self.range();
        if !range.is_empty() {
            return;
        }
        let line = self.line();
        let before = &text[self.starts[line]..range.start];
        let Some((kind, query)) = context(before, explicit, analysis.antora.is_some()) else {
            return;
        };
        if protected(text, &self.starts, analysis, self.current)(line) {
            return;
        }
        let mut popup = Popup {
            entries: Vec::new(),
            selected: 0,
            kind,
            start: range.start - query.len(),
            prefix: query.to_owned(),
            directory: None,
        };
        let lower = query.to_lowercase();
        if let Some((catalog, path)) = &analysis.antora {
            let family = match kind {
                Kind::Xref => "xref",
                Kind::File => "include",
                Kind::Image => "image",
                _ => "",
            };
            if !family.is_empty() {
                popup.entries = catalog.suggestions(path, family, query);
            }
        }
        match kind {
            Kind::Attribute => {
                for name in &analysis.attribute_names {
                    if name.to_lowercase().starts_with(&lower) {
                        popup.entries.push((
                            name.clone(),
                            if self.english_templates {
                                "Attribute"
                            } else {
                                "Атрибут"
                            }
                            .into(),
                        ));
                    }
                }
            }
            Kind::Reference | Kind::Xref => {
                let mut titles = Vec::new();
                for (id, title) in &analysis.anchors {
                    let hint = title.chars().take(17).collect::<String>();
                    if id.to_lowercase().starts_with(&lower) {
                        popup.entries.push((id.clone(), hint));
                    } else if title.to_lowercase().contains(&lower) {
                        titles.push((id.clone(), hint));
                    }
                }
                popup.entries.extend(titles);
            }
            Kind::Macro => {
                for &(name, ru, en) in MACROS {
                    if name.starts_with(query) && (!name.ends_with("::") || before == query) {
                        popup.entries.push((
                            name.into(),
                            if self.english_templates { en } else { ru }.into(),
                        ));
                    }
                }
            }
            Kind::File | Kind::Image if analysis.antora.is_some() => {}
            Kind::File | Kind::Image => {
                let (folder, name) = query.split_at(query.rfind('/').map_or(0, |i| i + 1));
                if folder.starts_with('/') {
                    return;
                }
                let mut path = folder.to_owned();
                if kind == Kind::Image
                    && let Some(base) = analysis.images_dir.as_deref().filter(|s| !s.is_empty())
                {
                    path = format!("{base}/{folder}");
                }
                if path.contains([':', '\\']) {
                    return;
                }
                popup.start += folder.len();
                popup.prefix = name.to_owned();
                popup.directory = Some(
                    old.and_then(|m| m.directory)
                        .filter(|dir| dir.path == path)
                        .unwrap_or_else(|| Directory {
                            path,
                            request: None,
                            files: Arc::default(),
                        }),
                );
                popup.filter_files(self.english_templates);
            }
        }
        if !popup.entries.is_empty() || popup.directory.is_some() {
            self.completion = Some(popup);
        }
    }

    pub(crate) fn path_task(&mut self, doc: Option<&Path>) -> Task<Message> {
        let Some(doc) = doc else { return Task::none() };
        let Some(dir) = self.completion.as_mut().and_then(|m| m.directory.as_mut()) else {
            return Task::none();
        };
        if dir.request.is_some() {
            return Task::none();
        }
        let request = Arc::new(());
        dir.request = Some(request.clone());
        let path = dir.path.clone();
        let doc = doc.to_owned();
        Task::perform(
            blocking::unblock(move || files(&doc, &path).unwrap_or_default()),
            move |entries| Message::Paths(request.clone(), entries),
        )
    }

    pub(crate) fn paths_loaded(&mut self, request: Arc<()>, entries: Arc<[project::Entry]>) {
        if let Some(popup) = &mut self.completion
            && let Some(dir) = &mut popup.directory
            && dir
                .request
                .as_ref()
                .is_some_and(|id| Arc::ptr_eq(id, &request))
        {
            dir.files = entries;
            popup.filter_files(self.english_templates);
        }
    }

    pub(super) fn completion_handles(&self, input: &Input) -> bool {
        self.completion
            .as_ref()
            .is_some_and(|m| !m.entries.is_empty())
            && matches!(
                input,
                Input::Choose(_)
                    | Input::Enter
                    | Input::Tab { outdent: false }
                    | Input::Action(Action::Escape)
                    | Input::Move(Motion::Up | Motion::Down, false)
            )
    }

    pub(super) fn choose_completion(
        &mut self,
        input: Input,
        text: &str,
        analysis: &Analysis,
    ) -> Option<String> {
        let mut popup = self.completion.take()?;
        let n = popup.entries.len();
        match input {
            Input::Action(Action::Escape) => return None,
            Input::Move(m, _) => {
                popup.selected = (popup.selected + if m == Motion::Up { n - 1 } else { 1 }) % n;
                self.completion = Some(popup);
                return None;
            }
            Input::Choose(i) => popup.selected = i,
            _ => {}
        }
        let pos = self.range();
        if !pos.is_empty() || text.get(popup.start..pos.start) != Some(&popup.prefix) {
            return None;
        }
        let (choice, _) = popup.entries.get(popup.selected)?;
        let folder = choice.ends_with('/')
            || analysis.antora.is_some()
                && matches!(popup.kind, Kind::Xref | Kind::Image | Kind::File)
                && choice.ends_with(['@', ':']);
        let mut value = choice.clone();
        let mut at = popup.start + value.len();
        let after = text[pos.start..]
            .split(['\r', '\n'])
            .next()
            .unwrap_or_default();
        // Editing in the middle of a target keeps an existing label or options.
        let end = match popup.kind {
            Kind::Attribute => after.find('}'),
            Kind::Reference => after.find([',', '>']),
            Kind::Xref | Kind::Image | Kind::File => after.find('['),
            Kind::Macro => None,
        }
        .filter(|&i| !after[..i].contains([' ', '\t', '{', '<', ']', '/']));
        let end = pos.start + end.unwrap_or(0);
        let rest = &text[end..];
        let mut again = folder;
        match popup.kind {
            Kind::Attribute => {
                if !rest.starts_with('}') {
                    value.push('}');
                }
                at += 1;
            }
            Kind::Reference => {
                if !rest.starts_with(',') {
                    if !rest.starts_with(">>") {
                        value.push_str(if rest.starts_with('>') { ">" } else { ">>" });
                    }
                    at += 2;
                }
            }
            Kind::Macro => {
                if !rest.starts_with('[') {
                    value.push_str("[]");
                }
                if matches!(
                    choice.as_str(),
                    "xref:" | "include::" | "image:" | "image::"
                ) {
                    again = true;
                } else if matches!(
                    choice.as_str(),
                    "footnote:" | "kbd:" | "btn:" | "stem:" | "latexmath:" | "asciimath:"
                ) {
                    at += 1;
                }
            }
            _ if !folder => {
                if !rest.starts_with('[') {
                    value.push_str("[]");
                }
                at += if rest.starts_with('[') && !rest.starts_with("[]") {
                    0
                } else {
                    2
                };
            }
            _ => {}
        }
        self.typed = None;
        let result = self.change(text, popup.start..end, value);
        self.set_position(at);
        self.reveal = true;
        if again {
            self.complete(result.as_deref().unwrap_or(text), analysis, false);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    use std::fs;

    fn typing(base: &str, query: &str) -> (Document, String, Analysis) {
        let a = analyze(base);
        let mut d = Document::new(base);
        d.set_position(base.len());
        let mut s = base.to_owned();
        for ch in query.chars() {
            s = d.update(Input::Type(ch.to_string()), &s, &a).unwrap();
        }
        (d, s, a)
    }

    #[test]
    fn antora_suggests_modules_anchors_and_partials() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../examples/antora")
            .canonicalize()
            .unwrap();
        let catalog = Arc::new(adoctra_antora::Catalog::discover(&root).unwrap());
        for (src, want) in [
            ("xref:admin:set", "xref:admin:settings.adoc[]"),
            (
                "xref:admin:settings.adoc#ed",
                "xref:admin:settings.adoc#editor[]",
            ),
            ("include::partial$t", "include::partial$tip.adoc[]"),
            ("image::mo", "image::modules.svg[]"),
        ] {
            let mut d = Document::new(src);
            let mut a = analyze(src);
            a.antora = Some((catalog.clone(), root.join("modules/ROOT/pages/index.adoc")));
            d.set_position(src.len());
            d.complete(src, &a, true);
            assert_eq!(
                d.update(Input::Tab { outdent: false }, src, &a).as_deref(),
                Some(want),
                "{src}"
            );
        }
    }

    #[test]
    fn english_macro_hints_keep_the_ascii_doc_spelling() {
        let mut d = Document::new("ima");
        d.english_templates = true;
        d.set_position(3);
        d.complete("ima", &analyze("ima"), true);
        let entries = &d.completion.as_ref().unwrap().entries;
        assert!(entries.contains(&("image::".into(), "Image".into())));
        assert!(entries.contains(&("image:".into(), "Inline image".into())));
    }

    #[test]
    fn completes_names_and_section_titles_as_one_change() {
        let base = "= Книга\n:project-name: Adoctra\n\n[[intro]]\n== Введение\n\nТекст ";
        for (query, expected) in [
            ("{proje", "{project-name}"),
            ("<<int", "<<intro>>"),
            ("xref:вве", "xref:intro[]"),
        ] {
            let (mut d, s, a) = typing(base, query);
            let result = d.update(Input::Tab { outdent: false }, &s, &a).unwrap();
            assert_eq!(result, format!("{base}{expected}"));
            assert_eq!(d.range().end, result.len());
            assert_eq!(d.update(Input::Undo(false), &result, &a).unwrap(), s);
        }
    }

    #[test]
    fn complete_existing_target_preserves_caption_and_delimiters() {
        let base = "= Книга\n:project-name: Demo\n\n[[intro]]\n== Введение\n\n";
        for (src, want) in [
            ("xref:in|valid[См.]", "xref:intro[См.]"),
            ("<<in|valid,см.>>", "<<intro,см.>>"),
            ("{pro|duct}", "{project-name}"),
        ] {
            let at = base.len() + src.find('|').unwrap();
            let text = format!("{base}{}", src.replace('|', ""));
            let a = analyze(&text);
            let mut d = Document::new(&text);
            d.set_position(at);
            d.update(Input::Complete, &text, &a);
            assert_eq!(
                d.update(Input::Enter, &text, &a).unwrap(),
                format!("{base}{want}")
            );
        }
    }

    #[test]
    fn navigation_cancel_and_manual_invocation() {
        let (mut d, s, a) = typing("", "ima");
        d.update(Input::Move(Motion::Down, false), &s, &a);
        assert_eq!(d.completion.as_ref().unwrap().selected, 1);
        d.update(Input::Action(Action::Escape), &s, &a);
        assert!(d.completion.is_none());
        d.update(Input::Complete, &s, &a);
        let result = d.update(Input::Choose(1), &s, &a).unwrap();
        assert_eq!(result, "image:[]");
        assert_eq!(d.range().end, "image:".len());
        let (mut d, s, a) = typing("См. ", "foo");
        let value = d.update(Input::Enter, &s, &a).unwrap();
        assert_eq!(value, "См. footnote:[]");
        assert_eq!(d.range().end, value.len() - 1);
    }

    #[test]
    fn skips_code_and_escaped_macros() {
        for (base, query) in [
            ("----\n", "ima"),
            ("////\n", "{"),
            ("++++\n", "ima"),
            ("", r"\image:"),
            ("", r"\{"),
            ("// ", "ima"),
            ("latexmath:[", r"\frac{"),
        ] {
            let (mut d, s, a) = typing(base, query);
            assert!(d.completion.is_none(), "{s}");
            d.update(Input::Complete, &s, &a);
            assert!(d.completion.is_none(), "{s}");
        }
    }

    #[test]
    fn paths_follow_imagesdir_filter_extensions_and_reject_stale_results() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let doc = root.join("main.adoc");
        fs::write(&doc, "").unwrap();
        fs::create_dir_all(root.join("img/фото")).unwrap();
        fs::write(root.join("img/фото/Лето 1.PNG"), "").unwrap();
        fs::write(root.join("img/фото/текст.txt"), "").unwrap();
        assert!(
            files(&doc, "")
                .unwrap()
                .iter()
                .all(|e| e.name != "main.adoc")
        );
        assert!(files(&doc, "../").is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root, root.join("jump")).unwrap();
            assert!(files(&doc, "jump").is_none());
        }
        let base = "= Глава\n:imagesdir: img\n\n";
        let (mut d, s, a) = typing(base, "image::ф");
        let _task = d.path_task(Some(&doc));
        let request = |d: &Document| {
            d.completion
                .as_ref()
                .unwrap()
                .directory
                .as_ref()
                .unwrap()
                .request
                .clone()
                .unwrap()
        };
        let first = request(&d);
        d.paths_loaded(first.clone(), files(&doc, "img").unwrap());
        let s = d.update(Input::Enter, &s, &a).unwrap();
        assert_eq!(s, format!("{base}image::фото/"));
        let _task = d.path_task(Some(&doc));
        let second = request(&d);
        d.paths_loaded(first, files(&doc, "img").unwrap());
        assert!(d.completion.as_ref().unwrap().entries.is_empty());
        d.paths_loaded(second, files(&doc, "img/фото").unwrap());
        assert_eq!(d.completion.as_ref().unwrap().entries.len(), 1);
        let result = d.update(Input::Enter, &s, &a).unwrap();
        assert_eq!(result, format!("{base}image::фото/Лето 1.PNG[]"));
        let (mut d, s, a) = typing("", "include::");
        let _task = d.path_task(Some(&doc));
        let late = request(&d);
        d.update(Input::Action(Action::Escape), &s, &a);
        d.paths_loaded(late, files(&doc, "").unwrap());
        assert!(d.completion.is_none());
    }
}
