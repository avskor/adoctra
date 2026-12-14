//! Offline experiment. No dictionary or network access is needed to build.
use adoctra_spell::{Dictionary, Languages};
use std::{env, fs, hint::black_box, path::Path, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const RU: &str = "документ документа документу документом документы документов документами документах редактировать редактируем редактировались проверка проверки проверками настройками заголовками изображений руководством сохранённый сохраненный пользователями подключённые предложениях работающий русскоязычный программа компьютере ещё всё ёж";
const EN: &str = "document documents documentation editor editing edited running settings changes children better files saving saved connection connections processing processed beautiful information images included includes sections reference examples table working couldn't spelling";
const RU_ERRORS: &str = "дакумент документ
докуметн документ
документовв документов
редакторр редактор
проврека проверка
проверкаа проверка
орфаграфия орфография
програма программа
сахранить сохранить
изоброжение изображение
файлл файл
загаловок заголовок
ссыллка ссылка
настройкми настройками
полезнй полезный
компьютр компьютер
пользовтель пользователь
теккст текст
страницца страница
ошипка ошибка
дакумнет документ
ридоктор редактор
прверкка проверка
сахронить сохранить
орфорграфии орфографии";
const EN_ERRORS: &str = "documant document
documetn document
documnts documents
editro editor
speling spelling
chekking checking
langauge language
recieve receive
seperate separate
definately definitely
configuraton configuration
exampel example
refernece reference
fiel file
setings settings
imgae image
wrting writing
sugestion suggestion
adress address
erorr error
documantion documentation
edittorrr editor
referancee reference
configrationn configuration
spelingg spelling";

fn memory(field: &str) -> Option<usize> {
    fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|s| s.strip_prefix(field))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn load(dir: &Path, lang: &str) -> Result<Dictionary> {
    let start = Instant::now();
    let dict = adoctra_spell::load(&dir.join(format!("{lang}.dic")))?;
    println!(
        "{lang} load_ms={:.2}",
        start.elapsed().as_secs_f64() * 1000.
    );
    Ok(dict)
}

fn evaluate(dict: &Dictionary, lang: &str, correct: &str, pairs: &str, terms: &str) {
    let words: Vec<_> = correct.split_whitespace().collect();
    let rejected: Vec<_> = words.iter().copied().filter(|w| !dict.check(w)).collect();
    println!(
        "{lang} correct={}/{} rejected={rejected:?}",
        words.len() - rejected.len(),
        words.len()
    );
    println!(
        "{lang} unknown_terms={:?}",
        terms
            .split_whitespace()
            .filter(|w| !dict.check(w))
            .collect::<Vec<_>>()
    );
    for ngrams in [false, true] {
        let mode = if ngrams { "default" } else { "fast" };
        let suggester = dict.suggester().with_ngram_suggestions(ngrams);
        let mut samples = Vec::new();
        let (mut first, mut five) = (0, 0);
        let mut suggestions = Vec::new();
        for pair in pairs.lines() {
            let (word, expected) = pair.split_once(' ').unwrap();
            if dict.check(word) {
                println!("{word}: accepted");
                continue;
            }
            let start = Instant::now();
            suggester.suggest(word, &mut suggestions);
            samples.push(start.elapsed().as_secs_f64() * 1000.);
            let rank = suggestions.iter().position(|v| v == expected);
            first += usize::from(rank == Some(0));
            five += usize::from(matches!(rank, Some(0..5)));
            println!(
                "{word} -> {expected} | {}",
                suggestions
                    .iter()
                    .take(5)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        samples.sort_by(f64::total_cmp);
        let n = samples.len();
        println!(
            "{lang} {mode} detected={n}/{} first={first} top5={five}",
            pairs.lines().count()
        );
        if n != 0 {
            println!(
                "{lang} {mode} suggest_ms median={:.2} p95={:.2} max={:.2}",
                (samples[(n - 1) / 2] + samples[n / 2]) / 2.,
                samples[(95 * n).div_ceil(100) - 1],
                samples[n - 1]
            );
        }
    }
}
fn main() -> Result<()> {
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--validate")) {
        let file = env::args_os().nth(2).ok_or("Expected a .dic path")?;
        adoctra_spell::load(Path::new(&file))?;
        return Ok(());
    }
    let dir = env::args_os()
        .nth(1)
        .ok_or("Usage: spell-probe <dictionary directory> [--dict file.dic] [words...]")?;
    let dir = Path::new(&dir);
    let base = memory("VmRSS:");
    let ru = load(dir, "ru_RU")?;
    let en = load(dir, "en_US")?;
    if let (Some(before), Some(after)) = (base, memory("VmRSS:")) {
        println!(
            "rss_delta_mib={:.2}",
            after.saturating_sub(before) as f64 / 1024.
        );
    }
    let dict = |w: &str| {
        if w.starts_with(|c: char| c.is_ascii_alphabetic()) {
            &en
        } else {
            &ru
        }
    };
    let mut custom = env::args_os().skip(2).peekable();
    if custom.peek().is_some() {
        let mut languages = Languages::default();
        languages.add(ru);
        languages.add(en);
        while custom.peek().is_some_and(|s| s == "--dict") {
            custom.next();
            let path = custom.next().ok_or("Expected a .dic path after --dict")?;
            languages.add(adoctra_spell::load(Path::new(&path))?);
        }
        if custom.peek().is_none() {
            return Err("Specify at least one word to check".into());
        }
        for word in custom {
            let word = word.to_string_lossy();
            if languages.check(&word) {
                println!("{word}: OK")
            } else {
                let out = languages.suggest(&word);
                println!("{word}: {}", out.join(", "));
            }
        }
        return Ok(());
    }
    let mut custom = env::args_os()
        .skip(2)
        .map(|w| w.to_string_lossy().into_owned())
        .peekable();
    if custom.peek().is_some() {
        for word in custom {
            let d = dict(&word);
            let mut out = Vec::new();
            if d.check(&word) {
                println!("{word}: OK")
            } else {
                d.suggest(&word, &mut out);
                println!("{word}: {}", out.join(", "));
            }
        }
        return Ok(());
    }
    let words: Vec<_> = RU
        .split_whitespace()
        .chain(EN.split_whitespace())
        .chain(
            RU_ERRORS
                .lines()
                .chain(EN_ERRORS.lines())
                .map(|s| s.split_once(' ').unwrap().0),
        )
        .collect();
    let start = Instant::now();
    let accepted = words
        .iter()
        .cycle()
        .take(100_000)
        .filter(|w| dict(w).check(black_box(w)))
        .count();
    println!(
        "100000 checks_ms={:.2} accepted={accepted}",
        start.elapsed().as_secs_f64() * 1000.
    );
    evaluate(
        &ru,
        "ru_RU",
        RU,
        RU_ERRORS,
        "автодополнение микросервис репозиторий интерфейс сервер компилятор разметка",
    );
    evaluate(
        &en,
        "en_US",
        EN,
        EN_ERRORS,
        "Adoctra AsciiDoc PostgreSQL Kubernetes GitHub Rust API Markdown",
    );
    if let Some(peak) = memory("VmHWM:") {
        println!("peak_mib={:.2}", peak as f64 / 1024.);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn benchmark_inputs_are_distinct_and_have_one_expected_correction() {
        for (valid, errors) in [(RU, RU_ERRORS), (EN, EN_ERRORS)] {
            let mut seen: HashSet<_> = valid.split_whitespace().collect();
            assert_eq!(seen.len(), 30);
            for pair in errors.lines() {
                let (typo, correction) = pair.split_once(' ').unwrap();
                assert!(!correction.is_empty() && !correction.contains(' '));
                assert_ne!(typo, correction);
                assert!(seen.insert(typo));
            }
            assert_eq!(seen.len(), 55);
        }
    }

    #[test]
    fn both_modes_work_with_utf8_without_downloads() {
        let dictionary = Dictionary::new("SET UTF-8\nTRY ошибка\n", "1\nошибка\n").unwrap();
        assert!(dictionary.check("ошибка"));
        assert!(!dictionary.check("ошибкаа"));
        for ngrams in [false, true] {
            let mut suggestions = Vec::new();
            dictionary
                .suggester()
                .with_ngram_suggestions(ngrams)
                .suggest("ошибкаа", &mut suggestions);
            assert!(suggestions.iter().any(|s| s == "ошибка"));
        }
    }
}
