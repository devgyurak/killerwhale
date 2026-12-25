//! Addresses and files in the text of a terminal.

use std::ops::Range;
use std::path::PathBuf;

/// Schemes that a browser or a mail program opens. A program decides what a link says, so nothing else is handed over.
const MAIL: &str = "mailto:";
const SCHEMES: [&str; 3] = ["https://", "http://", MAIL];
/// They end a sentence more often than an address.
const TRAILING: [char; 7] = ['.', ',', ';', ':', '!', '?', '\''];
const LONGEST_ENDING: usize = 8;
/// A name in the DNS has at most 253 letters. There may be a port behind it.
const LONGEST_HOST: usize = 260;
/// Letters of a path that are shown before it is followed.
const LONGEST_SHOWN: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Web(String),
    /// A file as the program has written it, with the line and column it named. Whether it is there is not known.
    File {
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
    },
}

impl Target {
    /// What a program has marked as a link.
    pub fn read(address: &str) -> Option<Self> {
        if let Some(rest) = address.strip_prefix("file://") {
            // A host may stand before the path. Files of other computers are not there, which shows when they are looked
            // for.
            let path = &rest[rest.find('/')?..];
            let path = decoded(path.split(['#', '?']).next().unwrap_or(path));
            let is_clear = !path.contains(is_hidden);
            return is_clear.then(|| Self::File { path: path.into(), line: None, column: None });
        }
        let lower = address.to_ascii_lowercase();
        let is_known = SCHEMES.iter().any(|scheme| lower.starts_with(scheme) && address.len() > scheme.len());
        // Letters of other alphabets can look like those of a well-known host, and so can a name of a user before the
        // host. The real name of a host has neither.
        let is_in_host = |letter: char| letter.is_ascii_alphanumeric() || "-._:[]".contains(letter);
        let is_clear = !address.contains(|letter: char| letter.is_whitespace() || is_hidden(letter));
        if !is_known || !is_clear {
            return None;
        }
        let whom = &address[whom(address)];
        // Browsers look for the host behind further slashes when there is none.
        let is_host = !whom.is_empty() && whom.chars().all(is_in_host);
        let is_shown = whom.len() <= LONGEST_HOST && (is_host || lower.starts_with(MAIL));
        is_shown.then(|| Self::Web(address.to_owned()))
    }

    /// For the user, before they follow it: always with the whole host, and with the end of a path.
    pub fn describe(&self) -> String {
        match self {
            Self::Web(address) => {
                let (host, path) = address.split_at(whom(address).end);
                let cut = path.char_indices().nth(LONGEST_SHOWN);
                cut.map_or_else(|| address.clone(), |(at, _)| format!("{host}{}\u{2026}", &path[..at]))
            }
            Self::File { path, line, .. } => {
                let path = path.display().to_string();
                let cut = path.char_indices().rev().nth(LONGEST_SHOWN);
                let path = cut.map_or_else(|| path.clone(), |(at, _)| format!("\u{2026}{}", &path[at..]));
                line.map_or_else(|| path.clone(), |line| format!("{path}:{line}"))
            }
        }
    }
}

/// The host in an address of the web, or all of a mail, because `?bcc=` names somebody, too.
fn whom(address: &str) -> Range<usize> {
    let is_mail = address.get(..MAIL.len()).is_some_and(|scheme| scheme.eq_ignore_ascii_case(MAIL));
    let (begin, ends): (_, &[char]) =
        if is_mail { (MAIL.len(), &[]) } else { (address.find("://").map_or(0, |at| at + 3), &['/', '?', '#']) };
    begin..address[begin..].find(ends).map_or(address.len(), |end| begin + end)
}

/// Does not show, or changes how the letters around it do, so that a target reads as another one.
fn is_hidden(letter: char) -> bool {
    letter.is_control()
        || matches!(letter, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}')
        || matches!(letter, '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}')
        || matches!(letter, '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// `%20` and the like are bytes of the name.
fn decoded(path: &str) -> String {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((first, others)) = rest.split_first() {
        let digits = others.get(..2).and_then(|digits| std::str::from_utf8(digits).ok());
        let byte = digits.filter(|_| *first == b'%').and_then(|digits| u8::from_str_radix(digits, 16).ok());
        bytes.push(byte.unwrap_or(*first));
        rest = if byte.is_some() { &others[2..] } else { others };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The link that `at` is a part of, and where it is in the text.
pub fn find(text: &[char], at: usize) -> Option<(Range<usize>, Target)> {
    address(text, at).or_else(|| file(text, at))
}

/// Letters of other alphabets end an address: Korean puts particles right behind it.
fn is_in_address(letter: char) -> bool {
    letter.is_ascii_graphic() && !matches!(letter, '<' | '>' | '"' | '`' | '{' | '}' | '|' | '\\' | '^')
}

fn address(text: &[char], at: usize) -> Option<(Range<usize>, Target)> {
    let starts_with = |start: usize, scheme: &str| {
        let letters = text.get(start..start + scheme.len());
        letters.is_some_and(|letters| letters.iter().zip(scheme.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b)))
    };
    let begin =
        at - text.get(..=at)?.iter().rev().take_while(|letter| is_in_address(**letter)).count().checked_sub(1)?;
    let is_start = |start: &usize| {
        let is_word = *start > begin && text[start - 1].is_ascii_alphanumeric();
        !is_word && SCHEMES.iter().any(|scheme| starts_with(*start, scheme))
    };
    let start = (begin..=at).rev().find(is_start)?;
    let length = text[start..].iter().take_while(|letter| is_in_address(**letter)).count();
    let end = start + trimmed(&text[start..start + length]);
    if at >= end {
        return None;
    }
    let address: String = text[start..end].iter().collect();
    Some((start..end, Target::read(&address)?))
}

/// How much of it is the address, without what belongs to the sentence around it.
fn trimmed(address: &[char]) -> usize {
    let count = |part: &[char], wanted: char| part.iter().filter(|letter| **letter == wanted).count();
    let mut end = address.len();
    while let Some(last) = address[..end].last() {
        let opening = match last {
            ')' => '(',
            ']' => '[',
            last if TRAILING.contains(last) => {
                end -= 1;
                continue;
            }
            _ => break,
        };
        if count(&address[..end], *last) <= count(&address[..end], opening) {
            break;
        }
        end -= 1;
    }
    end
}

fn is_in_path(letter: char) -> bool {
    !letter.is_whitespace()
        && !letter.is_control()
        && !matches!(
            letter,
            '"' | '\'' | '`' | '<' | '>' | '|' | '*' | '?' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '='
        )
}

fn file(text: &[char], at: usize) -> Option<(Range<usize>, Target)> {
    let before = text.get(..=at)?.iter().rev().take_while(|letter| is_in_path(**letter)).count();
    let start = at + 1 - Some(before).filter(|before| *before > 0)?;
    let length = text[start..].iter().take_while(|letter| is_in_path(**letter)).count();
    // Parts between colons: `src/main.rs:12:5: error`.
    let mut begin = start;
    let part = |letters: &[char]| {
        let part = begin..begin + letters.len();
        begin = part.end + 1;
        part
    };
    let parts: Vec<Range<usize>> = text[start..start + length].split(|letter| *letter == ':').map(part).collect();
    let number = |part: &Range<usize>| {
        let digits: String = text[part.clone()].iter().collect();
        digits.parse::<u32>().ok().filter(|number| *number > 0)
    };
    let mut own = parts.iter().position(|part| at <= part.end)?;
    // Whoever points at the line means the file before it.
    while own > 0 && number(&parts[own]).is_some() {
        own -= 1;
    }
    let name = parts[own].clone();
    let after = |index: usize| parts.get(index).and_then(|part| number(part).map(|number| (number, part.end)));
    let (mut line, mut column, mut end) = (after(own + 1), None, name.end);
    if let Some((_, line_end)) = line {
        end = line_end;
        column = after(own + 2);
        end = column.map_or(end, |(_, end)| end);
    } else if let Some((found, found_column, found_end)) = in_brackets(text, name.end) {
        (line, column, end) = (Some((found, found_end)), found_column.map(|column| (column, found_end)), found_end);
    }
    // A dot at the end belongs to the sentence.
    let dots =
        if end == name.end { text[name.clone()].iter().rev().take_while(|letter| **letter == '.').count() } else { 0 };
    let (name, end) = (name.start..name.end - dots, end - dots);
    let path: String = text[name.clone()].iter().collect();
    if at >= end || !is_path(&path) {
        return None;
    }
    let target =
        Target::File { path: path.into(), line: line.map(|(line, _)| line), column: column.map(|(column, _)| column) };
    Some((name.start..end, target))
}

/// `(12,5)` behind the name of a file, as compilers of Microsoft write it.
fn in_brackets(text: &[char], start: usize) -> Option<(u32, Option<u32>, usize)> {
    let rest = text.get(start..)?;
    let length = rest.iter().take(24).position(|letter| *letter == ')')?;
    let inside: String = rest.get(..length)?.iter().collect();
    let (line, column) = match inside.strip_prefix('(')?.split_once(',') {
        Some((line, column)) => (line, Some(column.trim().parse().ok()?)),
        None => (inside.strip_prefix('(')?, None),
    };
    Some((line.parse().ok()?, column, start + length + 1))
}

/// Words with a slash or an ending. Others are too often no file.
fn is_path(name: &str) -> bool {
    if name.starts_with("//") {
        return false;
    }
    let last = name.rsplit('/').next().unwrap_or(name);
    let has_ending = last.rsplit_once('.').is_some_and(|(before, ending)| {
        (!before.is_empty() || !ending.is_empty())
            && ending.len() <= LONGEST_ENDING
            && ending.starts_with(|first: char| first.is_ascii_alphabetic())
            && ending.chars().all(|letter| letter.is_ascii_alphanumeric())
    });
    has_ending || name.contains('/') && name.chars().any(char::is_alphanumeric)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn file_at(path: &str, line: Option<u32>, column: Option<u32>) -> Target {
        Target::File { path: path.into(), line, column }
    }

    /// The link that the first letter of `under` is a part of.
    fn found(text: &str, under: &str) -> Option<(String, Target)> {
        let letters: Vec<_> = text.chars().collect();
        let at = text[..text.find(under).unwrap()].chars().count();
        find(&letters, at).map(|(range, target)| (letters[range].iter().collect(), target))
    }

    #[rstest]
    #[case::alone("https://a.dev/x?y=1#z", "a.dev", "https://a.dev/x?y=1#z")]
    #[case::end_of_a_sentence("See https://a.dev/x.", "x", "https://a.dev/x")]
    #[case::in_brackets("(see https://a.dev/x_(y))", "a.dev", "https://a.dev/x_(y)")]
    #[case::markdown("[a](http://localhost:3000)", "3000", "http://localhost:3000")]
    #[case::korean_particle("https://a.dev\u{c5d0}\u{c11c}", "dev", "https://a.dev")]
    #[case::mail("mailto:me@a.dev", "me", "mailto:me@a.dev")]
    #[case::two_in_a_row("http://a.dev,http://b.dev", "b.dev", "http://b.dev")]
    fn given_text_with_an_address_when_pointing_at_it_then_all_of_it_and_no_more_is_the_link(
        #[case] text: &str,
        #[case] under: &str,
        #[case] expected: &str,
    ) {
        // Given

        // When
        let link = found(text, under);

        // Then
        assert_eq!(link, Some((expected.to_owned(), Target::Web(expected.to_owned()))));
    }

    #[rstest]
    #[case::rust("  --> src/main.rs:12:5", "main", "src/main.rs:12:5", file_at("src/main.rs", Some(12), Some(5)))]
    #[case::at_the_line("src/main.rs:12:5: error", "12", "src/main.rs:12:5", file_at("src/main.rs", Some(12), Some(5)))]
    #[case::grep("a/b.ts:7:const x", "b.ts", "a/b.ts:7", file_at("a/b.ts", Some(7), None))]
    #[case::typescript("app/x.ts(4,9): error", "app", "app/x.ts(4,9)", file_at("app/x.ts", Some(4), Some(9)))]
    #[case::quoted("File \"/tmp/a b.py\", line 3", "/tmp", "/tmp/a", file_at("/tmp/a", None, None))]
    #[case::name_only("edit Cargo.toml.", "Cargo", "Cargo.toml", file_at("Cargo.toml", None, None))]
    #[case::home("~/notes/x", "notes", "~/notes/x", file_at("~/notes/x", None, None))]
    #[case::korean_name(
        "\u{bb38}\u{c11c}/\u{ac00}.md",
        "\u{ac00}",
        "\u{bb38}\u{c11c}/\u{ac00}.md",
        file_at("\u{bb38}\u{c11c}/\u{ac00}.md", None, None)
    )]
    fn given_text_with_a_file_when_pointing_at_it_then_its_place_is_known(
        #[case] text: &str,
        #[case] under: &str,
        #[case] expected: &str,
        #[case] target: Target,
    ) {
        // Given

        // When
        let link = found(text, under);

        // Then
        assert_eq!(link, Some((expected.to_owned(), target)));
    }

    #[rstest]
    #[case::word("hello world", "world")]
    #[case::time("at 12:30:15 today", "30")]
    #[case::number("version 1.25", "25")]
    #[case::comment("// nothing", "//")]
    #[case::space("a.rs b.rs", " ")]
    #[case::other_scheme("javascript:alert", "alert")]
    #[case::behind_the_address("https://a.dev.", ".\n")]
    fn given_other_text_when_pointing_at_it_then_there_is_no_link(#[case] text: &str, #[case] under: &str) {
        // Given
        let text = format!("{text}\n");

        // When
        let link = found(&text, under);

        // Then
        assert_eq!(link, None);
    }

    #[test]
    fn given_long_links_when_showing_them_then_the_whole_host_and_the_end_of_a_file_are_there() {
        // Given
        let host = format!("https://good.example.{}.evil.example", "a".repeat(200));
        let too_long = format!("https://{}.example/", "a".repeat(300));
        let no_host = format!("https:///good.example.{}.evil.example/", "a".repeat(200));
        let mail = format!("mailto:a/{}@good.example,b@evil.example", "a".repeat(200));

        // When
        let web = Target::read(&format!("{host}/{}", "b".repeat(300))).unwrap().describe();
        let file = file_at(&format!("/{}/end.rs", "c".repeat(300)), Some(7), None).describe();

        // Then
        assert_eq!(web, format!("{host}/{}\u{2026}", "b".repeat(159)));
        assert!(file.starts_with("\u{2026}ccc") && file.ends_with("/end.rs:7") && file.len() < 180, "{file}");
        assert_eq!((Target::read(&too_long), Target::read(&no_host)), (None, None));
        assert_eq!(Target::read(&mail).unwrap().describe(), mail);
        assert_eq!(Target::read(&mail.replace(',', &",c".repeat(50))), None);
        assert_eq!(
            Target::read(&format!("mailto:a@good.example?subject={}&bcc=b@evil.example", "a".repeat(300))),
            None
        );
    }

    #[rstest]
    #[case::web("https://a.dev", Some(Target::Web("https://a.dev".into())))]
    #[case::file("file://host/tmp/a%20b.rs", Some(file_at("/tmp/a b.rs", None, None)))]
    #[case::other_application("ssh://a.dev", None)]
    #[case::script("javascript:alert(1)", None)]
    #[case::hidden_line_break("https://a.dev/\nx", None)]
    #[case::blank("https://a.dev/ x", None)]
    #[case::other_direction("https://a.dev/\u{202e}moc.live", None)]
    #[case::other_alphabet("https://a.dev/caf\u{e9}", Some(Target::Web("https://a.dev/caf\u{e9}".into())))]
    #[case::host_that_looks_like_another("https://\u{430}.dev/x", None)]
    #[case::empty_letter("https://a.dev/a\u{3164}b", None)]
    #[case::user_that_looks_like_a_host("https://good.example@evil.example/x", None)]
    #[case::user_in_the_path("https://a.dev/@me?to=b@c", Some(Target::Web("https://a.dev/@me?to=b@c".into())))]
    #[case::other_way_to_end_a_host("https://evil.example\\.good.example/", None)]
    #[case::port("http://[::1]:8080/", Some(Target::Web("http://[::1]:8080/".into())))]
    #[case::mail("mailto:me@a.dev", Some(Target::Web("mailto:me@a.dev".into())))]
    #[case::files_of_others("ftp://a.dev/x", None)]
    #[case::file_with_a_line_break("file:///tmp/a%0Ab", None)]
    #[case::file_with_another_direction("file:///tmp/%E2%80%AEsr.a", None)]
    fn given_link_of_a_program_when_reading_it_then_only_harmless_kinds_can_be_opened(
        #[case] address: &str,
        #[case] expected: Option<Target>,
    ) {
        // Given

        // When
        let target = Target::read(address);

        // Then
        assert_eq!(target, expected);
    }
}
