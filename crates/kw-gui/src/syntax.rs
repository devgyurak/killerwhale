//! Colors of source code, and how a line of it is drawn.

use std::fmt::Write;
use std::ops::Range;
use std::path::Path;
use std::sync::Once;

use gpui::{HighlightStyle, Hsla};
use gpui_component::Rope;
use gpui_component::highlighter::{HighlightTheme, LanguageRegistry, SyntaxHighlighter};
use kw_core::text::Indent;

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

/// Other names that languages go by in Markdown, which the library does not know.
const MORE_NAMES: &[(&str, &str)] = &[("gql", "graphql"), ("patch", "diff")];

/// Words of Protocol Buffers without a color.
const MORE_OF_PROTO: &str = r#"
["optional" "required" "map" "stream" "extend" "extensions" "weak" "public" "max"] @keyword
["\"proto2\"" "\"proto3\""] @string"#;

/// Colors that the library leaves out or gets wrong. Of two rules for the same part, the first one counts.
fn corrected(language: &str, colors: &str) -> String {
    match language {
        // It has none at all.
        "graphql" => include_str!("../assets/colors/graphql.scm").into(),
        "proto" => format!("{colors}\n{MORE_OF_PROTO}\n"),
        // Conditions only other editors know, so that they always hold: every argument would look like a constant, and a
        // remark at the beginning like a word of the language.
        "cmake" => colors
            .replace(r#"#lua-match? @constant "^[%u@][%u%d_]+$""#, r#"#match? @constant "^[A-Z@][A-Z0-9_]+$""#)
            .replace(r##"#lua-match? @keyword.directive "^#!/""##, r##"#match? @keyword.directive "^#!/""##),
        // Nearer to red than the color of keywords.
        "diff" => colors.replace("[(deletion) (old_file)] @keyword", "[(deletion) (old_file)] @constant"),
        _ => colors.into(),
    }
}

/// Makes the library ready. Before that, GraphQL has no colors.
pub fn prepare() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let known = LanguageRegistry::singleton();
        for name in ["graphql", "lua", "proto", "cmake", "diff", "svelte"] {
            if let Some(mut language) = known.language(name) {
                language.highlights = corrected(name, &language.highlights).into();
                // In Lua they take the color of every function away. The others have none.
                language.locals = "".into();
                // Read as one text, `total` before `() => …` in the next braces would look like a function.
                let (apart, joined) = (
                    "((svelte_raw_text) @injection.content\n (#set! injection.language \"typescript\")",
                    "\n (#set! injection.combined)",
                );
                language.injections = language.injections.replace(&format!("{apart}{joined}"), apart).into();
                known.register(name, &language);
            }
        }
        for (more, name) in MORE_NAMES {
            if let Some(language) = known.language(name) {
                known.register(more, &language);
            }
        }
    });
}

/// Name of the language of a file, if there are colors for it.
pub fn language(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    Some(match (name, path.extension().and_then(|extension| extension.to_str()).unwrap_or(name)) {
        ("Cargo.lock" | "uv.lock" | "poetry.lock", _) => "toml",
        ("CMakeLists.txt", _) | (_, "cmake") => "cmake",
        ("Makefile" | "makefile" | "GNUmakefile", _) | (_, "mk") => "make",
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
        (_, "css" | "scss") => "css",
        (_, "json" | "jsonc") => "json",
        (_, "toml") => "toml",
        (_, "yaml" | "yml") => "yaml",
        (_, "md" | "markdown") => "markdown",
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

/// Colors of a whole text, in order. Takes long for long texts.
pub fn inks(text: &str, path: &Path, is_dark: bool) -> Vec<Ink> {
    let Some(language) = language(path).filter(|_| !text.is_empty() && text.len() <= MOST_BYTES) else {
        return Vec::new();
    };
    prepare();
    let mut highlighter = SyntaxHighlighter::new(language);
    highlighter.update(None, &Rope::from(text), None);
    let theme = if is_dark { HighlightTheme::default_dark() } else { HighlightTheme::default_light() };
    let mut inks: Vec<Ink> = Vec::new();
    for (range, style) in highlighter.styles(&(0..text.len()), &*theme) {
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
    #[case::svelte("App.svelte", "<script lang=\"ts\">\n  const total = \"one\";\n</script>\n{#if total}<p>{total}</p>{/if}\n<style>\n  p { color: red; }\n</style>\n", &["const", "\"one\"", "if", "p>", "color"])]
    #[case::astro("a.astro", "---\nconst total = \"one\";\n---\n<p class=\"x\">{total}</p>\n<style>\n  p { color: red; }\n</style>\n", &["const", "\"one\"", "p class", "class", "color"])]
    #[case::graphql("a.graphql", "# one\ntype User implements Node {\n  id: ID! @key(name: \"x\")\n}\nquery Find($id: ID) { user(id: $id) { name } }\n", &["# one", "type", "User", "id", "@key", "\"x\"", "query", "Find", "$id", "user("])]
    #[case::protocol_buffers("a.proto", "syntax = \"proto3\";\nmessage User {\n  optional string name = 1;\n  map<string, int32> all = 2;\n}\nservice Users { rpc All(stream User) returns (User); }\n", &["syntax", "\"proto3\"", "message", "User", "optional", "string", "1", "map", "stream"])]
    #[case::cmake("CMakeLists.txt", "# one\nif(WIN32)\n  set(NAME \"x\")\nendif()\n", &["# one", "if", "set", "\"x\"", "endif"])]
    #[case::lua("a.lua", "-- one\nlocal function run(a) return \"x\" end\n", &["-- one", "local", "run", "\"x\"", "end"])]
    #[case::diff("a.patch", "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n", &["--- a", "+++ b", "@@", "-old", "+new"])]
    fn given_file_of_a_language_when_coloring_then_its_parts_have_colors(
        #[case] path: &str,
        #[case] text: &str,
        #[case] parts: &[&str],
    ) {
        // Given
        let path = Path::new(path);

        // When
        let inks = inks(text, path, true);

        // Then
        let has_color = |part: &&&str| {
            let at = u32::try_from(text.find(**part).unwrap()).unwrap();
            inks.iter().any(|ink| (ink.start..ink.end).contains(&at))
        };
        let plain: Vec<_> = parts.iter().filter(|part| !has_color(part)).collect();
        assert!(plain.is_empty(), "without a color: {plain:?}");
    }

    #[rstest]
    #[case::cmake("CMakeLists.txt", "add_executable(app main.cpp)\n", "main.cpp")]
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
    #[case::graphql("gql")]
    #[case::diff("patch")]
    #[case::protocol_buffers("protobuf")]
    #[case::svelte("svelte")]
    fn given_name_in_markdown_when_looking_for_its_language_then_it_has_colors(#[case] name: &str) {
        // Given
        prepare();

        // When
        let language = LanguageRegistry::singleton().language(name);

        // Then
        assert!(language.is_some_and(|language| language.has_grammar() && !language.highlights.is_empty()));
    }

    #[rstest]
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
