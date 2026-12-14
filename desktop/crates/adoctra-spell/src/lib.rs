//! Shared by the editor and spell-probe. No system dictionaries or network.
pub use spellbook::Dictionary;
use std::{fs, io, path::Path};

use encoding_rs::{Encoding, UTF_8};
use unicode_script::{Script, UnicodeScript};

fn encoding(aff: &[u8]) -> io::Result<&'static Encoding> {
    for line in aff
        .strip_prefix(&[0xef, 0xbb, 0xbf])
        .unwrap_or(aff)
        .split(|b| *b == b'\n')
    {
        let mut fields = line
            .split(u8::is_ascii_whitespace)
            .filter(|s| !s.is_empty());
        if fields.next() == Some(b"SET") {
            let name = fields.next().unwrap_or_default();
            let enc = Encoding::for_label(name)
                .filter(|e| e.is_ascii_compatible())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("Unsupported Hunspell SET {}", String::from_utf8_lossy(name)),
                    )
                })?;
            return Ok(enc);
        }
    }
    Ok(UTF_8)
}
fn decode(bytes: &[u8], enc: &'static Encoding) -> io::Result<String> {
    enc.decode_without_bom_handling_and_without_replacement(bytes)
        .map(|s| s.trim_start_matches('\u{feff}').to_owned())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid {} data", enc.name()),
            )
        })
}

fn pair(path: &Path) -> io::Result<(String, String)> {
    let rules = fs::read(path.with_extension("aff"))?;
    let enc = encoding(&rules)?;
    let aff = decode(&rules, enc)?;
    let dic = decode(&fs::read(path)?, enc)?;
    Ok((aff, dic))
}
pub fn load(path: &Path) -> io::Result<Dictionary> {
    let (aff, dic) = pair(path)?;
    parse(&aff, &dic)
}
fn parse(aff: &str, dic: &str) -> io::Result<Dictionary> {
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
pub struct Languages(Vec<(Option<Script>, Dictionary)>);

fn script(word: &str) -> Option<Script> {
    word.chars().find(|c| c.is_alphabetic()).map(|c| c.script())
}

// A hint only. Mixed dictionaries and borrowed words still get the full fallback.
fn dominant(dic: &str) -> Option<Script> {
    let mut counts = std::collections::HashMap::new();
    for line in dic.lines().skip(1).take(4096) {
        if let Some(s) = script(line.split('/').next().unwrap_or_default()) {
            *counts.entry(s).or_insert(0usize) += 1;
        }
    }
    let total: usize = counts.values().sum();
    counts
        .into_iter()
        .find(|(_, n)| *n > total / 2)
        .map(|(s, _)| s)
}

impl Languages {
    pub fn add(&mut self, dict: Dictionary) {
        self.0.push((None, dict));
    }
    pub fn load(&mut self, path: &Path) -> io::Result<()> {
        let (aff, dic) = pair(path)?;
        self.0.push((dominant(&dic), parse(&aff, &dic)?));
        Ok(())
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn check(&self, word: &str) -> bool {
        if let [(.., dict)] = self.0.as_slice() {
            return dict.check(word);
        }
        let hint = script(word);
        [true, false].into_iter().any(|first| {
            self.0
                .iter()
                .any(|(s, dict)| (*s == hint) == first && dict.check(word))
        })
    }
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut candidates = Vec::new();
        for ngrams in [false, true] {
            for (_, dict) in &self.0 {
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
    fn legacy_sets_are_strict_and_apply_to_both_files() {
        for (set, bytes, word) in [
            ("ISO8859-1", b"Stra\xdfe".as_slice(), "Straße"),
            ("ISO8859-2", b"ksi\xb1\xbfka".as_slice(), "książka"),
            ("windows-1251", b"\xf1\xeb\xee\xe2\xee".as_slice(), "слово"),
        ] {
            let rules = format!("# comment\r\nSET {set}\r\n");
            let enc = encoding(rules.as_bytes()).unwrap();
            let entry = decode(bytes, enc).unwrap();
            assert_eq!(entry, word);
            assert!(parse(&rules, &format!("1\n{entry}\n")).unwrap().check(word));
        }
        assert!(encoding(b"SET xyzzy").is_err());
        assert!(decode(b"\xff", UTF_8).is_err());
        assert_eq!(encoding(b"# SET ISO8859-2").unwrap(), UTF_8);
    }
    #[test]
    fn script_hint_keeps_mixed_dictionary_entries() {
        let dic = "3\nкнига\nтекст\nhello\n";
        let hint = dominant(dic);
        assert_eq!(hint, Some(Script::Cyrillic));
        let langs = Languages(vec![
            (hint, parse("SET UTF-8\n", dic).unwrap()),
            (
                Some(Script::Latin),
                parse("SET UTF-8\n", "1\nworld\n").unwrap(),
            ),
        ]);
        for word in ["книга", "world", "hello"] {
            assert!(langs.check(word));
        }
        assert!(!langs.check("wrld"));
    }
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
