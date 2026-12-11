//! The interface's languages. The English text in the code is the key: `t!("Settings")`, or
//! `t!("{name}'s stream", name = name)` with named blanks, since word order changes between
//! languages. Each other language is a JSON file of English to translation in `locales/`, built
//! into the program; only the language in use is read, once, and English reads nothing at all.
//! A text missing from a file shows in English.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// The interface's text in the language in use, from its English.
macro_rules! t {
    ($text:literal) => {
        $crate::i18n::text($text)
    };
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::fill($crate::i18n::text($text), &[$((stringify!($name), &$value as &dyn std::fmt::Display)),+])
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    English,
    Spanish,
    Portuguese,
    French,
    German,
    Italian,
    Polish,
    Russian,
    Turkish,
}

impl Language {
    pub const ALL: [Language; 9] = [
        Language::English,
        Language::Spanish,
        Language::Portuguese,
        Language::French,
        Language::German,
        Language::Italian,
        Language::Polish,
        Language::Russian,
        Language::Turkish,
    ];

    /// Its name in itself, as language lists show it.
    pub fn name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Spanish => "Español",
            Language::Portuguese => "Português do Brasil",
            Language::French => "Français",
            Language::German => "Deutsch",
            Language::Italian => "Italiano",
            Language::Polish => "Polski",
            Language::Russian => "Русский",
            Language::Turkish => "Türkçe",
        }
    }

    /// Its code, as `--language` takes it.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Spanish => "es",
            Language::Portuguese => "pt-BR",
            Language::French => "fr",
            Language::German => "de",
            Language::Italian => "it",
            Language::Polish => "pl",
            Language::Russian => "ru",
            Language::Turkish => "tr",
        }
    }

    pub fn of_code(code: &str) -> Option<Language> {
        let code = code.to_ascii_lowercase();
        Language::ALL.into_iter().find(|l| l.code().eq_ignore_ascii_case(&code) || l.code().split('-').next() == Some(code.as_str()))
    }

    /// Its translations: English to this language.
    fn source(self) -> &'static str {
        match self {
            Language::English => "{}",
            Language::Spanish => include_str!("../locales/es.json"),
            Language::Portuguese => include_str!("../locales/pt-BR.json"),
            Language::French => include_str!("../locales/fr.json"),
            Language::German => include_str!("../locales/de.json"),
            Language::Italian => include_str!("../locales/it.json"),
            Language::Polish => include_str!("../locales/pl.json"),
            Language::Russian => include_str!("../locales/ru.json"),
            Language::Turkish => include_str!("../locales/tr.json"),
        }
    }

    /// The language Windows shows its own interface in, if Chigocord has it; else English.
    pub fn of_windows() -> Language {
        // SAFETY: no arguments; it reads the user's setting.
        let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
        Language::of_primary(id & 0x3FF)
    }

    /// From a Windows primary language id.
    fn of_primary(primary: u16) -> Language {
        match primary {
            0x0A => Language::Spanish,
            0x16 => Language::Portuguese,
            0x0C => Language::French,
            0x07 => Language::German,
            0x10 => Language::Italian,
            0x15 => Language::Polish,
            0x19 => Language::Russian,
            0x1F => Language::Turkish,
            _ => Language::English,
        }
    }

    fn index(self) -> usize {
        Language::ALL.iter().position(|l| *l == self).unwrap_or(0)
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);
static TABLES: [OnceLock<HashMap<Box<str>, &'static str>>; Language::ALL.len()] = [const { OnceLock::new() }; Language::ALL.len()];

/// Shows the interface in `language` from the next frame on.
pub fn set(language: Language) {
    CURRENT.store(language.index() as u8, Ordering::Relaxed);
}

pub fn current() -> Language {
    Language::ALL.get(CURRENT.load(Ordering::Relaxed) as usize).copied().unwrap_or_default()
}

/// `english` in the language in use (`t!` calls this).
pub fn text(english: &'static str) -> &'static str {
    let language = current();
    if language == Language::English {
        return english;
    }
    table(language).get(english).copied().unwrap_or(english)
}

/// The language's translations, read the first time they are needed. The texts stay for the
/// whole run, so they are handed out as `'static`.
fn table(language: Language) -> &'static HashMap<Box<str>, &'static str> {
    TABLES[language.index()].get_or_init(|| {
        let read: HashMap<String, String> = serde_json::from_str(language.source()).unwrap_or_default();
        read.into_iter().filter(|(_, text)| !text.is_empty()).map(|(english, text)| (english.into_boxed_str(), &*Box::leak(text.into_boxed_str()))).collect()
    })
}

/// A day as the language writes it, such as "March 5, 2026".
pub fn date(day: &impl chrono::Datelike) -> String {
    let months = [
        t!("January"), t!("February"), t!("March"), t!("April"), t!("May"), t!("June"), t!("July"), t!("August"), t!("September"), t!("October"), t!("November"), t!("December"),
    ];
    t!("{month} {day}, {year}", month = months[day.month0() as usize % 12], day = day.day(), year = day.year())
}

/// The day of the week's name.
pub fn weekday(day: &impl chrono::Datelike) -> &'static str {
    let days = [t!("Monday"), t!("Tuesday"), t!("Wednesday"), t!("Thursday"), t!("Friday"), t!("Saturday"), t!("Sunday")];
    days[day.weekday().num_days_from_monday() as usize % 7]
}

/// Puts the values in their blanks (`{name}`); `{{` and `}}` are braces.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            out.push_str(&rest[..1]);
            rest = &rest[2..];
        } else if let Some(end) = rest.find('}').filter(|_| rest.starts_with('{'))
            && let Some((_, value)) = values.iter().find(|(name, _)| *name == &rest[1..end])
        {
            out.push_str(&value.to_string());
            rest = &rest[end + 1..];
        } else {
            out.push_str(&rest[..1]);
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::i18n::*;

    #[test]
    fn blanks_are_filled_by_name() {
        let name = "Ana";
        assert_eq!(t!("{name}'s stream", name = name), "Ana's stream");
        assert_eq!(fill("{b} then {a}, {{a}} {missing}", &[("a", &1), ("b", &"two")]), "two then 1, {a} {missing}");
    }

    #[test]
    fn windows_languages_map_to_ours() {
        assert_eq!(Language::of_primary(0x0A), Language::Spanish);
        assert_eq!(Language::of_primary(0x16), Language::Portuguese);
        assert_eq!(Language::of_primary(0x11), Language::English);
        assert_eq!(Language::of_code("pt"), Some(Language::Portuguese));
        assert_eq!(Language::of_code("PT-br"), Some(Language::Portuguese));
        assert_eq!(Language::of_code("xx"), None);
    }

    /// Every `t!("…")` text in the code outside comments and tests, unescaped.
    fn texts_in_code() -> BTreeSet<String> {
        let mut texts = BTreeSet::new();
        let mut stack = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))];
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(std::fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().path()));
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            let code = source.split("\n#[cfg(test)]").next().unwrap_or_default();
            let mut rest = code;
            while let Some(at) = rest.find("t!(") {
                let before = &rest[..at];
                let line = &before[before.rfind('\n').map_or(0, |n| n + 1)..];
                let named = before.chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_');
                rest = rest[at + 3..].trim_start();
                if named || line.contains("//") || !rest.starts_with('"') {
                    continue;
                }
                rest = &rest[1..];
                let mut text = String::new();
                let mut chars = rest.char_indices().peekable();
                while let Some((i, c)) = chars.next() {
                    match c {
                        '"' => {
                            rest = &rest[i..];
                            break;
                        }
                        '\\' => match chars.next().map(|(_, e)| e) {
                            Some('n') => text.push('\n'),
                            Some('t') => text.push('\t'),
                            Some('r') => text.push('\r'),
                            Some('0') => text.push('\0'),
                            // A line ending in a backslash goes on without its break and indent.
                            Some('\r' | '\n') => while chars.next_if(|(_, c)| c.is_whitespace()).is_some() {},
                            Some('u') => {
                                let hex: String = chars.by_ref().map(|(_, c)| c).take_while(|c| *c != '}').filter(char::is_ascii_hexdigit).collect();
                                text.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                            }
                            Some(other) => text.push(other),
                            None => {}
                        },
                        c => text.push(c),
                    }
                }
                texts.insert(text);
            }
        }
        texts
    }

    fn blanks(text: &str) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let mut rest = text.replace("{{", "").replace("}}", "");
        while let (Some(open), Some(close)) = (rest.find('{'), rest.find('}')) {
            if close > open {
                found.insert(rest[open + 1..close].to_owned());
            }
            rest = rest[close + 1..].to_owned();
        }
        found
    }

    #[test]
    fn every_language_has_every_text_with_its_blanks() {
        let code = texts_in_code();
        assert!(code.len() > 100, "the scan found only {} texts", code.len());
        for language in Language::ALL.into_iter().skip(1) {
            let table: BTreeMap<String, String> = serde_json::from_str(language.source()).unwrap_or_else(|e| panic!("{language:?}: {e}"));
            let missing: Vec<&String> = code.iter().filter(|text| !table.contains_key(*text)).collect();
            assert!(missing.is_empty(), "{language:?} lacks {} texts, such as {:?}", missing.len(), &missing[..missing.len().min(5)]);
            let stale: Vec<&String> = table.keys().filter(|text| !code.contains(*text)).collect();
            assert!(stale.is_empty(), "{language:?} has texts the code no longer uses: {:?}", &stale[..stale.len().min(5)]);
            for (english, translated) in &table {
                assert!(!translated.trim().is_empty(), "{language:?} leaves {english:?} empty");
                assert_eq!(blanks(english), blanks(translated), "{language:?} changes the blanks of {english:?}: {translated:?}");
            }
        }
    }
}
