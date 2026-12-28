//! Colors of source code, and how a line of it is drawn.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use gpui::{HighlightStyle, Hsla};
use gpui_base::text::CodeBlock;
use gpui_component::Rope;
use gpui_component::highlighter::{HighlightTheme, LanguageRegistry, SyntaxHighlighter};
use kw_core::text::Indent;
use tree_sitter::{InputEdit, Point};

/// Longer texts stay without colors: parsing them takes time and memory, and nobody reads them from end to end.
const MOST_BYTES: usize = 1024 * 1024;
/// Letters of a line that are drawn. Generated files have lines of millions.
const MOST_LETTERS: usize = 2000;
const TAB: usize = 4;

/// The color of a part of a text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ink {
    start: u32,
    end: u32,
    color: Hsla,
}

/// Names that languages go by in Markdown, and the one of the library. It tells `Rust` from `rust`, unlike Orca, so each is
/// also known with a capital at the beginning and with nothing but capitals.
const NAMES: &[(&str, &str)] = &[
    ("astro", "astro"),
    ("bash", "bash"),
    ("sh", "bash"),
    ("shell", "bash"),
    ("zsh", "bash"),
    ("c", "c"),
    ("c++", "cpp"),
    ("cpp", "cpp"),
    ("c#", "csharp"),
    ("cs", "csharp"),
    ("csharp", "csharp"),
    ("cmake", "cmake"),
    ("css", "css"),
    ("scss", "css"),
    ("diff", "diff"),
    ("patch", "diff"),
    ("go", "go"),
    ("golang", "go"),
    ("gql", "graphql"),
    ("graphql", "graphql"),
    ("html", "html"),
    ("java", "java"),
    ("javascript", "javascript"),
    ("js", "javascript"),
    ("jsx", "javascript"),
    ("json", "json"),
    ("jsonc", "json"),
    ("kotlin", "kotlin"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("less", "css"),
    ("lua", "lua"),
    ("make", "make"),
    ("makefile", "make"),
    ("markdown", "markdown"),
    ("md", "markdown"),
    ("mdx", "markdown"),
    ("php", "php"),
    ("proto", "proto"),
    ("protobuf", "proto"),
    ("py", "python"),
    ("python", "python"),
    ("rb", "ruby"),
    ("ruby", "ruby"),
    ("rs", "rust"),
    ("rust", "rust"),
    ("sql", "sql"),
    ("svelte", "svelte"),
    ("swift", "swift"),
    ("toml", "toml"),
    ("ts", "typescript"),
    ("typescript", "typescript"),
    ("tsx", "tsx"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
];
/// Those that have a capital in the middle.
const NAMES_WITH_CAPITALS: &[(&str, &str)] = &[
    ("CMake", "cmake"),
    ("CSharp", "csharp"),
    ("GraphQL", "graphql"),
    ("JavaScript", "javascript"),
    ("ProtoBuf", "proto"),
    ("TypeScript", "typescript"),
];
/// Bytes of a text that are asked for their colors at once, so that few parts in other languages are in them.
const PIECE: usize = 1024;
/// How often a piece has to stay the same until all of it was read: a part may have no colors at all.
const SETTLED: usize = 3;

/// Words of Protocol Buffers without a color.
const MORE_OF_PROTO: &str = r#"
["optional" "required" "map" "stream" "extend" "extensions" "weak" "public" "max"] @keyword
["\"proto2\"" "\"proto3\""] @string"#;

/// The library colors them only as arguments of commands, not in conditions.
const MORE_OF_CMAKE: &str = r#"
([(if_command (argument_list (argument (unquoted_argument)) @constant))
  (elseif_command (argument_list (argument (unquoted_argument)) @constant))
  (while_command (argument_list (argument (unquoted_argument)) @constant))]
  (#match? @constant "^[A-Z@][A-Z0-9_]+@?$"))"#;

/// In a condition of CMake, words such as `AND` belong to the language. The library knows that only of `if` and `elseif`.
fn words_of_while(colors: &str) -> String {
    let rule = colors.find("(elseif_command").map(|at| &colors[at..]);
    let rule = rule.and_then(|rule| Some(&rule[..rule.find("\"))")? + 3]));
    rule.unwrap_or_default().replace("elseif", "while")
}

/// Colors that the library leaves out or gets wrong. Of two rules for the same part, the first one counts, and one that
/// begins at a part around it comes before both.
fn corrected(language: &str, colors: &str) -> String {
    match language {
        // It has none at all.
        "graphql" => include_str!("../assets/colors/graphql.scm").into(),
        "proto" => format!("{colors}\n{MORE_OF_PROTO}\n"),
        // Conditions only other editors know, so that they always hold: every argument would look like a constant, and a
        // remark at the beginning like a word of the language.
        "cmake" => {
            let colors = colors
                .replace(r#"#lua-match? @constant "^[%u@][%u%d_]+$""#, r#"#match? @constant "^[A-Z@][A-Z0-9_]+$""#)
                .replace(r##"#lua-match? @keyword.directive "^#!/""##, r##"#match? @keyword.directive "^#!/""##);
            format!("{colors}\n{}\n{MORE_OF_CMAKE}", words_of_while(&colors))
        }
        // Nearer to red than the color of keywords.
        "diff" => colors.replace("[(deletion) (old_file)] @keyword", "[(deletion) (old_file)] @constant"),
        _ => colors.into(),
    }
}

/// Where the library finds a language inside another. It reads all expressions of a file as one text, in which `total` before
/// `() => …` in the next braces would look like a function. By itself, `items.map((item) => (` before some HTML is no whole
/// expression, so `map` looks like a property there. A script or a style of a page goes on with nothing that is above it,
/// either, and of texts that are read as one everything after the first 512 KB stays plain.
fn apart(injections: &str) -> String {
    let parts = [
        "(script_element\n  (raw_text)",
        "(style_element\n  (raw_text)",
        "(svelte_raw_text)",
        "(attribute_js_expr)",
        "(permissible_text)",
    ];
    parts.iter().fold(injections.into(), |all: String, part| {
        let Some(at) = all.find(part) else { return all };
        let (before, rule) = all.split_at(at);
        format!("{before}{}", rule.replacen("(#set! injection.combined)", "", 1))
    })
}

/// Texts in these languages can end the program, see [`is_too_deep`], and inside of others nobody looks at them before.
const LEFT_PLAIN: &str = "(?i)^(ya?ml|bash|sh|shell|zsh|ruby|rb|kotlin|kt[sm]?|markdown|mdx?)$";

/// Without the rules that find such a language: a template that is named `yaml`, and a text between two lines in PHP.
fn without_deep_ones(injections: &str) -> String {
    let named = "@injection.language)";
    let harmless = format!("@injection.language\n  (#not-match? @injection.language \"{LEFT_PLAIN}\"))");
    injections.replace(r#"(#match? @_name "^ya?ml$")"#, r#"(#eq? @_name "")"#).replace(named, &harmless)
}

/// Makes the library ready. Before that, GraphQL has no colors.
pub fn prepare() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let known = LanguageRegistry::singleton();
        for name in ["graphql", "lua", "proto", "cmake", "diff", "svelte", "astro"] {
            if let Some(mut language) = known.language(name) {
                language.highlights = corrected(name, &language.highlights).into();
                // In Lua they take the color of every function away. The others have none.
                language.locals = "".into();
                language.injections = apart(&language.injections).into();
                known.register(name, &language);
            }
        }
        for name in ["javascript", "typescript", "tsx", "php"] {
            if let Some(mut language) = known.language(name) {
                language.injections = without_deep_ones(&language.injections).into();
                known.register(name, &language);
            }
        }
        let spelled = NAMES.iter().flat_map(|(own, name)| {
            let (first, rest) = own.split_at(1);
            [(*own).to_owned(), own.to_uppercase(), first.to_uppercase() + rest].map(|own| (own, *name))
        });
        let mixed = NAMES_WITH_CAPITALS.iter().map(|(own, name)| ((*own).to_owned(), *name));
        for (own, name) in spelled.chain(mixed) {
            if let Some(language) = known.language(name).filter(|_| own != name) {
                known.register(&own, &language);
            }
        }
    });
}

/// Name of the language of a file, if there are colors for it.
pub fn language(path: &Path) -> Option<&'static str> {
    // As in Orca, `README.MD` is the same kind as `readme.md`.
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let name = name.as_str();
    Some(match (name, Path::new(name).extension().and_then(|extension| extension.to_str()).unwrap_or_default()) {
        ("cargo.lock" | "uv.lock" | "poetry.lock", _) => "toml",
        ("cmakelists.txt", _) | (_, "cmake") => "cmake",
        ("makefile" | "gnumakefile", _) | (_, "mk") => "make",
        (".bashrc" | ".zshrc" | ".profile" | ".envrc", _) | (_, "sh" | "bash" | "zsh") => "bash",
        (_, "rs") => "rust",
        (_, "ts" | "mts" | "cts") => "typescript",
        (_, "tsx") => "tsx",
        (_, "js" | "mjs" | "cjs" | "jsx") => "javascript",
        (_, "py" | "pyi") => "python",
        (_, "go") => "go",
        (_, "java") => "java",
        (_, "kt" | "kts") => "kotlin",
        (_, "cs") => "csharp",
        (_, "c" | "h") => "c",
        (_, "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx") => "cpp",
        (_, "swift") => "swift",
        (_, "rb") => "ruby",
        (_, "php") => "php",
        (_, "sql") => "sql",
        (_, "html" | "htm") => "html",
        (_, "svelte") => "svelte",
        (_, "astro") => "astro",
        (_, "graphql" | "gql") => "graphql",
        (_, "proto") => "proto",
        (_, "lua") => "lua",
        (_, "diff" | "patch") => "diff",
        (_, "css" | "scss" | "less") => "css",
        (_, "json" | "jsonc") => "json",
        (_, "toml") => "toml",
        (_, "yaml" | "yml") => "yaml",
        (_, "md" | "mdx" | "markdown") => "markdown",
        _ => return None,
    })
}

/// Letters at the beginning of a script that are looked at for the program that runs it.
const LONGEST_SHEBANG: usize = 256;

/// Name of the language of a file. One without an ending may say in its first line which program runs it, as in Orca.
pub fn language_of(path: &Path, text: &str) -> Option<&'static str> {
    let language = language(path).or_else(|| if path.extension().is_none() { language_of_script(text) } else { None });
    language.filter(|language| !is_too_deep(language, text))
}

/// Parts inside of parts in one line of YAML.
const DEEPEST_YAML: usize = 100;
/// Letters of all texts between two lines (`<<END`) that are open at once, with what is remembered of each.
const MOST_OPEN: usize = 900;
/// Pieces of code inside of strings in one file of Kotlin.
const MOST_PIECES: usize = 500;

/// The libraries for some languages end the whole program when more is open at once than fits into 1024 letters. These texts
/// are left plain, and so are a few that would have been fine.
pub(crate) fn is_too_deep(language: &str, text: &str) -> bool {
    match language {
        "yaml" => is_deep_yaml(text),
        "kotlin" => text.matches("${").nth(MOST_PIECES).is_some(),
        "bash" => has_many_open_texts(text, true),
        "ruby" => has_many_open_texts(text, false),
        "markdown" => has_deep_block(text),
        _ => false,
    }
}

/// Whether [`is_too_deep`] looks at texts in this language at all.
pub(crate) fn can_be_too_deep(language: &str) -> bool {
    matches!(language, "yaml" | "kotlin" | "bash" | "ruby" | "markdown")
}

/// Whether one of its blocks of code, or the YAML at its beginning, is too deep. Where the blocks are is left to the library, so
/// all of the text is looked at when it names such a language.
fn has_deep_block(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let names = |names: &[&str]| names.iter().any(|name| lower.contains(name));
    // The lines around the YAML at the beginning.
    let has_head = text.trim_start().starts_with(['-', '*', '_']);
    (has_head || names(&["yaml", "yml"])) && is_too_deep("yaml", text)
        || names(&["kotlin", "`kt", "~kt", " kt", "{kt", ".kt"]) && is_too_deep("kotlin", text)
        || ["bash", "ruby"].iter().any(|language| blocks_in(language, text).any(|code| is_too_deep(language, &code)))
}

/// Blocks of code in this language. In others, such as C++, `<<` means something else.
fn blocks_in<'a>(language: &'a str, text: &'a str) -> impl Iterator<Item = String> + 'a {
    prepare();
    let mut lines = text.lines();
    // A block can stand in a list or in a quote.
    let is_before = |letter: char| " \t>-+*.)".contains(letter) || letter.is_ascii_digit();
    let fence = move |line: &'a str| {
        let own = line.trim_start_matches(is_before);
        let sign = own.chars().next().filter(|sign| matches!(sign, '`' | '~'))?;
        let (fence, name) = own.split_at(own.find(|letter| letter != sign).unwrap_or(own.len()));
        (fence.len() >= 3).then_some((fence, name.trim(), line.len() - own.len()))
    };
    let is_own = move |name: &str| {
        let name = name.trim_start_matches(['{', '.', ' ']);
        let name = name.split(|letter: char| letter.is_whitespace() || ",{}".contains(letter)).next();
        let known = LanguageRegistry::singleton().language(name.unwrap_or_default());
        known.is_some_and(|known| known.name == language)
    };
    std::iter::from_fn(move || {
        let (end, _, before) = lines.by_ref().filter_map(fence).find(|(_, name, _)| is_own(name))?;
        // Until a line with nothing but its end, also when others seem to begin before. One that is further to the right, or in
        // a list or a quote of its own, may be code.
        let is_code = |line: &&'a str| {
            !fence(line).is_some_and(|(fence, name, at)| name.is_empty() && at <= before && fence.starts_with(end))
        };
        Some(lines.by_ref().take_while(is_code).flat_map(|line| [line, "\n"]).collect())
    })
}

/// Each part begins with one of a few signs, and further to the right than the one around it.
fn is_deep_yaml(text: &str) -> bool {
    let is_blank = |byte: &u8| byte.is_ascii_whitespace();
    text.as_bytes().split(|byte| *byte == b'\n').any(|line| {
        // In Markdown it can stand in a quote.
        let indent = line.iter().take_while(|byte| is_blank(byte) || **byte == b'>').count();
        let is_sign = |at: &usize| matches!(line[*at], b'-' | b'?' | b':') && line.get(at + 1).is_none_or(is_blank);
        indent > DEEPEST_YAML || (indent..line.len()).filter(is_sign).nth(DEEPEST_YAML).is_some()
    })
}

/// `<<END` opens one, and a line with nothing but `END` ends it. In Ruby, `list << item` is something else.
fn has_many_open_texts(text: &str, may_have_blanks: bool) -> bool {
    let mut open: Vec<&str> = Vec::new();
    for line in text.lines() {
        if let Some(at) = open.iter().rposition(|word| *word == line.trim()) {
            open.remove(at);
        }
        let mut rest = line;
        while let Some((_, next)) = rest.split_once("<<") {
            // `<<<` only gives one line to a program.
            let after = next.trim_start_matches('<');
            rest = after;
            let blanks: &[char] = if may_have_blanks { &[' ', '\t'] } else { &[] };
            let word = after.trim_start_matches(['-', '~']).trim_start_matches(blanks);
            let word = word.trim_start_matches(['"', '\'', '`', '\\']);
            let word = &word[..word
                .find(|letter: char| letter.is_whitespace() || "\"'`;|&),.<>".contains(letter))
                .unwrap_or(word.len())];
            if after.len() == next.len() && (may_have_blanks || !word.is_empty()) {
                open.push(word);
            }
        }
        if open.iter().map(|word| word.len() + 8).sum::<usize>() > MOST_OPEN {
            return true;
        }
    }
    false
}

fn language_of_script(text: &str) -> Option<&'static str> {
    let first = text[..text.floor_char_boundary(LONGEST_SHEBANG)].lines().next()?;
    let first = first.trim_start_matches('\u{feff}').trim_start().strip_prefix("#!")?;
    // `env -S NAME=value python3` sets something first.
    let mut words = first.split_whitespace();
    let words = std::iter::from_fn(|| {
        let word = words.next()?;
        // What stands behind these belongs to them.
        if matches!(word, "-u" | "--unset" | "-C" | "--chdir" | "-P") {
            words.next();
        }
        Some(word)
    });
    let words = words.filter(|word| !word.contains('='));
    let programs = words.filter_map(|word| word.rsplit(['/', '\\']).next());
    let programs = programs.map(str::to_ascii_lowercase);
    let mut programs = programs.map(|name| name.strip_suffix(".exe").map(str::to_owned).unwrap_or(name));
    // `env` only passes on to another program, and may have options.
    let program = programs.find(|name| !matches!(name.as_str(), "" | "env") && !name.starts_with('-'))?;
    Some(match program.trim_end_matches(|letter: char| letter.is_ascii_digit() || letter == '.') {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "fish" => "bash",
        "python" | "pypy" | "uv" => "python",
        "node" | "nodejs" | "deno" | "bun" => "javascript",
        "ts-node" | "tsx" => "typescript",
        "ruby" => "ruby",
        "php" => "php",
        "lua" | "luajit" => "lua",
        _ => return None,
    })
}

/// How files in this language are usually indented, for one that does not tell.
pub fn usual_indent(language: &str) -> Indent {
    let has_tabs = matches!(language, "go" | "make");
    let is_wide = matches!(
        language,
        "rust" | "python" | "java" | "kotlin" | "csharp" | "c" | "cpp" | "swift" | "php" | "go" | "make"
    );
    Indent { width: if is_wide { 4 } else { 2 }, has_tabs }
}

/// Until when more parts in other languages are looked for, from the beginning. In a text of brackets inside of brackets each piece takes long.
/// The first reading of a text has no end: with one, the library gives each part so little time that a long script inside of
/// a page loses its colors.
const LONGEST: Duration = Duration::from_secs(3);

/// Colors of a whole text, in order. Takes long for long texts.
pub fn inks(text: &str, path: &Path, is_dark: bool) -> Vec<Ink> {
    inks_within(LONGEST, text, path, is_dark)
}

fn inks_within(longest: Duration, text: &str, path: &Path, is_dark: bool) -> Vec<Ink> {
    let Some(language) = language_of(path, text).filter(|_| !text.is_empty() && text.len() <= MOST_BYTES) else {
        return Vec::new();
    };
    prepare();
    let began = Instant::now();
    let mut highlighter = SyntaxHighlighter::new(language);
    highlighter.update(None, &Rope::from(text), None);
    let theme = if is_dark { HighlightTheme::default_dark() } else { HighlightTheme::default_light() };
    // Of many parts in other languages, such as expressions in Astro, it reads only some each time that it is asked. All of
    // the text would be colored again each time, and a piece that was read is remembered.
    // Most languages have no such parts, and asking for each piece of a long file would take long for nothing.
    let has_parts = LanguageRegistry::singleton().language(language).is_some_and(|known| !known.injections.is_empty());
    let mut start = if has_parts { 0 } else { text.len() };
    while start < text.len() && began.elapsed() < longest {
        let end = text.ceil_char_boundary(start + PIECE);
        let (mut last, mut same) = (Vec::new(), 0);
        while same < SETTLED && began.elapsed() < longest {
            let styles = highlighter.styles(&(start..end), &*theme);
            same = if styles == last { same + 1 } else { 0 };
            last = styles;
        }
        start = end;
    }
    let styles = highlighter.styles(&(0..text.len()), &*theme);
    let mut inks: Vec<Ink> = Vec::new();
    for (range, style) in styles {
        let (Some(color), Ok(start), Ok(end)) = (style.color, range.start.try_into(), range.end.try_into()) else {
            continue;
        };
        match inks.last_mut() {
            Some(last) if last.end == start && last.color == color => last.end = end,
            _ => inks.push(Ink { start, end, color }),
        }
    }
    inks
}

/// Longer blocks stay plain in the preview. It colors them while it draws, and nothing else happens in the window meanwhile.
const LONGEST_BLOCK: usize = 32 * 1024;
/// So does one that takes longer, as one made to be slow does. Others are read in a few milliseconds.
const LONGEST_READING: Duration = Duration::from_millis(250);

type BlockColors = dyn Fn(&CodeBlock) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync;

/// What colors the code in Markdown. The same one for the same colors, because the preview asks again for a new one.
pub fn block_colors(theme: &Arc<HighlightTheme>) -> Arc<BlockColors> {
    thread_local! {
        static LAST: RefCell<Option<(Arc<HighlightTheme>, Arc<BlockColors>)>> = const { RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| {
        if let Some((_, colors)) = last.as_ref().filter(|(known, _)| Arc::ptr_eq(known, theme)) {
            return colors.clone();
        }
        let own = theme.clone();
        let colors: Arc<BlockColors> = Arc::new(move |block| colors_of(block, &own, LONGEST_READING));
        *last = Some((theme.clone(), colors.clone()));
        colors
    })
}

fn end_of(text: &str) -> Point {
    Point::new(text.matches('\n').count(), text.len() - text.rfind('\n').map_or(0, |at| at + 1))
}

fn colors_of(block: &CodeBlock, theme: &HighlightTheme, longest: Duration) -> Vec<(Range<usize>, HighlightStyle)> {
    thread_local! {
        /// Reading the rules of a language takes longer than most blocks.
        static KNOWN: RefCell<HashMap<String, SyntaxHighlighter>> = RefCell::new(HashMap::new());
    }
    let (Some(name), code) = (block.lang(), block.code()) else { return Vec::new() };
    prepare();
    let language = LanguageRegistry::singleton().language(&name).map(|language| language.name.to_string());
    let Some(language) = language.filter(|language| code.len() <= LONGEST_BLOCK && !is_too_deep(language, &code))
    else {
        return Vec::new();
    };
    KNOWN.with_borrow_mut(|known| {
        let mut highlighter = known.remove(&language).unwrap_or_else(|| SyntaxHighlighter::new(&name));
        let (old, new) = (highlighter.text().to_string(), Rope::from(code.as_ref()));
        // Nothing of the block before may stay, or it would give this one other colors.
        let edit = InputEdit {
            start_byte: 0,
            old_end_byte: old.len(),
            new_end_byte: new.len(),
            start_position: Point::new(0, 0),
            old_end_position: end_of(&old),
            new_end_position: end_of(&code),
        };
        if !highlighter.update(Some(edit), &new, Some(longest)) {
            // It has only half of this block now.
            return Vec::new();
        }
        let styles = highlighter.styles(&(0..code.len()), theme);
        known.insert(language, highlighter);
        styles
    })
}

/// A line the way it is drawn.
#[derive(Debug, Default, PartialEq)]
pub struct Drawn {
    pub text: String,
    pub styles: Vec<(Range<usize>, HighlightStyle)>,
}

/// Letters that change the order of others, or that nobody sees, could hide what a line does.
fn is_hidden(letter: char) -> bool {
    letter.is_control()
        || matches!(letter, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// `at` is where the line begins in the text that `inks` belongs to, and `marks` are in the line.
pub fn draw(line: &str, at: usize, inks: &[Ink], marks: &[Range<usize>], mark: Hsla) -> Drawn {
    let mut drawn = Drawn::default();
    let mut ink = inks.partition_point(|ink| ink.end as usize <= at);
    let mut marks = marks.iter().peekable();
    let mut column = 0;
    for (index, letter) in line.char_indices() {
        if column >= MOST_LETTERS {
            drawn.text.push_str(" \u{2026}");
            break;
        }
        while inks.get(ink).is_some_and(|ink| ink.end as usize <= at + index) {
            ink += 1;
        }
        while marks.next_if(|mark| mark.end <= index).is_some() {}
        let color = inks.get(ink).filter(|ink| ink.start as usize <= at + index).map(|ink| ink.color);
        let background = marks.peek().filter(|mark| mark.start <= index).map(|_| mark);
        let start = drawn.text.len();
        match letter {
            '\t' => {
                let width = TAB - column % TAB;
                drawn.text.extend(std::iter::repeat_n(' ', width));
                column += width - 1;
            }
            letter if is_hidden(letter) => {
                // Writing into a string never fails.
                let _ = write!(drawn.text, "<{:02x}>", u32::from(letter));
            }
            letter => drawn.text.push(letter),
        }
        column += 1;
        if color.is_none() && background.is_none() {
            continue;
        }
        let style = HighlightStyle { color, background_color: background, ..HighlightStyle::default() };
        let end = drawn.text.len();
        match drawn.styles.last_mut() {
            Some((range, last)) if range.end == start && *last == style => range.end = end,
            _ => drawn.styles.push((start..end, style)),
        }
    }
    drawn
}

#[cfg(test)]
mod tests {
    use gpui::{black, white};
    use rstest::rstest;

    use super::*;

    fn colors(name: &str, code: &str) -> Vec<(Range<usize>, HighlightStyle)> {
        // More time than in the window, because many tests run at once.
        colors_within(name, code, Duration::from_secs(20))
    }

    fn colors_within(name: &str, code: &str, longest: Duration) -> Vec<(Range<usize>, HighlightStyle)> {
        let block = CodeBlock::from_code(code.to_owned(), Some(name.to_owned()));
        colors_of(&block, &HighlightTheme::default_dark(), longest)
    }

    fn colored(name: &str, times: usize) -> bool {
        colors(name, &"let a = 1;\n".repeat(times)).iter().any(|(_, style)| style.color.is_some())
    }

    #[rstest]
    #[case::short("rust", 10, true)]
    #[case::almost_too_long("Rust", 2_900, true)]
    #[case::too_long("rust", 3_000, false)]
    #[case::of_no_language("nothing", 10, false)]
    fn given_block_of_code_when_the_preview_colors_it_then_a_long_one_stays_plain(
        #[case] name: &str,
        #[case] times: usize,
        #[case] expected: bool,
    ) {
        // Given
        let before = colored("rust", 10);

        // When
        let is_colored = colored(name, times);

        // Then
        assert_eq!((before, is_colored), (true, expected));
    }

    #[test]
    fn given_block_when_the_preview_colors_another_one_after_it_then_that_one_looks_as_it_does_alone() {
        // Given
        let alone = colors("lua", "setup");

        // When
        colors("lua", "{ a = 1 }");
        let after = colors("lua", "setup");

        // Then
        assert_eq!(after, alone);
    }

    #[test]
    fn given_block_made_to_be_slow_when_the_preview_colors_it_then_it_stays_plain_and_the_next_one_does_not() {
        // Given
        let slow = "'".repeat(LONGEST_BLOCK);

        // When
        let (plain, next) = (colors_within("lua", &slow, Duration::from_millis(50)), colors("lua", "local a = 1"));

        // Then
        assert_eq!((plain.len(), next.is_empty()), (0, false));
    }

    #[test]
    fn given_page_in_a_text_of_php_when_coloring_then_it_has_colors() {
        // Given
        let text = "<?php\n$a = <<<HTML\n<b>one</b>\nHTML;\n";

        // When
        let inks = inks(text, Path::new("a.php"), true);

        // Then
        assert!(inks.iter().any(|ink| &text[ink.start as usize..ink.end as usize] == "b"), "{inks:?}");
    }

    #[rstest]
    #[case::texts_in_one_line("a.sh", "(<<A ".repeat(300), None)]
    #[case::texts_that_begin_in_each_other("a.sh", format!("{}{}", "$(cat << 'A'\n".repeat(300), "A\n)\n".repeat(300)), None)]
    #[case::text_with_a_long_end("a.rb", format!("print(<<{0}, 1)\n{0}\n", "A".repeat(1_020)), None)]
    #[case::strings_in_each_other("a.kt", "\"${".repeat(2_000), None)]
    #[case::shell_in_markdown("a.md", format!("- ````sh\n  ```\n{}\n  ````\n", "(<<A ".repeat(300)), None)]
    #[case::many_texts_one_after_the_other("a.rb", "check(<<~A, <<~B)\n  one\nA\n  two\nB\nlist << item\n".repeat(300), Some("ruby"))]
    #[case::cpp_in_markdown("a.md", format!("```cpp\n{}```\n", "out << \"a\" << b << c;\n".repeat(100)), Some("markdown"))]
    #[case::parts_in_one_line("a.yaml", "? ".repeat(1_000), None)]
    #[case::parts_that_begin_further_to_the_right("a.yaml", (0..600).map(|at| format!("{}?\n", " ".repeat(at))).collect(), None)]
    #[case::yaml_in_markdown("a.md", format!("```yaml\n{}\n```\n", "? ".repeat(1_000)), None)]
    #[case::yaml_in_a_quote("a.md", (0..600).fold("> ```yaml\n".into(), |all: String, at| format!("{all}> {}?\n", " ".repeat(at))), None)]
    #[case::yaml_after_a_name_in_braces("a.md", format!("```{{yaml}}\n{}\n```\n", "? ".repeat(1_000)), None)]
    #[case::yaml_after_a_fence_in_a_remark("a.md", format!("<!--\n```\n-->\n\n```yaml\n{}\n```\n", "? ".repeat(1_000)), None)]
    #[case::shell_after_a_line_like_a_fence("a.md", format!("``` a`b\n\n```sh\n{}\n```\n", "(<<A ".repeat(300)), None)]
    #[case::shell_with_a_quote_like_its_end("a.md", format!("```sh\n> ```\n{}\n```\n", "(<<A ".repeat(300)), None)]
    #[case::shell_with_an_end_too_far_right("a.md", format!("```sh\n     ```\n{}\n```\n", "(<<A ".repeat(300)), None)]
    #[case::desktop_with_much_javascript("a.md", format!("On the desktop\n```js\n{}```\n", "`${b}`;\n".repeat(600)), Some("markdown"))]
    #[case::kotlin_in_markdown("a.md", format!("```kt\n{}\n```\n", "\"${".repeat(2_000)), None)]
    #[case::shell_after_shell("a.md", format!("```sh\nls\n```\n\n```sh\n{}\n```\n", "(<<A ".repeat(300)), None)]
    #[case::yaml_in_javascript("a.js", format!("const a = yaml`{}`;\n", "? ".repeat(1_000)), Some("javascript"))]
    #[case::yaml_in_typescript("a.ts", format!("const a = yml`{}`;\n", "? ".repeat(1_000)), Some("typescript"))]
    #[case::yaml_in_tsx("a.tsx", format!("const a = yaml`{}`;\n", "? ".repeat(1_000)), Some("tsx"))]
    #[case::yaml_in_php("a.php", format!("<?php\n$a = <<<YAML\n{}\nYAML;\n", "? ".repeat(1_000)), Some("php"))]
    #[case::yaml_in_php_with_quotes("a.php", format!("<?php\n$a = <<<'Yml'\n{}\nYml;\n", "? ".repeat(1_000)), Some("php"))]
    #[case::shell_in_php("a.php", format!("<?php\n$a = <<<'bash'\n{}\nbash;\n", "(<<A ".repeat(300)), Some("php"))]
    #[case::many_texts_that_go_into_files("a.sh", "cat <<EOF>a\n  one\nEOF\n".repeat(300), Some("bash"))]
    #[case::usual_parts("a.yaml", "- a:\n    - b: [1, 2]\n".repeat(200), Some("yaml"))]
    fn given_text_when_more_is_open_at_once_than_its_library_can_take_then_it_stays_plain(
        #[case] path: &str,
        #[case] text: String,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let (path, name) = (Path::new(path), path.trim_start_matches("a."));

        // When
        let language = language_of(path, &text);
        let (file, block) = (inks(&text, path, true), colors(name, &text));

        // Then
        assert_eq!(language, expected);
        assert_eq!((file.is_empty(), block.is_empty()), (expected.is_none(), expected.is_none()));
    }

    #[test]
    fn given_same_colors_when_drawing_again_then_the_preview_does_not_color_its_code_anew() {
        // Given
        let theme = Arc::new(HighlightTheme::clone(&HighlightTheme::default_dark()));
        let first = block_colors(&theme);

        // When
        let (same, other) = (block_colors(&theme), block_colors(&HighlightTheme::default_light()));

        // Then
        assert!(Arc::ptr_eq(&first, &same));
        assert!(!Arc::ptr_eq(&first, &other));
    }

    #[test]
    fn given_source_code_when_coloring_then_its_words_have_colors_in_order() {
        // Given
        let text = "fn main() { let text = \"one\"; }\n";

        // When
        let inks = inks(text, Path::new("src/main.rs"), true);

        // Then
        assert!(inks.is_sorted_by(|a, b| a.end <= b.start), "{inks:?}");
        let color = |word: &str| {
            let at = u32::try_from(text.find(word).unwrap()).unwrap();
            inks.iter().find(|ink| (ink.start..ink.end).contains(&at)).map(|ink| ink.color)
        };
        assert!(color("fn").is_some() && color("\"one\"").is_some() && color("fn") != color("\"one\""));
    }

    #[rstest]
    #[case::svelte("App.svelte", "<script lang=\"ts\">\n  const total = \"one\";\n</script>\n{#if total}<p>{total}</p>{/if}\n<style>\n  p { color: red; }\n</style>\n", &[("const", "keyword"), ("\"one\"", "string"), ("if", "keyword"), ("p>", "tag"), ("color", "property")])]
    #[case::astro("a.astro", "---\nconst total = \"one\";\n---\n<p class=\"x\">{total}</p>\n<style>\n  p { color: red; }\n</style>\n", &[("const", "keyword"), ("\"one\"", "string"), ("p class", "tag"), ("class", "property"), ("color", "property")])]
    #[case::graphql("a.graphql", "# one\ntype User implements Node {\n  id: ID! @key(name: \"x\")\n}\nquery Find($id: ID) { user(id: $id) { name } }\n", &[("# one", "comment"), ("type", "keyword"), ("User", "type"), ("id", "property"), ("@key", "attribute"), ("\"x\"", "string"), ("query", "keyword"), ("Find", "function"), ("$id", "variable.special"), ("user(", "property")])]
    #[case::arguments_of_graphql("a.graphql", "type A @key(name: \"x\") { b(first: Int): B }\nquery { user(id: 1) { c } }\n", &[("name", "property"), ("first", "property"), ("id", "property")])]
    #[case::protocol_buffers("a.proto", "syntax = \"proto3\";\nmessage User {\n  optional string name = 1;\n  map<string, int32> all = 2;\n}\nservice Users { rpc All(stream User) returns (User); }\n", &[("syntax", "keyword"), ("\"proto3\"", "string"), ("message", "keyword"), ("User", "type"), ("optional", "keyword"), ("string", "type"), ("1", "number"), ("map", "keyword"), ("stream", "keyword")])]
    #[case::cmake("CMakeLists.txt", "# one\nif(WIN32)\n  set(NAME \"x\")\nendif()\n", &[("# one", "comment"), ("if", "keyword"), ("WIN32", "constant"), ("set", "function"), ("\"x\"", "string"), ("endif", "keyword")])]
    #[case::lua("a.lua", "-- one\nlocal function run(a) return \"x\" end\n", &[("-- one", "comment"), ("local", "keyword"), ("run", "function"), ("\"x\"", "string"), ("end", "keyword")])]
    #[case::diff("a.patch", "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n", &[("--- a", "constant"), ("+++ b", "string"), ("@@", "attribute"), ("-old", "constant"), ("+new", "string")])]
    fn given_file_of_a_language_when_coloring_then_its_parts_have_the_colors_of_what_they_are(
        #[case] path: &str,
        #[case] text: &str,
        #[case] parts: &[(&str, &str)],
    ) {
        // Given
        let path = Path::new(path);

        // When
        let inks = inks(text, path, true);

        // Then
        let theme = HighlightTheme::default_dark();
        let has_its_color = |(part, name): &&(&str, &str)| {
            let at = u32::try_from(text.find(*part).unwrap()).unwrap();
            let color = inks.iter().find(|ink| (ink.start..ink.end).contains(&at)).map(|ink| ink.color);
            color.is_some() && color == theme.style(name).and_then(|style| style.color)
        };
        let others: Vec<_> = parts.iter().filter(|part| !has_its_color(part)).collect();
        assert!(others.is_empty(), "in another color: {others:?}");
    }

    #[rstest]
    #[case::cmake("CMakeLists.txt", "add_executable(app main.cpp)\n", "main.cpp")]
    #[case::astro("a.astro", "<p>{total}</p><button onclick={() => f(2)}>x</button>\n", "total")]
    #[case::svelte("a.svelte", "<p>{total}</p><button on:click={() => f(2)}>x</button>\n", "total")]
    fn given_ordinary_word_when_coloring_then_it_stays_quiet(
        #[case] path: &str,
        #[case] text: &str,
        #[case] word: &str,
    ) {
        // Given
        let at = u32::try_from(text.find(word).unwrap()).unwrap();

        // When
        let inks = inks(text, Path::new(path), true);

        // Then
        assert!(!inks.is_empty() && !inks.iter().any(|ink| (ink.start..ink.end).contains(&at)), "{inks:?}");
    }

    #[rstest]
    #[case::added("+new")]
    #[case::removed("-old")]
    fn given_lines_of_a_diff_when_coloring_then_new_and_gone_ones_differ(#[case] line: &str) {
        // Given
        let text = "@@ -1 +1 @@\n-old\n+new\n";

        // When
        let inks = inks(text, Path::new("a.diff"), true);

        // Then
        let at = u32::try_from(text.find(line).unwrap()).unwrap();
        let of_line: Vec<_> =
            inks.iter().filter(|ink| (ink.start..ink.end).contains(&at)).map(|ink| ink.color).collect();
        let others = inks.iter().filter(|ink| !(ink.start..ink.end).contains(&at)).map(|ink| ink.color);
        assert_eq!(of_line.len(), 1);
        assert!(others.into_iter().all(|color| color != of_line[0]));
        assert_ne!(of_line[0], super::inks("fn", Path::new("a.rs"), true)[0].color);
    }

    /// In light colors, where every one of them has a color.
    #[test]
    fn given_condition_of_cmake_when_coloring_then_its_words_differ_from_its_constants() {
        // Given
        let text = "if(NOT WIN32)\n";

        // When
        let inks = inks(text, Path::new("CMakeLists.txt"), false);

        // Then
        let theme = HighlightTheme::default_light();
        let color = |name: &str| theme.style(name).and_then(|style| style.color);
        let parts: Vec<_> =
            inks.iter().map(|ink| (&text[ink.start as usize..ink.end as usize], Some(ink.color))).collect();
        assert_eq!(parts, [("if", color("keyword")), ("NOT", color("keyword")), ("WIN32", color("constant"))]);
    }

    #[rstest]
    #[case::by_name("web/CMAKELISTS.TXT", "cmake")]
    #[case::by_ending("web/App.Svelte", "svelte")]
    #[case::short_ending("schema.GQL", "graphql")]
    #[case::name_with_capitals("web/Makefile", "make")]
    #[case::lock_file("Cargo.lock", "toml")]
    fn given_name_with_other_capitals_when_looking_for_the_language_then_it_is_found(
        #[case] path: &str,
        #[case] expected: &str,
    ) {
        // Given
        let path = Path::new(path);

        // When
        let language = language(path);

        // Then
        assert_eq!(language, Some(expected));
    }

    #[test]
    fn given_remark_at_the_beginning_of_cmake_when_coloring_then_it_looks_like_the_others() {
        // Given
        let text = "# one\nproject(shop)\n# two\n";

        // When
        let inks = inks(text, Path::new("CMakeLists.txt"), true);

        // Then
        assert_eq!(inks[0].color, inks[inks.len() - 1].color);
    }

    #[rstest]
    #[case::other_name("shell", "for")]
    #[case::with_capitals("GraphQL", "type")]
    #[case::only_capitals("RUST", "fn")]
    #[case::one_capital("Json", "true")]
    #[case::with_signs("C++", "class")]
    #[case::with_signs_and_without_capitals("c#", "class")]
    #[case::new_language("PROTO", "message")]
    fn given_code_in_markdown_when_coloring_then_the_name_of_its_language_counts_in_any_spelling(
        #[case] name: &str,
        #[case] word: &str,
        #[values("a.md", "a.mdx")] path: &str,
    ) {
        // Given
        let text = format!("Text\n\n```{name}\n{word} \n```\n\n```nothing\n{word} \n```\n");

        // When
        let inks = inks(&text, Path::new(path), true);

        // Then
        let color = |at: usize| inks.iter().rfind(|ink| ink.start as usize <= at).map(|ink| ink.color);
        let (own, plain) = (text.find(&format!("\n{word} ")).unwrap() + 1, text.rfind(word).unwrap());
        assert_ne!(color(own), color(plain));
    }

    #[rstest]
    #[case::astro("a.astro", "", 10_000)]
    #[case::svelte("a.svelte", "", 10_000)]
    #[case::after_many_without_a_color("a.astro", "<p>{ }</p>\n", 50)]
    #[case::close_together("a.astro", "{f(\"x\")}{g()}", 50)]
    fn given_many_expressions_when_coloring_then_all_of_them_have_colors(
        #[case] path: &str,
        #[case] before: &str,
        #[case] count: usize,
    ) {
        // Given
        let text = before.repeat(900) + &"<p>{f(\"x\")}</p>\n".repeat(count);

        // When
        let inks = inks_within(Duration::from_secs(120), &text, Path::new(path), true);

        // Then
        let mut plain = text.match_indices("\"x\"").filter(|(at, _)| {
            let next = inks.partition_point(|ink| ink.end as usize <= *at);
            inks.get(next).is_none_or(|ink| ink.start as usize > *at)
        });
        assert_eq!(plain.next(), None);
    }

    #[rstest]
    #[case::astro("a.astro", "---\nconst label = build\n---\n<p></p>\n")]
    #[case::svelte("a.svelte", "<script module>\nconst label = build\n</script>\n")]
    fn given_script_that_begins_with_a_bracket_when_coloring_then_the_one_above_it_ends_before(
        #[case] path: &str,
        #[case] above: &str,
    ) {
        // Given
        let text = format!("{above}<script>\n(() => 1)()\n</script>\n");

        // When
        let both = inks(&text, Path::new(path), false);

        // Then
        let alone = inks(above, Path::new(path), false);
        let color = |inks: &[Ink], word: &str| {
            let at = u32::try_from(text.find(word).unwrap()).unwrap();
            inks.iter().find(|ink| (ink.start..ink.end).contains(&at)).map(|ink| ink.color)
        };
        assert!(color(&both, "const").is_some() && color(&both, "1)").is_some());
        assert_eq!(color(&both, "build"), color(&alone, "build"));
    }

    #[rstest]
    #[case::astro("a.astro")]
    #[case::svelte("a.svelte")]
    fn given_two_long_styles_in_a_page_when_coloring_then_the_second_has_colors_too(#[case] path: &str) {
        // Given
        let style = format!("<style>\n{}</style>\n", "p { color: red; }\n".repeat(17_000));
        let text = format!("{style}{style}");

        // When
        let inks = inks(&text, Path::new(path), true);

        // Then
        let at = u32::try_from(text.rfind("color").unwrap()).unwrap();
        assert!(inks.iter().any(|ink| (ink.start..ink.end).contains(&at)));
    }

    /// The library leaves it out. What is around it must not suffer.
    #[test]
    fn given_style_that_is_too_long_when_coloring_then_only_that_stays_plain() {
        // Given
        let style = "p { color: red; }\n".repeat(35_000);
        let text = format!("<style>\n{style}</style>\n<p>{{f(\"x\")}}</p>\n");

        // When
        let inks = inks(&text, Path::new("a.astro"), true);

        // Then
        let at = |word: &str| u32::try_from(text.rfind(word).unwrap()).unwrap();
        let has_ink = |at: u32| inks.iter().any(|ink| (ink.start..ink.end).contains(&at));
        assert_eq!((has_ink(at("color")), has_ink(at("\"x\""))), (false, true));
    }

    #[test]
    fn given_condition_of_cmake_when_coloring_then_its_words_look_the_same_in_each_command() {
        // Given
        let text = "if(NOT DONE AND X86)\nelseif(NOT DONE AND X86)\nwhile(NOT DONE AND X86)\n";

        // When
        let inks = inks(text, Path::new("CMakeLists.txt"), true);

        // Then
        let color =
            |at: usize| inks.iter().find(|ink| (ink.start as usize..ink.end as usize).contains(&at)).unwrap().color;
        let colors = |word: &str| text.match_indices(word).map(|(at, _)| color(at)).collect::<Vec<_>>();
        let (not, and, name) = (colors("NOT"), colors("AND"), colors("DONE"));
        assert_eq!((&not, not[0]), (&and, not[2]));
        assert!(not[0] != name[0] && name[0] == name[2] && name[0] == name[1], "{not:?} {name:?}");
    }

    #[rstest]
    #[case::less("shop.less")]
    #[case::svelte("App.svelte")]
    #[case::astro("index.astro")]
    #[case::graphql("schema.graphql")]
    #[case::protocol_buffers("user.proto")]
    #[case::cmake("CMakeLists.txt")]
    #[case::lua("init.lua")]
    fn given_file_that_does_not_tell_when_asking_for_its_indent_then_it_is_two_spaces(#[case] path: &str) {
        // Given
        let language = language(Path::new(path)).unwrap();

        // When
        let indent = usual_indent(language);

        // Then
        assert_eq!(indent, Indent { width: 2, has_tabs: false });
    }

    #[rstest]
    #[case::direct("tools/cleanup", "#!/usr/bin/lua\n", Some("lua"))]
    #[case::through_another("tools/cleanup", "#!/usr/bin/env lua\n", Some("lua"))]
    #[case::with_options("tools/cleanup", "#! /usr/bin/env -S uv run --script\n", Some("python"))]
    #[case::with_a_version("tools/cleanup", "#!/usr/local/bin/python3.12\r\n", Some("python"))]
    #[case::ending_that_counts("tools/cleanup.rb", "#!/usr/bin/env lua\n", Some("ruby"))]
    #[case::ending_nobody_knows("tools/cleanup.txt", "#!/usr/bin/env lua\n", None)]
    #[case::program_nobody_knows("tools/cleanup", "#!/usr/bin/env perl\n", None)]
    #[case::nothing_but_the_sign("tools/cleanup", "#!", None)]
    #[case::name_like_an_ending("bin/go", "#!/bin/bash\n", Some("bash"))]
    #[case::name_like_an_ending_that_says_nothing("bin/go", "", None)]
    #[case::from_windows("tools/cleanup", "\u{feff}#!/usr/bin/env.exe python.exe\n", Some("python"))]
    #[case::after_what_is_taken_away("tools/cleanup", "#!/usr/bin/env -S -u PYTHONPATH python3\n", Some("python"))]
    #[case::after_what_is_set("tools/cleanup", "#!/usr/bin/env -S PYTHONPATH=/opt/lua python3\n", Some("python"))]
    #[case::later_line("tools/cleanup", "one\n#!/usr/bin/env lua\n", None)]
    fn given_script_without_an_ending_when_looking_for_its_language_then_the_first_line_tells(
        #[case] path: &str,
        #[case] text: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let path = Path::new(path);

        // When
        let found = language_of(path, text);

        // Then
        assert_eq!(found, expected);
    }

    #[test]
    fn given_script_without_an_ending_when_coloring_then_it_has_colors() {
        // Given
        let text = "#!/usr/bin/env lua\nlocal function run() end\n";

        // When
        let inks = inks(text, Path::new("tools/cleanup"), true);

        // Then
        assert!(!inks.is_empty());
    }

    #[rstest]
    #[case::unknown_kind("data.xyz", "fn main() {}")]
    #[case::empty("a.rs", "")]
    fn given_text_nobody_can_color_when_coloring_then_it_stays_plain(#[case] path: &str, #[case] text: &str) {
        // Given
        let path = Path::new(path);

        // When
        let inks = inks(text, path, true);

        // Then
        assert_eq!(inks, []);
    }

    #[test]
    fn given_colors_and_marks_that_overlap_when_drawing_then_each_part_has_both() {
        // Given
        let inks = [Ink { start: 0, end: 12, color: black() }, Ink { start: 12, end: 15, color: white() }];

        // When
        let drawn = draw("ab cd ef", 10, &inks, std::slice::from_ref(&(1..4)), white());

        // Then
        let style = |color, background_color| HighlightStyle { color, background_color, ..HighlightStyle::default() };
        let expected = vec![
            (0..1, style(Some(black()), None)),
            (1..2, style(Some(black()), Some(white()))),
            (2..4, style(Some(white()), Some(white()))),
            (4..5, style(Some(white()), None)),
        ];
        assert_eq!(drawn, Drawn { text: "ab cd ef".into(), styles: expected });
    }

    #[rstest]
    #[case::tabs("\ta\tb", "    a   b")]
    #[case::order_of_letters("a\u{202e}b", "a<202e>b")]
    #[case::escape("\u{1b}[31m", "<1b>[31m")]
    #[case::other_scripts("caf\u{e9}", "caf\u{e9}")]
    fn given_letters_that_do_not_show_when_drawing_then_they_are_made_visible(
        #[case] line: &str,
        #[case] expected: &str,
    ) {
        // Given
        let marks = 0..line.len();

        // When
        let drawn = draw(line, 0, &[], std::slice::from_ref(&marks), white());

        // Then
        assert_eq!(drawn.text, expected);
        assert_eq!(drawn.styles.len(), 1);
        assert_eq!(drawn.styles[0].0, 0..expected.len());
    }

    #[test]
    fn given_endless_line_when_drawing_then_it_is_cut() {
        // Given
        let line = "x".repeat(1_000_000);

        // When
        let drawn = draw(&line, 0, &[], &[], white());

        // Then
        assert_eq!(drawn.text.chars().count(), MOST_LETTERS + 2);
    }
}
