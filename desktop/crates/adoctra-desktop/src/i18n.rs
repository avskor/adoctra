//! One UI language per process, shared by the window, workers and DBusMenu.
//! Store both labels for static menus and notices so they can be redrawn.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    System,
    Russian,
    English,
}

impl Language {
    fn resolve(self, locale: Option<&str>) -> bool {
        match self {
            Self::Russian => false,
            Self::English => true,
            Self::System => locale.is_some_and(|tag| {
                let primary = tag.split(['-', '_', '.', '@']).next().unwrap_or_default();
                !primary.is_empty() && !primary.eq_ignore_ascii_case("ru")
            }),
        }
    }

    pub fn english(self) -> bool {
        self.resolve(sys_locale::get_locale().as_deref())
    }

    pub fn apply(self) {
        set_english(self.english());
    }
}

#[cfg(not(test))]
mod current {
    use std::sync::atomic::{AtomicBool, Ordering};
    static ENGLISH: AtomicBool = AtomicBool::new(false);
    pub fn english() -> bool {
        ENGLISH.load(Ordering::Relaxed)
    }
    pub(super) fn set_english(value: bool) {
        ENGLISH.store(value, Ordering::Relaxed);
    }
}

// Parallel tests create independent workspaces in one process.
#[cfg(test)]
mod current {
    use std::cell::Cell;
    thread_local! { static ENGLISH: Cell<bool> = const { Cell::new(false) }; }
    pub fn english() -> bool {
        ENGLISH.get()
    }
    pub(super) fn set_english(value: bool) {
        ENGLISH.set(value);
    }
}

pub use current::english;
use current::set_english;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Label(pub &'static str, pub &'static str);

impl Label {
    pub fn get(self) -> &'static str {
        tr(self.0, self.1)
    }
}

pub fn tr(ru: &'static str, en: &'static str) -> &'static str {
    if english() { en } else { ru }
}

// Keep Rust's format-string checks and named captures for both languages.
macro_rules! ui_format {
    ($ru:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::english() {
            format!($en $(, $arg)*)
        } else {
            format!($ru $(, $arg)*)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn language_selection() {
        for tag in ["ru", "RU-ru", "ru_RU.UTF-8"] {
            assert!(!Language::System.resolve(Some(tag)));
        }
        for tag in ["en-GB", "de_DE", "fr"] {
            assert!(Language::System.resolve(Some(tag)));
        }
        assert!(!Language::System.resolve(None));
        assert!(Language::English.resolve(Some("ru")));
        assert!(!Language::Russian.resolve(Some("en-US")));
    }
}
