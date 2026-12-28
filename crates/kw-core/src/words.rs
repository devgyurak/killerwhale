//! The texts of the window in the language of the user.
//!
//! The English text stands in the program and is the key in `locales/<language>.json`. What a file does not have is shown
//! in English. Only the window chooses another language: `kw`, the daemon, the logs, and what agents read stay English,
//! because agents and scripts read them.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

/// The languages that the window has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "ko")]
    Korean,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::Korean];

    /// As in the settings, and in the name of its file.
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Korean => "ko",
        }
    }

    /// Its name in itself, so that whoever cannot read the others finds it.
    pub fn own_name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Korean => "\u{d55c}\u{ad6d}\u{c5b4}",
        }
    }

    /// The first language that can be read counts, as in Orca: whoever prefers one that we do not have gets English, also
    /// when a later one is there.
    pub fn preferred<'a>(tags: impl IntoIterator<Item = &'a str>) -> Self {
        let own = tags.into_iter().find_map(main_part);
        Self::ALL.into_iter().find(|language| own.as_deref() == Some(language.code())).unwrap_or_default()
    }

    /// Which of the forms in the file is for this many. A language with others gets its own rule here.
    fn form(self, count: u64) -> &'static str {
        match self {
            Self::English if count == 1 => "one",
            _ => "other",
        }
    }
}

/// `ko` of `ko-KR`, `ko_KR.UTF-8`, and `ko-Kore-KR`. None for `C` and what is no language.
fn main_part(tag: &str) -> Option<String> {
    let main = tag.trim().split(['-', '_', '.', '@']).next()?;
    let is_language = matches!(main.len(), 2..=3) && main.bytes().all(|letter| letter.is_ascii_alphabetic());
    is_language.then(|| main.to_ascii_lowercase())
}

/// A text in the file of a language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Text {
    Same(String),
    /// By form, such as `one` and `other`.
    Counted(BTreeMap<String, String>),
}

/// The texts of one language, by the English one that is in the program. What stands behind a `|` there tells apart what is
/// one word in English and several elsewhere, such as `Open|state`.
#[derive(Debug, Clone, Default)]
pub struct Words {
    language: Language,
    texts: HashMap<String, Text>,
}

/// What is shown of a text in the program when no file has it.
pub fn plain(key: &str) -> &str {
    key.split_once('|').map_or(key, |(text, _)| text)
}

impl Words {
    pub fn read(language: Language, json: &str) -> serde_json::Result<Self> {
        Ok(Self { language, texts: serde_json::from_str(json)? })
    }

    pub fn texts(&self) -> &HashMap<String, Text> {
        &self.texts
    }

    /// None when it is missing here, or has nothing in it.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.counted(key, 0)
    }

    pub fn counted(&self, key: &str, count: u64) -> Option<&str> {
        let text = match self.texts.get(key)? {
            Text::Same(text) => text,
            Text::Counted(forms) => forms.get(self.language.form(count)).or_else(|| forms.get("other"))?,
        };
        (!text.is_empty()).then_some(text)
    }
}

/// A text of the window: `t!("Close")`, or with values `t!("Merge {branch}", branch = name)`.
/// Behind a `|` stands what tells apart texts that are the same only in English.
#[macro_export]
macro_rules! t {
    ($key:literal) => {
        $crate::words::text($key)
    };
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::words::filled($key, &[$((stringify!($name), &$value as &dyn ::std::fmt::Display)),+])
    };
}

/// A text that depends on how many there are: `tn!(files, "{count} file", "{count} files")`.
#[macro_export]
macro_rules! tn {
    ($count:expr, $one:literal, $other:literal $(, $name:ident = $value:expr)* $(,)?) => {{
        let count = $count;
        $crate::words::counted(
            u64::try_from(count).unwrap_or(u64::MAX),
            [$one, $other],
            &[("count", &count as &dyn ::std::fmt::Display) $(, (stringify!($name), &$value as &dyn ::std::fmt::Display))*],
        )
    }};
}

/// Marks a text in a constant. It is shown with [`text`].
#[macro_export]
macro_rules! later {
    ($key:literal) => {
        $key
    };
}

const ENGLISH: &str = include_str!("../locales/en.json");
const KOREAN: &str = include_str!("../locales/ko.json");

/// For the whole program, because texts are also made outside of the thread of the window.
static NOW: AtomicU8 = AtomicU8::new(Language::English as u8);

thread_local! {
    /// What the window of this thread has. A program has one window thread, but tests have many beside each other.
    static HERE: Cell<Option<Language>> = const { Cell::new(None) };
    /// Texts that go before those of every language.
    static TRIED: Cell<Option<&'static Words>> = const { Cell::new(None) };
}

fn read(language: Language, json: &str) -> Words {
    // A test reads them all.
    Words::read(language, json).unwrap_or_default()
}

fn words(language: Language) -> &'static Words {
    static ENGLISH_WORDS: LazyLock<Words> = LazyLock::new(|| read(Language::English, ENGLISH));
    static KOREAN_WORDS: LazyLock<Words> = LazyLock::new(|| read(Language::Korean, KOREAN));
    match language {
        Language::English => &ENGLISH_WORDS,
        Language::Korean => &KOREAN_WORDS,
    }
}

/// The language that the window has now.
pub fn language() -> Language {
    let of_all = || {
        let now = NOW.load(Ordering::Relaxed);
        Language::ALL.into_iter().find(|language| *language as u8 == now).unwrap_or_default()
    };
    HERE.get().unwrap_or_else(of_all)
}

/// Only the window calls this.
pub fn speak(language: Language) {
    HERE.set(Some(language));
    NOW.store(language as u8, Ordering::Relaxed);
}

/// Only for the tests of the window, which look at it with longer texts than any language has.
#[doc(hidden)]
pub fn try_out(words: Words) {
    TRIED.set(Some(Box::leak(Box::new(words))));
}

/// The first of the files that has a text.
fn find(has_it: impl Fn(&'static Words) -> Option<&'static str>) -> Option<&'static str> {
    let of_languages = || [language(), Language::English].into_iter().map(words);
    TRIED.get().into_iter().chain(of_languages()).find_map(has_it)
}

pub fn text(key: &'static str) -> &'static str {
    find(|words| words.text(key)).unwrap_or_else(|| plain(key))
}

pub fn filled(key: &'static str, values: &[(&str, &dyn Display)]) -> String {
    fill(text(key), values)
}

/// `forms` are the English ones for one and for more. The second is the key.
pub fn counted(count: u64, forms: [&'static str; 2], values: &[(&str, &dyn Display)]) -> String {
    let english = || plain(forms[usize::from(count != 1)]);
    fill(find(|words| words.counted(forms[1], count)).unwrap_or_else(english), values)
}

/// Puts values where a text has their names in braces. What has no value stays as it is.
pub fn fill(text: &str, values: &[(&str, &dyn Display)]) -> String {
    let (mut filled, mut rest) = (String::with_capacity(text.len()), text);
    while let Some((before, behind)) = rest.split_once('{') {
        filled.push_str(before);
        let named = behind.split_once('}').and_then(|(name, behind)| {
            let (_, value) = values.iter().find(|(own, _)| *own == name)?;
            Some((value, behind))
        });
        rest = match named {
            Some((value, behind)) => {
                filled.push_str(&value.to_string());
                behind
            }
            None => {
                filled.push('{');
                behind
            }
        };
    }
    filled + rest
}

/// The names in braces in a text.
pub fn names(text: &str) -> Vec<&str> {
    let mut names: Vec<_> = text.split('{').skip(1).filter_map(|part| Some(part.split_once('}')?.0)).collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::with_a_region(&["ko-KR", "en-US"], Language::Korean)]
    #[case::with_a_script(&["ko-Kore-KR"], Language::Korean)]
    #[case::of_linux(&["ko_KR.UTF-8"], Language::Korean)]
    #[case::large_letters(&["KO"], Language::Korean)]
    #[case::english(&["en-GB", "ko-KR"], Language::English)]
    #[case::one_we_do_not_have_first(&["ja-JP", "ko-KR"], Language::English)]
    #[case::behind_what_is_no_language(&["C", "", "POSIX", "ko_KR"], Language::Korean)]
    #[case::another_one_that_begins_like_it(&["kok-IN"], Language::English)]
    #[case::nothing(&[], Language::English)]
    fn given_languages_of_the_system_when_choosing_then_the_first_one_counts(
        #[case] tags: &[&str],
        #[case] expected: Language,
    ) {
        // Given
        let tags = tags.iter().copied();

        // When
        let chosen = Language::preferred(tags);

        // Then
        assert_eq!(chosen, expected);
    }

    #[rstest]
    #[case::english_one(Language::English, 1, Some("{count} file"))]
    #[case::english_none(Language::English, 0, Some("{count} files"))]
    #[case::one_form_for_all(Language::Korean, 1, Some("{count} files"))]
    fn given_text_with_forms_when_counting_then_the_language_says_which_one(
        #[case] language: Language,
        #[case] count: u64,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let json = r#"{"{count} files": {"one": "{count} file", "other": "{count} files"}}"#;
        let words = Words::read(language, json).unwrap();

        // When
        let text = words.counted("{count} files", count);

        // Then
        assert_eq!(text, expected);
    }

    #[rstest]
    #[case::missing("Close")]
    #[case::empty("Open")]
    fn given_text_that_a_language_does_not_have_when_asking_then_there_is_none(#[case] key: &str) {
        // Given
        let words = Words::read(Language::Korean, r#"{"Open": ""}"#).unwrap();

        // When
        let text = words.text(key);

        // Then
        assert_eq!(text, None);
    }

    #[rstest]
    #[case::two("{a} to {b}", "x to {a}")]
    #[case::in_another_order("{b} from {a}", "{a} from x")]
    #[case::without_a_value("{c}: {a}", "{c}: x")]
    #[case::brace_alone("{ {a} }", "{ x }")]
    #[case::never_closed("{a} {b", "x {b")]
    fn given_text_with_names_when_filling_then_each_value_stands_there_as_it_is(
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let values: [(&str, &dyn Display); 2] = [("a", &"x"), ("b", &"{a}")];

        // When
        let filled = fill(text, &values);

        // Then
        assert_eq!(filled, expected);
    }

    #[test]
    fn given_text_for_one_of_several_meanings_when_no_file_has_it_then_only_the_text_is_shown() {
        // Given
        let (told_apart, usual) = ("Open|state", "Open");

        // When
        let shown = (plain(told_apart), plain(usual));

        // Then
        assert_eq!(shown, ("Open", "Open"));
    }
}
