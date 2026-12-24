//! Places in a text. The editor counts letters, and most servers count UTF-16 units.

use std::ffi::OsStr;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// How a server counts the letters of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Unit {
    #[default]
    Utf16,
    Letter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ToServer,
    ToEditor,
}

/// Changes every position in a message about this text.
pub fn convert(message: &mut Value, text: &str, unit: Unit, direction: Direction) {
    // Every letter is one unit then.
    if unit == Unit::Letter || text.is_ascii() {
        return;
    }
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1)).collect();
    walk(message, &|line, at| {
        let start = usize::try_from(line).ok().and_then(|line| starts.get(line))?;
        let line = text[*start..].split('\n').next().unwrap_or_default();
        Some(match direction {
            Direction::ToServer => line.chars().take(usize::try_from(at).ok()?).map(|c| c.len_utf16() as u64).sum(),
            Direction::ToEditor => {
                let mut units = 0;
                let is_before = |c: &char| {
                    units += c.len_utf16() as u64;
                    units <= at
                };
                line.chars().take_while(is_before).count() as u64
            }
        })
    });
}

fn walk(value: &mut Value, change: &impl Fn(u64, u64) -> Option<u64>) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| walk(item, change)),
        Value::Object(fields) => {
            let number = |name: &str| fields.get(name).and_then(Value::as_u64);
            if let (Some(line), Some(at)) = (number("line"), number("character"))
                && let Some(new) = change(line, at)
            {
                fields.insert("character".to_owned(), json!(new));
            }
            fields.values_mut().for_each(|field| walk(field, change));
        }
        _ => {}
    }
}

/// The part of the old text that was replaced, and the bytes of the new one that are there now.
pub fn difference(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let same = |pairs: &mut dyn Iterator<Item = (u8, u8)>| pairs.take_while(|(a, b)| a == b).count();
    let mut start = same(&mut old.bytes().zip(new.bytes()));
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let mut end =
        same(&mut old.as_bytes()[start..].iter().copied().rev().zip(new.as_bytes()[start..].iter().copied().rev()));
    while !old.is_char_boundary(old.len() - end) || !new.is_char_boundary(new.len() - end) {
        end -= 1;
    }
    (start..old.len() - end, start..new.len() - end)
}

/// The place of a byte, as the server counts.
pub fn position(text: &str, at: usize, unit: Unit) -> Value {
    let before = &text[..at];
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    let line = before.bytes().filter(|byte| *byte == b'\n').count();
    let character = match unit {
        Unit::Utf16 => before[start..].encode_utf16().count(),
        Unit::Letter => before[start..].chars().count(),
    };
    json!({"line": line, "character": character})
}

/// The address of an absolute path.
pub fn uri_of(path: &Path) -> String {
    let mut uri = "file://".to_owned();
    for byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(byte) {
            uri.push(char::from(*byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// The path of an address. None when it is not a file of this computer.
pub fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    let mut bytes = Vec::with_capacity(path.len());
    let mut left = path.as_bytes();
    while let [first, after @ ..] = left {
        left = after;
        if *first == b'%' {
            let code = std::str::from_utf8(after.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(code, 16).ok()?);
            left = &after[2..];
        } else {
            bytes.push(*first);
        }
    }
    let path = PathBuf::from(OsStr::from_bytes(&bytes));
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const TEXT: &str = "a\u{1f40b}b\n\u{ac00}\u{1f40b}c\n";

    #[rstest]
    #[case::start(0, 0, 0)]
    #[case::after_a_wide_letter(0, 2, 3)]
    #[case::second_line(1, 2, 3)]
    fn given_wide_letters_when_converting_a_place_then_both_ways_agree(
        #[case] line: u64,
        #[case] letters: u64,
        #[case] units: u64,
    ) {
        // Given
        let place = |at: u64| json!({"range": [{"line": line, "character": at}]});

        // When
        let (mut to_server, mut to_editor) = (place(letters), place(units));
        convert(&mut to_server, TEXT, Unit::Utf16, Direction::ToServer);
        convert(&mut to_editor, TEXT, Unit::Utf16, Direction::ToEditor);

        // Then
        assert_eq!((to_server, to_editor), (place(units), place(letters)));
    }

    #[test]
    fn given_line_that_is_not_there_when_converting_then_the_place_stays() {
        // Given
        let mut place = json!({"line": 9, "character": 4});

        // When
        convert(&mut place, TEXT, Unit::Utf16, Direction::ToEditor);

        // Then
        assert_eq!(place, json!({"line": 9, "character": 4}));
    }

    #[rstest]
    #[case::typed("ab", "axb", 1..1, 1..2)]
    #[case::same_letters_again("aa", "aaa", 2..2, 2..3)]
    #[case::other_letter_with_the_same_first_bytes("\u{ac00}", "\u{ac01}", 0..3, 0..3)]
    #[case::same("ab", "ab", 2..2, 2..2)]
    #[case::emptied("ab", "", 0..2, 0..0)]
    fn given_two_texts_when_comparing_then_only_whole_letters_are_replaced(
        #[case] old: &str,
        #[case] new: &str,
        #[case] gone: Range<usize>,
        #[case] here: Range<usize>,
    ) {
        // Given
        let expected = (gone, here);

        // When
        let found = difference(old, new);

        // Then
        assert_eq!(found, expected);
    }

    #[test]
    fn given_byte_when_asking_for_its_place_then_units_count() {
        // Given
        let at = TEXT.find('c').unwrap();

        // When
        let places = [Unit::Utf16, Unit::Letter].map(|unit| position(TEXT, at, unit));

        // Then
        assert_eq!(places, [json!({"line": 1, "character": 3}), json!({"line": 1, "character": 2})]);
    }

    #[test]
    fn given_path_with_strange_letters_when_making_an_address_then_it_leads_back() {
        // Given
        let path = Path::new("/code/caf\u{e9} #1/[id]%.ts");

        // When
        let uri = uri_of(path);

        // Then
        assert_eq!(uri, "file:///code/caf%C3%A9%20%231/%5Bid%5D%25.ts");
        assert_eq!(path_of(&uri).as_deref(), Some(path));
    }

    #[rstest]
    #[case::web("https://example.invalid/a")]
    #[case::other_computer("file://server/a")]
    #[case::cut_off("file:///a%2")]
    fn given_address_of_no_file_here_when_reading_it_then_there_is_no_path(#[case] uri: &str) {
        // Given
        let uri = uri.to_owned();

        // When
        let path = path_of(&uri);

        // Then
        assert_eq!(path, None);
    }
}
