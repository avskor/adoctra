//! Local spelling dictionaries are shared by tabs and loaded once on the parse worker.
use crate::analysis::{Analysis, Mark, Tone, tone};
use adoctra_core::Severity;
use adoctra_spell::Languages;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    pub enabled: bool,
}
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config(pub Vec<Entry>);
impl Config {
    pub fn add(&mut self, path: PathBuf) -> Result<(), String> {
        if path.to_str().is_none() || !path.is_file() || !path.with_extension("aff").is_file() {
            return Err(ui_format!(
                "Нужна пара файлов .dic и .aff с одинаковым именем · {}",
                "Expected matching .dic and .aff files · {}",
                path.display()
            ));
        }
        if let Some(e) = self.0.iter_mut().find(|e| e.path == path) {
            e.enabled = true;
        } else {
            self.0.push(Entry {
                path,
                enabled: true,
            });
        }
        Ok(())
    }
}
#[derive(Default)]
struct Loaded {
    dictionaries: Languages,
    errors: Vec<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Ignore,
    Personal,
    Project,
}
pub type Words = Arc<std::collections::BTreeSet<String>>;
#[derive(Default, Clone)]
pub struct Terms {
    pub ignored: Words,
    pub personal: Words,
    pub project: Option<Words>,
}
impl Terms {
    fn contains(&self, word: &str) -> bool {
        self.ignored.contains(word)
            || self.personal.contains(word)
            || self.project.as_ref().is_some_and(|set| set.contains(word))
    }
}
#[derive(Default, Clone)]
pub struct Checker {
    pub terms: Terms,
    pub config: Config,
    cache: Arc<OnceLock<Loaded>>,
}
impl Checker {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            ..Default::default()
        }
    }
    pub fn same_dictionaries(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cache, &other.cache)
    }
    pub fn enabled(&self) -> bool {
        self.config.0.iter().any(|e| e.enabled)
    }
    pub fn failed(&self) -> bool {
        self.cache
            .get()
            .is_some_and(|cache| !cache.errors.is_empty())
    }
    pub fn suggestions(&self, word: &str) -> Vec<String> {
        self.cache
            .get()
            .map_or_else(Vec::new, |loaded| loaded.dictionaries.suggest(word))
    }
    pub fn check(&self, text: &str, a: &mut Analysis) {
        self.check_limited(text, a, usize::MAX)
    }
    pub fn check_limited(&self, text: &str, a: &mut Analysis, limit: usize) {
        if !self.enabled() {
            return;
        }
        let loaded = self.cache.get_or_init(|| {
            let mut loaded = Loaded::default();
            for entry in self.config.0.iter().filter(|e| e.enabled) {
                match adoctra_spell::load(&entry.path) {
                    Ok(dict) => loaded.dictionaries.add(dict),
                    Err(err) => loaded
                        .errors
                        .push(format!("{} · {err}", entry.path.display())),
                }
            }
            loaded
        });
        for error in &loaded.errors {
            a.marks.push(Mark {
                spelling: false,
                start: (0, 0),
                end: (0, 0),
                bytes: 0..0,
                display_col: 0,
                severity: Severity::Warning,
                message: ui_format!(
                    "Не удалось загрузить словарь. {error}",
                    "Could not load dictionary. {error}"
                ),
            });
        }
        if !loaded.dictionaries.is_empty() {
            scan(&loaded.dictionaries, &self.terms, text, a, limit);
        }
        a.marks.sort_by_key(|m| m.start);
    }
}

fn scan(languages: &Languages, terms: &Terms, text: &str, a: &mut Analysis, limit: usize) {
    let mut cache = HashMap::new();
    let mut runs = a.runs.iter().peekable();
    for (line, &start) in a.line_starts.iter().enumerate() {
        let end = a.line_starts.get(line + 1).copied().unwrap_or(text.len());
        let source = &text[start..end];
        let mut skip = Vec::new();
        while let Some(run) = runs.next_if(|r| r.line == line) {
            if matches!(
                tone(run.kind),
                Some(Tone::Verbatim | Tone::Markup | Tone::Comment | Tone::Link)
            ) {
                skip.push(&run.range);
            }
        }
        for (pos, word) in source.unicode_word_indices() {
            let stop = pos + word.len();
            if !word.chars().any(char::is_alphabetic)
                || word.chars().any(|c| c.is_numeric() || c == '_')
                || skip.iter().any(|r| pos < r.end && stop > r.start)
                || *cache
                    .entry(word)
                    .or_insert_with(|| terms.contains(word) || languages.check(word))
            {
                continue;
            }
            if a.marks.len() >= limit {
                return;
            }
            let col = source[..pos].chars().count();
            a.marks.push(Mark {
                spelling: true,
                start: (line, col),
                end: (line, col + word.chars().count()),
                display_col: source[..pos].graphemes(true).count(),
                bytes: start + pos..start + stop,
                severity: Severity::Info,
                message: ui_format!("Нет в словарях · {word}", "Not in dictionaries · {word}"),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;
    #[test]
    fn multilingual_prose_excludes_markup_code_and_links() {
        let mut languages = Languages::default();
        for word in ["Привет", "hello", "español"] {
            languages.add(
                adoctra_spell::Dictionary::new("SET UTF-8\n", &format!("1\n{word}\n")).unwrap(),
            );
        }
        let src = "= Привет\n\nhello español *ошбка* `variable` https://example.com\n\n// hidden\n\n[source,rust]\n----\nfn main() {}\n----\n\n:attr: value\n\n{attr}";
        let mut a = analyze(src);
        a.marks.clear();
        scan(&languages, &Terms::default(), src, &mut a, usize::MAX);
        assert_eq!(
            a.marks
                .iter()
                .map(|m| &src[m.bytes.clone()])
                .collect::<Vec<_>>(),
            ["ошбка"]
        );
        assert_eq!(a.marks[0].start, (2, 15));
    }
    #[test]
    fn terms_match_exactly_and_ignore_stays_local() {
        let mut languages = Languages::default();
        languages.add(adoctra_spell::Dictionary::new("SET UTF-8\n", "1\nhello\n").unwrap());
        let src = "hello Local Personal Project local";
        let mut terms = Terms::default();
        Arc::make_mut(&mut terms.personal).insert("Personal".into());
        terms.project = Some(Arc::new(["Project".to_owned()].into()));
        let other = terms.clone();
        Arc::make_mut(&mut terms.ignored).insert("Local".into());
        assert!(!other.contains("Local"));
        let mut a = analyze(src);
        a.marks.clear();
        scan(&languages, &terms, src, &mut a, usize::MAX);
        assert_eq!(
            a.marks
                .iter()
                .map(|m| &src[m.bytes.clone()])
                .collect::<Vec<_>>(),
            ["local"]
        );
    }
    #[test]
    fn missing_dictionary_does_not_flag_every_word() {
        let c = Checker::new(Config(vec![Entry {
            enabled: true,
            path: "absent.dic".into(),
        }]));
        let mut a = analyze("hello world");
        c.check("hello world", &mut a);
        assert!(c.failed());
        assert_eq!(a.marks.len(), 1);
        assert_eq!(a.marks[0].severity, Severity::Warning);
    }
}
