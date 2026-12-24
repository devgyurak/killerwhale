//! Removes the questions programs ask their terminal from output that is shown in another terminal.
//!
//! The daemon's terminal has already answered them. If the terminal around `kw terminal attach` answered as well, the
//! program would take the second answer for typing.
//!
//! Everything else is passed on, also when a program copies to the clipboard (OSC 52): the user looks at this terminal, and
//! it decides about that as it does for programs that run in it directly. Orca allows it by default, too.

/// Longest question. Longer sequences are pictures or clipboard contents.
const LONGEST: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Text,
    Escape,
    Csi,
    /// OSC, DCS or APC, which end with `ESC \`. OSC may also end with BEL.
    Command,
    /// Rest of a command that is too long to be a question.
    Rest,
}

/// Keeps its place between calls, because output is cut anywhere.
#[derive(Debug)]
pub struct WithoutQueries {
    state: State,
    /// The sequence being read, not passed on yet.
    held: Vec<u8>,
    escape: bool,
}

impl Default for WithoutQueries {
    fn default() -> Self {
        Self { state: State::Text, held: Vec::new(), escape: false }
    }
}

fn is_number(text: &[u8]) -> bool {
    text.iter().all(|byte| byte.is_ascii_digit() || *byte == b';')
}

fn is_question(sequence: &[u8]) -> bool {
    match sequence {
        [0x1b, b'[', middle @ .., last] => match last {
            // `?6c` and `>4n` set something, and `*x` or `$x` draw.
            b'c' => is_number(middle.strip_prefix(b">").or_else(|| middle.strip_prefix(b"=")).unwrap_or(middle)),
            b'n' => is_number(middle.strip_prefix(b"?").unwrap_or(middle)),
            b'x' => is_number(middle),
            b'p' => middle.ends_with(b"$"),
            b'q' => middle.starts_with(b">"),
            b'u' => middle.starts_with(b"?"),
            // Window sizes and titles. Other numbers move the window.
            b't' => {
                let number = middle.split(|byte| *byte == b';').next().unwrap_or_default();
                matches!(number, b"11" | b"13" | b"14" | b"15" | b"16" | b"18" | b"19" | b"20" | b"21")
            }
            _ => false,
        },
        // Titles may be anything.
        [0x1b, b']', b'0' | b'1' | b'2', b';', ..] => false,
        [0x1b, b']', body @ ..] => body.split(|byte| matches!(byte, b';' | 0x07 | 0x1b)).any(|part| part == b"?"),
        [0x1b, b'P', body @ ..] => body.starts_with(b"$q") || body.starts_with(b"+q"),
        [0x1b, b'_', b'G', body @ ..] => body.split(|byte| matches!(byte, b',' | b';')).any(|part| part == b"a=q"),
        _ => false,
    }
}

impl WithoutQueries {
    /// Output to show for the next piece of output.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut shown = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            self.take(byte, &mut shown);
        }
        shown
    }

    fn pass(&mut self, next: State, shown: &mut Vec<u8>) {
        shown.append(&mut self.held);
        self.state = next;
    }

    fn end(&mut self, shown: &mut Vec<u8>) {
        if is_question(&self.held) {
            self.held.clear();
        }
        self.pass(State::Text, shown);
    }

    fn take(&mut self, byte: u8, shown: &mut Vec<u8>) {
        let after_escape = std::mem::replace(&mut self.escape, byte == 0x1b);
        match (self.state, byte) {
            // ENQ
            (State::Text, 0x05) => {}
            (State::Text, 0x1b) => {
                self.held.push(byte);
                self.state = State::Escape;
            }
            (State::Text, _) => shown.push(byte),
            (State::Escape, b'[') => {
                self.held.push(byte);
                self.state = State::Csi;
            }
            (State::Escape, b']' | b'P' | b'_') => {
                self.held.push(byte);
                self.state = State::Command;
            }
            (State::Escape | State::Csi, 0x1b) => {
                self.pass(State::Escape, shown);
                self.held.push(byte);
            }
            (State::Escape, _) => {
                self.held.push(byte);
                self.pass(State::Text, shown);
            }
            // Terminals act on these at once and go on with the sequence.
            (State::Csi, 0x00..=0x17 | 0x19 | 0x1c..=0x1f) => shown.push(byte),
            (State::Csi, _) => {
                self.held.push(byte);
                match byte {
                    0x40..=0x7e => self.end(shown),
                    // Damaged. The terminal decides what to make of it.
                    _ if !matches!(byte, 0x20..=0x3f) || self.held.len() > LONGEST => self.pass(State::Text, shown),
                    _ => {}
                }
            }
            (State::Command, _) => {
                self.held.push(byte);
                let over = (after_escape && byte == b'\\') || (byte == 0x07 && self.held.get(1) == Some(&b']'));
                if over || matches!(byte, 0x18 | 0x1a) {
                    self.end(shown);
                } else if self.held.len() > LONGEST {
                    self.pass(State::Rest, shown);
                }
            }
            (State::Rest, _) => {
                shown.push(byte);
                if (after_escape && byte == b'\\') || matches!(byte, 0x07 | 0x18 | 0x1a) {
                    self.state = State::Text;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::cursor(b"a\x1b[6nb", b"ab")]
    #[case::attributes(b"a\x1b[cb\x1b[>0cc", b"abc")]
    #[case::keyboard(b"\x1b[?ua\x1b[>1ub", b"a\x1b[>1ub")]
    #[case::mode(b"\x1b[?2026$pa\x1b[!pb", b"a\x1b[!pb")]
    #[case::size(b"\x1b[14ta\x1b[8;24;80tb", b"a\x1b[8;24;80tb")]
    #[case::version(b"\x1b[>qa\x1b[2 qb", b"a\x1b[2 qb")]
    #[case::color(b"\x1b]11;?\x07a\x1b]4;1;?\x1b\\b\x1b]11;#fff\x07c", b"ab\x1b]11;#fff\x07c")]
    #[case::title(b"\x1b]2;what?\x07a", b"\x1b]2;what?\x07a")]
    #[case::setting(b"\x1bP$qm\x1b\\a\x1bPq#0\x1b\\b", b"a\x1bPq#0\x1b\\b")]
    #[case::picture(b"\x1b_Gi=1,a=q;AAAA\x1b\\a\x1b_Ga=T;AAAA\x1b\\b", b"a\x1b_Ga=T;AAAA\x1b\\b")]
    #[case::looks_like_one(b"\x1b[?6ca\x1b[>4nb\x1b[2*xc\x1b]2;?\x07", b"\x1b[?6ca\x1b[>4nb\x1b[2*xc\x1b]2;?\x07")]
    #[case::newline_inside(b"a\x1b[6\nnb", b"a\nb")]
    #[case::interrupted(b"\x1b[3\x1b[6na\x1b7b", b"\x1b[3a\x1b7b")]
    #[case::clipboard(b"\x1b]52;c;?\x07a\x1b]52;c;aGk=\x07b", b"a\x1b]52;c;aGk=\x07b")]
    #[case::text("é\u{1b}[31m한".as_bytes(), "é\u{1b}[31m한".as_bytes())]
    fn given_output_when_filtering_then_only_questions_are_gone(#[case] output: &[u8], #[case] expected: &[u8]) {
        // Given
        let (mut whole, mut pieces) = (WithoutQueries::default(), WithoutQueries::default());

        // When
        let at_once = whole.feed(output);
        let byte_by_byte: Vec<u8> = output.iter().flat_map(|byte| pieces.feed(&[*byte])).collect();

        // Then
        assert_eq!(at_once.escape_ascii().to_string(), expected.escape_ascii().to_string());
        assert_eq!(byte_by_byte, at_once);
    }

    #[test]
    fn given_long_picture_when_filtering_then_it_is_passed_on_and_questions_after_it_are_not() {
        // Given
        let picture = [b"\x1b_Ga=T;".as_slice(), &[b'A'; 5000], b"\x1b\\"].concat();

        // When
        let shown = WithoutQueries::default().feed(&[&picture, b"\x1b[6nend".as_slice()].concat());

        // Then
        assert_eq!(shown, [&picture, b"end".as_slice()].concat());
    }
}
