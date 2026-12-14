//! Shared by the editor and spell-probe. No system dictionaries or network.
pub use spellbook::Dictionary;
use std::{fs, io, path::Path};

pub fn load(path: &Path) -> io::Result<Dictionary> {
    let read = |file: &Path| {
        fs::read_to_string(file)
            .map_err(|e| io::Error::new(e.kind(), format!("{} · {e}", file.display())))
    };
    let aff = read(&path.with_extension("aff"))?;
    let dic = read(path)?;
    let dic = dic.trim_start_matches('\u{feff}');
    if dic
        .lines()
        .next()
        .and_then(|n| n.trim().parse::<usize>().ok())
        .is_none()
        || dic.lines().skip(1).all(|s| s.trim().is_empty())
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Dictionary::new(aff.trim_start_matches('\u{feff}'), dic)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{e:?}")))
}

#[derive(Default)]
pub struct Languages(Vec<Dictionary>);
impl Languages {
    pub fn add(&mut self, dict: Dictionary) {
        self.0.push(dict);
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn check(&self, word: &str) -> bool {
        self.0.iter().any(|dict| dict.check(word))
    }
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut candidates = Vec::new();
        for ngrams in [false, true] {
            for dict in &self.0 {
                dict.suggester()
                    .with_ngram_suggestions(ngrams)
                    .suggest(word, &mut candidates);
                for suggestion in candidates.drain(..) {
                    if !out.contains(&suggestion) {
                        out.push(suggestion);
                    }
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_all_languages_including_two_with_the_same_alphabet() {
        let mut langs = Languages::default();
        for word in ["текст", "hello", "español"] {
            langs.add(Dictionary::new("SET UTF-8\n", &format!("1\n{word}\n")).unwrap());
        }
        for word in ["текст", "hello", "español"] {
            assert!(langs.check(word));
        }
        assert!(!langs.check("españoll"));
        assert!(langs.suggest("españoll").iter().any(|s| s == "español"));
    }
}
