//! Files as the editor sees them: text with one kind of line break, and what it takes to write the same bytes again.

use serde::{Deserialize, Serialize};

use crate::source_control::stamp;

/// Larger files are not opened. The editor keeps all of the text, its colours and its history in memory.
pub const LARGEST_FILE: u64 = 10 * 1024 * 1024;
/// Where a zero byte tells that a file is not text.
const PROBE: usize = 8192;
const BOM: &str = "\u{feff}";

/// How a file is written, apart from its text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Form {
    pub bom: bool,
    pub crlf: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    /// Lines end with `\n`, whatever the file has.
    pub text: String,
    pub form: Form,
    /// Of the bytes it was read from. Tells whether somebody else has written the file since.
    pub stamp: u64,
    /// Some bytes are no UTF-8 and are shown as `\u{fffd}`. Writing it would lose them, so it can only be read.
    pub is_lossy: bool,
}

impl Document {
    /// None when it is not text.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        if bytes[..bytes.len().min(PROBE)].contains(&0) {
            return None;
        }
        let text = String::from_utf8_lossy(bytes);
        let is_lossy = matches!(text, std::borrow::Cow::Owned(_));
        let body = text.strip_prefix(BOM);
        let bom = body.is_some();
        let body = body.unwrap_or(&text);
        let (all, long) = (body.matches('\n').count(), body.matches("\r\n").count());
        // One break wins in a file with both. The others change with the first edit that is saved.
        let form = Form { bom, crlf: long * 2 > all };
        let text = if long > 0 { body.replace("\r\n", "\n") } else { body.to_owned() };
        Some(Self { text, form, stamp: stamp(bytes), is_lossy })
    }
}

impl Form {
    /// The bytes of a file with this text.
    pub fn write(self, text: &str) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(text.len() + 3);
        if self.bom {
            bytes.extend_from_slice(BOM.as_bytes());
        }
        if self.crlf {
            // Text that was pasted may have its own.
            bytes.extend_from_slice(text.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes());
        } else {
            bytes.extend_from_slice(text.as_bytes());
        }
        bytes
    }
}

/// What a step to the right is in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Indent {
    pub width: usize,
    pub has_tabs: bool,
}

/// Lines that are looked at to find out how a file is indented.
const LINES_TO_SEE: usize = 2000;
const WIDEST_INDENT: usize = 8;

impl Indent {
    /// The way the lines of this text are indented. None when no line tells.
    pub fn of(text: &str) -> Option<Self> {
        let (mut tabs, mut spaces, mut last) = (0, 0, 0);
        let mut steps = [0_u32; WIDEST_INDENT + 1];
        for line in text.lines().take(LINES_TO_SEE).filter(|line| !line.trim().is_empty()) {
            if line.starts_with('\t') {
                tabs += 1;
                continue;
            }
            let width = line.len() - line.trim_start_matches(' ').len();
            // One space more is the star of a comment.
            if width > last + 1 && width - last <= WIDEST_INDENT {
                steps[width - last] += 1;
            }
            spaces += usize::from(width > 1);
            last = width;
        }
        if tabs > spaces {
            return Some(Self { width: 4, has_tabs: true });
        }
        // The smaller one of two that are as frequent: the wider is often two steps at once.
        let (width, count) = steps.iter().enumerate().rev().max_by_key(|(_, count)| **count)?;
        (*count > 0).then_some(Self { width, has_tabs: false })
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::plain(b"a\nb\n", "a\nb\n", Form { bom: false, crlf: false })]
    #[case::windows(b"a\r\nb\r\n", "a\nb\n", Form { bom: false, crlf: true })]
    #[case::marked(b"\xef\xbb\xbfa\n", "a\n", Form { bom: true, crlf: false })]
    #[case::only_a_mark(b"\xef\xbb\xbf", "", Form { bom: true, crlf: false })]
    #[case::empty(b"", "", Form::default())]
    #[case::lone_return(b"a\rb\n", "a\rb\n", Form::default())]
    fn given_text_file_when_reading_and_writing_it_then_not_one_byte_differs(
        #[case] bytes: &[u8],
        #[case] text: &str,
        #[case] form: Form,
    ) {
        // Given
        let document = Document::read(bytes).unwrap();

        // When
        let written = document.form.write(&document.text);

        // Then
        assert_eq!((document.text.as_str(), document.form, document.is_lossy), (text, form, false));
        assert_eq!(written, bytes);
    }

    #[rstest]
    #[case::two("a:\n  b:\n    c\n  d:\n    e\n", Some((2, false)))]
    #[case::four("fn a() {\n    b();\n}\n\nfn c() {\n    d(\n        e,\n    );\n}\n", Some((4, false)))]
    #[case::tabs("func a() {\n\tb()\n}\n", Some((4, true)))]
    #[case::comment("/**\n * text\n */\nif (a) {\n  b();\n}\n", Some((2, false)))]
    #[case::flat("a\nb\n", None)]
    fn given_text_when_asking_for_its_indentation_then_the_usual_step_is_found(
        #[case] text: &str,
        #[case] expected: Option<(usize, bool)>,
    ) {
        // Given
        let expected = expected.map(|(width, has_tabs)| Indent { width, has_tabs });

        // When
        let indent = Indent::of(text);

        // Then
        assert_eq!(indent, expected);
    }

    #[rstest]
    #[case::mostly_long(b"a\r\nb\r\nc\n", true)]
    #[case::as_many(b"a\r\nb\n", false)]
    fn given_both_line_breaks_when_reading_then_the_usual_one_wins(#[case] bytes: &[u8], #[case] crlf: bool) {
        // Given
        let expected = Form { bom: false, crlf };

        // When
        let document = Document::read(bytes).unwrap();

        // Then
        assert_eq!(document.form, expected);
        assert!(!document.text.contains('\r'));
    }

    #[test]
    fn given_bytes_that_are_no_text_when_reading_then_nothing_pretends_to_be_the_file() {
        // Given
        let (latin, program) = (b"caf\xe9\n", b"\x7fELF\0\0");

        // When
        let (latin, program) = (Document::read(latin).unwrap(), Document::read(program));

        // Then
        assert!(latin.is_lossy);
        assert_eq!(latin.text, "caf\u{fffd}\n");
        assert_eq!(program, None);
    }

    #[test]
    fn given_pasted_windows_text_when_writing_a_windows_file_then_breaks_are_not_doubled() {
        // Given
        let form = Form { bom: false, crlf: true };

        // When
        let written = form.write("a\r\nb\n");

        // Then
        assert_eq!(written, b"a\r\nb\r\n");
    }
}
