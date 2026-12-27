//! Reads the classes of a project and how they are related from its source files.
//!
//! The rules come from draftsman, a tool in Python for the same task. The parsers are written in C, so this runs in a
//! process of its own: a file that breaks one of them takes neither the daemon nor the window with it.

mod languages;
mod link;
mod projects;
mod source;
mod written;

use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

use tree_sitter::Parser;

pub use link::link;
pub use projects::Projects;

/// Files above this are made by tools.
pub const LARGEST_FILE: usize = 1024 * 1024;
/// For one file. The largest ones take a small part of it.
const PATIENCE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Java,
    Kotlin,
    CSharp,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Cpp,
    Rust,
    Go,
    Swift,
    Php,
    Ruby,
}

/// Languages whose files name each other's classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Family {
    Jvm,
    CSharp,
    Script,
    Python,
    Cpp,
    Rust,
    Go,
    Swift,
    Php,
    Ruby,
}

impl Language {
    /// None for files that have no classes to show.
    pub fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let (_, extension) = name.rsplit_once('.')?;
        Some(match extension {
            // Made by a tool from other files.
            "js" if name.ends_with(".min.js") => return None,
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "java" => Self::Java,
            // Build scripts of Gradle declare nothing of the program.
            "kt" => Self::Kotlin,
            "cs" => Self::CSharp,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "py" | "pyi" => Self::Python,
            "h" | "hh" | "hpp" | "hxx" | "h++" | "cpp" | "cc" | "cxx" | "c++" | "ipp" | "inl" => Self::Cpp,
            "rs" => Self::Rust,
            "go" => Self::Go,
            "swift" => Self::Swift,
            "php" => Self::Php,
            "rb" => Self::Ruby,
            _ => return None,
        })
    }

    pub(crate) fn family(self) -> Family {
        match self {
            Self::Java | Self::Kotlin => Family::Jvm,
            Self::CSharp => Family::CSharp,
            Self::TypeScript | Self::Tsx | Self::JavaScript => Family::Script,
            Self::Python => Family::Python,
            Self::Cpp => Family::Cpp,
            Self::Rust => Family::Rust,
            Self::Go => Family::Go,
            Self::Swift => Family::Swift,
            Self::Php => Family::Php,
            Self::Ruby => Family::Ruby,
        }
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::Kotlin => tree_sitter_kotlin_sg::LANGUAGE.into(),
            Self::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Swift => tree_sitter_swift::LANGUAGE.into(),
            Self::Php => tree_sitter_php::LANGUAGE_PHP.into(),
            Self::Ruby => tree_sitter_ruby::LANGUAGE.into(),
        }
    }

    /// The module or package a file is, where its place decides. Others say it in the file.
    fn space(self, path: &str) -> String {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let stem = |ends: &[&str]| ends.iter().find_map(|end| name.strip_suffix(end)).unwrap_or(name);
        let (stem, itself): (&str, &[&str]) = match self.family() {
            Family::Script => {
                (stem(&[".d.ts", ".tsx", ".ts", ".mts", ".cts", ".jsx", ".js", ".mjs", ".cjs"]), &["index"])
            }
            Family::Python => (stem(&[".pyi", ".py"]), &["__init__"]),
            Family::Rust => (stem(&[".rs"]), &["mod", "lib", "main"]),
            Family::Go => return folder.to_owned(),
            Family::Jvm | Family::CSharp | Family::Cpp | Family::Swift | Family::Php | Family::Ruby => {
                return String::new();
            }
        };
        if itself.contains(&stem) { folder.to_owned() } else { source::joined(folder, stem) }
    }
}

/// What one file declares. Names in it are followed by [`link`].
#[derive(Debug, Clone)]
pub struct File(pub(crate) source::Source);

impl File {
    pub fn path(&self) -> &str {
        &self.0.path
    }

    /// Parts of it could not be parsed, so something may be missing.
    pub fn has_errors(&self) -> bool {
        self.0.has_errors
    }

    /// Nothing is known of what is in it.
    pub fn is_given_up(&self) -> bool {
        self.0.is_given_up
    }
}

/// Reads files one after the other, and gives up on those that take too long: some texts of a few thousand letters keep
/// a parser busy for minutes. It cannot be stopped then, so its thread is left alone until the process ends.
pub struct Patient {
    files: SyncSender<(String, Vec<u8>)>,
    answers: Receiver<Option<File>>,
}

impl Default for Patient {
    fn default() -> Self {
        let (files, waiting) = sync_channel::<(String, Vec<u8>)>(1);
        let (sender, answers) = sync_channel(1);
        std::thread::spawn(move || {
            // Ends once nobody asks any more.
            waiting.iter().all(|(path, text)| sender.send(read(&path, &text)).is_ok());
        });
        Self { files, answers }
    }
}

impl Patient {
    /// As [`read`].
    pub fn read(&mut self, path: &str, text: Vec<u8>) -> Option<File> {
        let language = Language::of(path)?;
        let is_asked = self.files.send((path.to_owned(), text)).is_ok();
        let answer = is_asked.then(|| self.answers.recv_timeout(PATIENCE).ok()).flatten();
        answer.unwrap_or_else(|| {
            *self = Self::default();
            let mut source = source::Reader::new(path, language, language.space(path), "").finish();
            (source.has_errors, source.is_given_up) = (true, true);
            Some(File(source))
        })
    }
}

/// None when it is in no language that has classes to show, too large, or not text.
pub fn read(path: &str, text: &[u8]) -> Option<File> {
    let language = Language::of(path)?;
    if text.len() > LARGEST_FILE || text.iter().take(8000).any(|byte| *byte == 0) {
        return None;
    }
    let text = String::from_utf8_lossy(text);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    // Same length, so that places stay right.
    let parsed = if language == Language::Cpp { without_macros(text) } else { text.to_owned() };
    let mut parser = Parser::new();
    parser.set_language(&language.grammar()).ok()?;
    let tree = parser.parse(&parsed, None)?;
    let mut reader = source::Reader::new(path, language, language.space(path), text);
    reader.source.has_errors = tree.root_node().has_error();
    languages::read(&mut reader, tree.root_node());
    Some(File(reader.finish()))
}

/// Blanks `API` in `class API Order {`, and words such as `SHOP_EXPORT`, which only a compiler that knows them can parse.
fn without_macros(text: &str) -> String {
    let is_word = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
    let is_macro = |word: &str| {
        word.len() > 2
            && word.starts_with(|first: char| first.is_ascii_uppercase())
            && word.chars().all(|letter| letter.is_ascii_uppercase() || letter.is_ascii_digit() || letter == '_')
    };
    let mut words = Vec::new();
    let mut start = None;
    for (at, letter) in text.char_indices().chain([(text.len(), ' ')]) {
        match (start, is_word(letter)) {
            (None, true) => start = Some(at),
            (Some(from), false) => {
                words.push(from..at);
                start = None;
            }
            _ => {}
        }
    }
    let mut blank = Vec::new();
    for window in words.windows(3) {
        let [before, word, after] = window else { continue };
        let is_gap = |from: usize, to: usize| text[from..to].chars().all(|letter| letter == ' ' || letter == '\t');
        let own = &text[word.clone()];
        let in_head = matches!(&text[before.clone()], "class" | "struct" | "union") && is_gap(before.end, word.start);
        let is_marked = ["_EXPORT", "_API", "_DLL", "_PUBLIC"].iter().any(|end| own.ends_with(end));
        let is_followed = is_gap(word.end, after.start) && &text[after.clone()] != "final";
        if is_macro(own) && is_followed && (in_head || is_marked) {
            blank.push(word.clone());
        }
    }
    let mut parsed = text.to_owned();
    for range in blank {
        parsed.replace_range(range.clone(), &" ".repeat(range.len()));
    }
    parsed
}
