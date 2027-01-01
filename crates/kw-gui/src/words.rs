//! In which language the window talks. The texts are in `kw_core::words`.

use gpui::{App, BorrowAppContext, Context, Global, Window};
use gpui_component::input::{InputState, TextareaState};
use kw_core::words::{Language, language, speak, text};

/// What the system wants. Whoever holds a text for longer observes it, because it is told whenever the language changes.
#[derive(Default)]
pub struct Spoken {
    of_system: Language,
}

impl Global for Spoken {}

/// Before the first window. Tests have no system, and get English.
pub fn of_system(tags: &[String], cx: &mut App) {
    let of_system = Language::preferred(tags.iter().map(String::as_str));
    cx.set_global(Spoken { of_system });
    follow(None, cx);
}

/// Everything is drawn anew when the user has chosen another language.
pub(crate) fn follow(chosen: Option<Language>, cx: &mut App) {
    let wanted = chosen.unwrap_or(cx.default_global::<Spoken>().of_system);
    let before = language();
    speak(wanted);
    if wanted == before {
        return;
    }
    // The library has texts of its own, such as those in the menu of a field.
    gpui_component::set_locale(wanted.code());
    cx.update_global::<Spoken, _>(|_, _| ());
    cx.refresh_windows();
}

/// The language of the system by its own name, for the choice that follows it.
pub(crate) fn name_of_system(cx: &App) -> &'static str {
    cx.try_global::<Spoken>().map(|spoken| spoken.of_system).unwrap_or_default().own_name()
}

/// A field with a hint while it is empty.
pub(crate) trait Hinted: Sized + 'static {
    fn hint(&mut self, hint: &'static str, window: &mut Window, cx: &mut Context<Self>);

    /// Shows this text of the window, also after the language has changed.
    #[must_use]
    fn hinted(mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        self.hint(text(key), window, cx);
        cx.observe_global_in::<Spoken>(window, move |field, window, cx| field.hint(text(key), window, cx)).detach();
        self
    }
}

impl Hinted for InputState {
    fn hint(&mut self, hint: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_placeholder(hint, window, cx);
    }
}

impl Hinted for TextareaState {
    fn hint(&mut self, hint: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_placeholder(hint, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::{Path, PathBuf};

    use kw_core::words::{Text, names, plain};

    use super::*;
    use crate::commands::{COMMANDS, LOCAL, NUMBERED};
    use crate::settings::texts_of_lines;

    /// Literals that look like a text for people and are none, or none that can be translated.
    const NOT_FOR_PEOPLE: &[&str] = &[
        " Mono",
        "Aa",
        "npm ci",
        "npm test",
        "ActiveChanged",
        "Dialog",
        "Dialog > Input",
        "Get",
        "GetSession",
        "GetSessionByPID",
        "LockedHint",
        "PropertiesChanged",
        // Our name is the same in every language.
        "Seiren",
        "Finding",
        "Review",
        "VmRSS:",
        "DejaVu Sans Mono",
        "JetBrains Mono",
        "Liberation Mono",
        "Menlo",
        "SF Mono",
    ];
    /// Texts in these stand in tables, which the test asks for theirs.
    const WITH_TABLES: &[&str] = &["commands.rs", "settings.rs"];
    /// Files with nothing for people: names of files and languages, letters, and what the program says to a terminal or its log.
    const WITHOUT_TEXTS: &[&str] = &["file_icons.rs", "hangul.rs", "syntax.rs", "main.rs", "notifier.rs"];

    /// A piece of a program that is a string: what stands before it, and what it says.
    struct Literal {
        before: String,
        text: String,
    }

    fn sources() -> Vec<PathBuf> {
        let own = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        let mut folders = vec![own.join("src"), own.join("../kw-core/src")];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|ending| ending == "rs") {
                    files.push(path);
                }
            }
        }
        files.sort();
        files
    }

    /// The strings of a program before its tests, without those in comments. Raw ones and bytes are never for people.
    fn literals(program: &str) -> Vec<Literal> {
        let program = program.split("#[cfg(test)]\nmod tests").next().unwrap_or_default();
        let letters: Vec<char> = program.chars().collect();
        let (mut found, mut at) = (Vec::new(), 0);
        while at < letters.len() {
            let starts = |with: &str| letters[at..].iter().take(with.len()).copied().eq(with.chars());
            if starts("//") {
                at += letters[at..].iter().position(|letter| *letter == '\n').unwrap_or(letters.len() - at);
            } else if starts("r\"") || starts("r#") {
                let signs = letters[at + 1..].iter().take_while(|letter| **letter == '#').count();
                let end: String = std::iter::once('"').chain(std::iter::repeat_n('#', signs)).collect();
                let rest: String = letters[at + 2 + signs..].iter().collect();
                let is_raw = letters.get(at + 1 + signs) == Some(&'"');
                at += if is_raw { 2 + signs + rest.split(&end).next().unwrap().chars().count() + end.len() } else { 1 };
            } else if starts("'\"'") {
                at += 3;
            } else if starts("'\\") {
                at += 3 + letters[at + 3..].iter().position(|letter| *letter == '\'').unwrap();
            } else if letters[at] == '"' {
                let before = letters[at.saturating_sub(120)..at].iter().collect();
                let (text, end) = said(&letters, at + 1);
                found.push(Literal { before, text });
                at = end;
            } else {
                at += 1;
            }
        }
        found
    }

    /// What a string says that begins here, and where it is over.
    fn said(letters: &[char], mut at: usize) -> (String, usize) {
        let mut text = String::new();
        loop {
            match (letters[at], letters[at + 1]) {
                ('"', _) => return (text, at + 1),
                ('\\', 'u') => {
                    let code: String = letters[at + 3..].iter().take_while(|letter| **letter != '}').collect();
                    text.extend(char::from_u32(u32::from_str_radix(&code, 16).unwrap()));
                    at += 4 + code.len();
                }
                ('\\', '\n') => {
                    at += 1 + letters[at + 1..].iter().take_while(|letter| letter.is_whitespace()).count();
                }
                ('\\', letter) => {
                    text.push(if letter == 'n' { '\n' } else { letter });
                    at += 2;
                }
                (letter, _) => {
                    text.push(letter);
                    at += 1;
                }
            }
        }
    }

    /// The texts that the program marks, each with the English forms.
    fn marked() -> BTreeMap<String, Text> {
        let mut texts = BTreeMap::new();
        for file in sources() {
            let all = literals(&fs::read_to_string(&file).unwrap());
            for (at, literal) in all.iter().enumerate() {
                let before = literal.before.trim_end();
                if is_shown(before) {
                    texts.insert(literal.text.clone(), Text::Same(plain(&literal.text).to_owned()));
                } else if is_counted(before, &all, at) {
                    let other = &all[at + 1].text;
                    let forms = [("one", &literal.text), ("other", other)];
                    let forms = forms.map(|(form, text)| (form.to_owned(), text.clone())).into();
                    texts.insert(other.clone(), Text::Counted(forms));
                }
            }
        }
        let commands = [COMMANDS, LOCAL, NUMBERED].into_iter().flatten().map(|command| command.name);
        texts.extend(commands.chain(texts_of_lines()).map(|own| (own.to_owned(), Text::Same(plain(own).to_owned()))));
        texts
    }

    fn is_shown(before: &str) -> bool {
        // `format!(` ends with `t!(` as well.
        let is_call = |name| before.strip_suffix(name).is_some_and(|before| !before.ends_with(char::is_alphanumeric));
        is_call("t!(") || is_call("later!(")
    }

    /// Is this the first form in `tn!(count, "one", "other")`?
    fn is_counted(before: &str, all: &[Literal], at: usize) -> bool {
        let count = before.strip_suffix(',').and_then(|before| Some(before.rsplit_once("tn!(")?.1));
        let is_in = count.is_some_and(|count| !count.contains(['"', ';']));
        is_in && all.get(at + 1).is_some_and(|next| next.before.trim_end().ends_with(','))
    }

    fn file(language: Language) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../kw-core/locales/{}.json", language.code()))
    }

    fn known(language: Language) -> BTreeMap<String, Text> {
        serde_json::from_str(&fs::read_to_string(file(language)).unwrap()).unwrap()
    }

    /// With `KW_WRITE_TEXTS=1` the English file gets what the program says now.
    fn write_when_asked(texts: &BTreeMap<String, Text>) {
        if std::env::var_os("KW_WRITE_TEXTS").is_some() {
            fs::write(file(Language::English), serde_json::to_string_pretty(texts).unwrap() + "\n").unwrap();
        }
    }

    fn forms(text: &Text) -> Vec<&str> {
        match text {
            Text::Same(text) => vec![text],
            Text::Counted(forms) => forms.values().map(String::as_str).collect(),
        }
    }

    /// Values that a language leaves out or that nobody gives it. `one` may do without the number.
    fn has_other_names(key: &str, text: &Text) -> bool {
        let wanted = names(key);
        forms(text).iter().any(|form| {
            let own = names(form);
            own.iter().any(|name| !wanted.contains(name) && !(*name == "count" && matches!(text, Text::Counted(_))))
                || wanted.iter().any(|name| *name != "count" && !own.contains(name))
        })
    }

    #[test]
    fn given_texts_of_the_window_when_looking_into_the_english_file_then_it_has_them_and_no_others() {
        // Given
        let marked = marked();
        write_when_asked(&marked);

        // When
        let known = known(Language::English);

        // Then
        let missing: Vec<_> = marked.iter().filter(|(key, text)| known.get(*key) != Some(text)).collect();
        let left: Vec<_> = known.keys().filter(|key| !marked.contains_key(*key)).collect();
        assert!(marked.len() > 900, "only {} texts were found", marked.len());
        assert!(missing.is_empty() && left.is_empty(), "KW_WRITE_TEXTS=1 writes the file: {missing:#?}, {left:#?}");
    }

    #[test]
    fn given_korean_file_when_comparing_it_with_the_english_one_then_every_text_is_there_with_its_values() {
        // Given
        let (english, korean) = (known(Language::English), known(Language::Korean));

        // When
        let missing: Vec<_> = english.keys().filter(|key| !korean.contains_key(*key)).collect();
        let left: Vec<_> = korean.keys().filter(|key| !english.contains_key(*key)).collect();
        let empty: Vec<_> = korean.iter().filter(|(_, text)| forms(text).contains(&"")).collect();
        let others: Vec<_> = korean.iter().filter(|(key, text)| has_other_names(key, text)).collect();

        // Then
        assert!(missing.is_empty(), "not translated: {missing:#?}");
        assert!(left.is_empty(), "not in the program: {left:#?}");
        assert!(empty.is_empty() && others.is_empty(), "nothing in it: {empty:#?}, other values: {others:#?}");
    }

    #[test]
    fn given_sources_of_the_window_when_looking_for_texts_that_are_not_marked_then_there_are_none() {
        // Given
        let (marked, files) =
            (marked(), sources().into_iter().filter(|file| is_of_the_window(file)).collect::<Vec<_>>());

        // When
        let unmarked: BTreeSet<_> = files.iter().flat_map(|file| unmarked(file, &marked)).collect();

        // Then
        assert!(unmarked.is_empty(), "t!(…) shows them in the language of the user: {unmarked:#?}");
    }

    /// The core has many texts for agents and logs.
    fn is_of_the_window(file: &Path) -> bool {
        let name = file.file_name().unwrap().to_string_lossy();
        !file.components().any(|part| part.as_os_str() == "kw-core") && !WITHOUT_TEXTS.contains(&&*name)
    }

    fn unmarked(file: &Path, marked: &BTreeMap<String, Text>) -> Vec<String> {
        let all = literals(&fs::read_to_string(file).unwrap());
        let name = file.file_name().unwrap().to_string_lossy();
        let is_open = |literal: &Literal| {
            let text = &literal.text;
            let before = literal.before.trim_end();
            let is_code = before.ends_with("reason =")
                || before.ends_with("eprintln!(")
                || before.ends_with("key_context(")
                || before.ends_with("CONTEXT: &str =")
                || before.contains("matches!(title,")
                || before.contains("debug_assert!(");
            let is_in_a_table = WITH_TABLES.contains(&&*name) && marked.contains_key(text);
            !is_code && !is_in_a_table && !NOT_FOR_PEOPLE.contains(&text.as_str()) && looks_like_a_text(text)
        };
        let is_marked = |at: usize| {
            let before = all[at].before.trim_end();
            is_shown(before)
                || is_counted(before, &all, at)
                || at > 0 && is_counted(all[at - 1].before.trim_end(), &all, at - 1)
        };
        let open = all.iter().enumerate().filter(|(at, literal)| !is_marked(*at) && is_open(literal));
        open.map(|(_, literal)| format!("{name}: {}", literal.text)).collect()
    }

    /// Two words, or one that begins with a large letter and goes on with small ones, or that something stands beside.
    fn looks_like_a_text(text: &str) -> bool {
        let mut bare = text.to_owned();
        names(text).iter().for_each(|name| bare = bare.replace(&format!("{{{name}}}"), " "));
        let is_word = |word: &str| {
            word.chars().filter(|letter| letter.is_alphabetic()).count() > 1
                && word.trim_end_matches([',', '.', ':', '?', '\u{2026}']).chars().all(char::is_alphabetic)
        };
        let words = bare.split_whitespace().filter(|word| is_word(word)).count();
        let mut letters = text.chars();
        let is_name = letters.next().is_some_and(char::is_uppercase) && letters.next().is_some_and(char::is_lowercase);
        words > 1 || words == 1 && (is_name || text != bare || text.trim() != text || text.ends_with('\u{2026}'))
    }
}
