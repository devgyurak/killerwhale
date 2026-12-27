//! The files of a worktree: how folders are listed, how a file is found by a few letters, and what a search finds.

use std::cmp::Reverse;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use crate::path::any_path;
use crate::source_control::by_number;

/// Never listed: nobody edits them by hand, and they are huge.
pub const HIDDEN: [&str; 2] = [".git", "node_modules"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Folder,
    File,
    /// A link to nothing, a socket, or a device.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Entry {
    /// Only the name.
    #[serde(with = "any_path")]
    pub name: PathBuf,
    /// Of what a link leads to.
    pub kind: EntryKind,
    pub is_link: bool,
    /// git does not track it and does not mention it.
    #[serde(default)]
    pub is_ignored: bool,
}

/// Folders first, and `file2` before `file10`.
pub fn sort(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        let is_file = |entry: &Entry| entry.kind != EntryKind::Folder;
        is_file(a).cmp(&is_file(b)).then_with(|| by_number(&a.name, &b.name))
    });
}

/// A path below the root of a worktree, by names alone.
pub fn is_inside(path: &Path) -> bool {
    let mut parts = path.components().peekable();
    parts.peek().is_some() && parts.all(|part| matches!(part, Component::Normal(_)))
}

/// Where something is after `from` was moved to `to`. None when it was neither that nor in it.
pub fn moved(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    // Joining nothing would add a slash at the end.
    Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
}

/// Why a name cannot be given to a file. It may have folders in front.
pub fn check_name(name: &str) -> Result<PathBuf, &'static str> {
    let name = name.trim();
    let path = PathBuf::from(name);
    if name.is_empty() {
        return Err(t!("a name is missing"));
    }
    if name.contains('\0') || !is_inside(&path) {
        return Err(t!("this is not a name inside of the folder"));
    }
    if path.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git")) {
        return Err(t!("git keeps its own data under this name"));
    }
    Ok(path)
}

/// The name of a copy: `notes copy.md`, then `notes copy 2.md`.
pub fn copy_name(name: &Path, number: u32) -> PathBuf {
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let end = name.extension().map(|end| format!(".{}", end.to_string_lossy())).unwrap_or_default();
    let number = if number > 1 { format!(" {number}") } else { String::new() };
    name.with_file_name(format!("{stem} copy{number}{end}"))
}

/// What is typed to open a file: `main.rs:12:4` names a place in it, too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target<'t> {
    pub name: &'t str,
    /// Counted from 1.
    pub line: Option<u32>,
    pub column: Option<u32>,
}

impl<'t> Target<'t> {
    pub fn parse(text: &'t str) -> Self {
        let number = |text: &'t str| {
            let (rest, last) = text.rsplit_once(':')?;
            Some((
                rest,
                last.parse::<u32>().ok().filter(|_| last.bytes().all(|b| b.is_ascii_digit()) && !rest.is_empty())?,
            ))
        };
        let text = text.trim();
        // `main.rs:` is on its way to a number.
        let text = text.strip_suffix(':').unwrap_or(text);
        match number(text) {
            Some((rest, last)) => match number(rest) {
                Some((name, line)) => Self { name, line: Some(line), column: Some(last) },
                None => Self { name: rest, line: Some(last), column: None },
            },
            None => Self { name: text, line: None, column: None },
        }
    }
}

/// Letters as they are compared: macOS gives names in a form of its own.
fn folded(text: &str) -> String {
    if text.is_ascii() { text.to_ascii_lowercase() } else { text.nfc().flat_map(char::to_lowercase).collect() }
}

/// How far one word is from a path. None when letters are missing. Less is better.
fn distance(word: &str, path: &str, name_at: usize) -> Option<i32> {
    let mut penalty = 0;
    let mut letters = path.char_indices();
    let (mut before, mut last) = ('/', None);
    for wanted in word.chars() {
        loop {
            let (at, letter) = letters.next()?;
            let begins = matches!(before, '/' | '.' | '-' | '_' | ' ');
            before = letter;
            if letter == wanted {
                let gap = last.map_or(0, |last: usize| at - last - 1);
                penalty += i32::try_from(gap).unwrap_or(i32::MAX / 4).min(1000) - if begins { 5 } else { 0 };
                last = Some(at + letter.len_utf8() - 1);
                break;
            }
        }
    }
    let name = &path[name_at..];
    if name.contains(word) {
        penalty -= 100;
    }
    if let Some(rest) = name.strip_prefix(word) {
        penalty -= if rest.is_empty() || rest.starts_with('.') { 100 } else { 50 };
    }
    Some(penalty)
}

/// Paths as they are looked for, prepared once for everything that is typed.
#[derive(Debug, Default)]
pub struct Names {
    paths: Vec<PathBuf>,
    /// The path with folded letters, and where the name of the file begins in it.
    folded: Vec<(Box<str>, u32)>,
}

impl Names {
    pub fn new(mut paths: Vec<PathBuf>) -> Self {
        paths.sort_by(|a, b| by_number(a, b));
        let folded = paths.iter().map(|path| {
            let text = folded(&path.to_string_lossy());
            let name = text.rfind('/').map_or(0, |at| at + 1);
            (text.into_boxed_str(), u32::try_from(name).unwrap_or(0))
        });
        Self { folded: folded.collect(), paths }
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// Every word has to occur in the path, letter by letter. `recent` files come first when they fit, the newest first;
    /// without a query there are only those.
    pub fn find(&self, query: &str, recent: &[PathBuf], most: usize) -> Vec<&Path> {
        let query = folded(&query.replace('\\', "/"));
        let mut words: Vec<_> = query.split_whitespace().map(|word| word.trim_start_matches("./")).collect();
        words.retain(|word| !word.is_empty());
        let age = |path: &Path| recent.iter().position(|recent| recent == path);
        let mut found: Vec<_> = self
            .paths
            .iter()
            .zip(&self.folded)
            .filter_map(|(path, (text, name_at))| {
                let mut far = 0;
                for word in &words {
                    far += distance(word, text, *name_at as usize)?;
                }
                let age = age(path);
                (age.is_some() || !words.is_empty()).then_some((Reverse(age.map(Reverse)), far, text.len(), path))
            })
            .collect();
        // Equal ones stay in the order of their names.
        found.sort_by_key(|(age, far, length, _)| (*age, *far, *length));
        found.into_iter().take(most).map(|(.., path)| path.as_path()).collect()
    }
}

/// What to look for in the text of files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Search {
    pub text: String,
    pub is_regex: bool,
    pub match_case: bool,
    pub whole_word: bool,
    /// Patterns such as `*.ts, src/**`, separated by commas.
    pub include: String,
    pub exclude: String,
}

impl Search {
    /// Patterns for a walk through the files: a `!` in front leaves files out.
    pub fn patterns(&self) -> Vec<String> {
        let split = |text: &'_ str| -> Vec<String> {
            text.split(',')
                .map(str::trim)
                .filter(|it| !it.is_empty())
                .map(|it| it.trim_start_matches("./").to_owned())
                .collect()
        };
        // A folder means what is in it.
        let with_content = |pattern: String| match pattern.strip_suffix('/') {
            Some(folder) => format!("{folder}/**"),
            None => pattern,
        };
        let include = split(&self.include).into_iter().map(with_content);
        include.chain(split(&self.exclude).into_iter().map(|it| format!("!{}", with_content(it)))).collect()
    }
}

/// A line with something that was looked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundLine {
    /// Counted from 1.
    pub number: u32,
    /// Without its break, and only the part around the first match when it is long.
    pub text: String,
    /// Bytes of `text`.
    pub matches: Vec<(u32, u32)>,
    /// How many characters of the line were left out in front of `text`.
    #[serde(default)]
    pub skipped: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundFile {
    #[serde(with = "any_path")]
    pub path: PathBuf,
    pub lines: Vec<FoundLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub files: Vec<FoundFile>,
    /// Why there may be more.
    pub cut: Option<Cut>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cut {
    TooMany,
    TooLong,
}

/// Longer lines are cut around the first match.
const LONGEST_LINE: usize = 300;
const BEFORE_MATCH: usize = 60;

impl FoundLine {
    /// `matches` are bytes of the line.
    pub fn new(number: u32, line: &str, matches: &[(usize, usize)]) -> Self {
        let line = line.trim_end_matches(['\r', '\n']);
        let edge = |mut at: usize| {
            at = at.min(line.len());
            while !line.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let first = matches.first().map_or(0, |found| found.0);
        let from = if line.len() > LONGEST_LINE { edge(first.saturating_sub(BEFORE_MATCH)) } else { 0 };
        let to = edge(from + LONGEST_LINE);
        let inside = |(begin, end): &(usize, usize)| {
            let (begin, end) = (edge(*begin).max(from), edge(*end).min(to));
            (begin < end).then_some(((begin - from) as u32, (end - from) as u32))
        };
        Self {
            number,
            text: line[from..to].to_owned(),
            matches: matches.iter().filter_map(inside).collect(),
            skipped: u32::try_from(line[..from].chars().count()).unwrap_or(u32::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn entry(name: &str, kind: EntryKind) -> Entry {
        Entry { name: name.into(), kind, is_link: false, is_ignored: false }
    }

    #[test]
    fn given_folder_when_listing_then_folders_come_first_and_numbers_count() {
        // Given
        let mut entries = vec![
            entry("file10", EntryKind::File),
            entry("File2", EntryKind::File),
            entry("filex", EntryKind::File),
            entry("zoo", EntryKind::Folder),
            entry(".github", EntryKind::Folder),
        ];

        // When
        sort(&mut entries);

        // Then
        let names: Vec<_> = entries.iter().map(|entry| entry.name.to_str().unwrap()).collect();
        assert_eq!(names, [".github", "zoo", "File2", "file10", "filex"]);
    }

    #[rstest]
    #[case::plain(" a.rs ", Some("a.rs"))]
    #[case::with_folders("src/a.rs", Some("src/a.rs"))]
    #[case::nothing("  ", None)]
    #[case::above("../a", None)]
    #[case::elsewhere("/etc/hosts", None)]
    #[case::data_of_git("x/.GIT/config", None)]
    fn given_typed_name_when_checking_then_only_places_inside_are_taken(
        #[case] name: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let expected = expected.map(PathBuf::from);

        // When
        let path = check_name(name).ok();

        // Then
        assert_eq!(path, expected);
    }

    #[rstest]
    #[case::first("docs/notes.md", 1, "docs/notes copy.md")]
    #[case::second("notes.md", 2, "notes copy 2.md")]
    #[case::hidden(".env", 1, ".env copy")]
    fn given_file_when_naming_a_copy_then_it_keeps_its_ending(
        #[case] name: &str,
        #[case] number: u32,
        #[case] expected: &str,
    ) {
        // Given
        let name = Path::new(name);

        // When
        let copy = copy_name(name, number);

        // Then
        assert_eq!(copy, Path::new(expected));
    }

    #[rstest]
    #[case::only_a_name("main.rs", "main.rs", None, None)]
    #[case::line("main.rs:12", "main.rs", Some(12), None)]
    #[case::column("src/main.rs:12:4", "src/main.rs", Some(12), Some(4))]
    #[case::still_typing("main.rs:", "main.rs", None, None)]
    #[case::no_name(":12", ":12", None, None)]
    #[case::no_number("a:b", "a:b", None, None)]
    #[case::number_with_a_sign("a:+4", "a:+4", None, None)]
    fn given_typed_target_when_parsing_then_the_place_is_told_from_the_name(
        #[case] text: &str,
        #[case] name: &str,
        #[case] line: Option<u32>,
        #[case] column: Option<u32>,
    ) {
        // Given
        let expected = Target { name, line, column };

        // When
        let target = Target::parse(text);

        // Then
        assert_eq!(target, expected);
    }

    #[rstest]
    #[case::whole_name("main", &["src/domain.rs", "src/main.rs"], &["src/main.rs", "src/domain.rs"])]
    #[case::name_before_folder("store", &["store/other.rs", "src/store.rs"], &["src/store.rs", "store/other.rs"])]
    #[case::first_letters("wt", &["crates/kw-app/src/working_trees.rs", "swift.md"], &["swift.md", "crates/kw-app/src/working_trees.rs"])]
    #[case::two_words("gui store", &["kw-app/store.rs", "kw-gui/store.rs"], &["kw-gui/store.rs"])]
    #[case::other_letter_case("README", &["readme.md"], &["readme.md"])]
    #[case::other_unicode_form("caf\u{e9}", &["cafe\u{301}.md"], &["cafe\u{301}.md"])]
    #[case::missing_letters("xyz", &["a.rs"], &[])]
    #[case::nothing_typed("", &["a.rs"], &[])]
    fn given_a_few_letters_when_finding_files_then_the_nearest_name_comes_first(
        #[case] query: &str,
        #[case] paths: &[&str],
        #[case] expected: &[&str],
    ) {
        // Given
        let names = Names::new(paths.iter().map(PathBuf::from).collect());

        // When
        let found = names.find(query, &[], 50);

        // Then
        assert_eq!(found, expected.iter().map(Path::new).collect::<Vec<_>>());
    }

    #[test]
    fn given_files_opened_before_when_finding_then_they_come_first_the_newest_before_the_others() {
        // Given
        let names = Names::new(["a.rs", "ab.rs", "abc.rs", "b.rs"].map(PathBuf::from).to_vec());
        let recent = ["b.rs", "abc.rs", "ab.rs"].map(PathBuf::from);

        // When
        let (typed, all) = (names.find("a", &recent, 50), names.find("", &recent, 2));

        // Then
        assert_eq!(typed, ["abc.rs", "ab.rs", "a.rs"].map(Path::new));
        assert_eq!(all, ["b.rs", "abc.rs"].map(Path::new));
    }

    #[test]
    fn given_patterns_when_searching_then_folders_mean_what_is_in_them() {
        // Given
        let search = Search { include: "*.ts, ./src/ ,".into(), exclude: "dist/".into(), ..Search::default() };

        // When
        let patterns = search.patterns();

        // Then
        assert_eq!(patterns, ["*.ts", "src/**", "!dist/**"]);
    }

    #[test]
    fn given_long_line_when_showing_a_match_then_it_is_cut_between_letters_around_it() {
        // Given
        let line = format!("{}needle{}\r\n", "\u{e9}".repeat(500), "x".repeat(500));

        // When
        let found = FoundLine::new(3, &line, &[(1000, 1006)]);

        // Then
        let (begin, end) = found.matches[0];
        assert_eq!(&found.text[begin as usize..end as usize], "needle");
        assert_eq!((found.skipped, found.text.len()), (470, LONGEST_LINE));
    }
}
