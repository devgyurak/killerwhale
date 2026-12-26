//! Colors of source code, and how a line of it is drawn.

use std::fmt::Write;
use std::ops::Range;
use std::path::Path;

use gpui::{HighlightStyle, Hsla};
use gpui_component::Rope;
use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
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

/// Name of the language of a file, if there are colors for it.
pub fn language(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?;
    Some(match (name, path.extension().and_then(|extension| extension.to_str()).unwrap_or(name)) {
        ("Cargo.lock" | "uv.lock" | "poetry.lock", _) => "toml",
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
