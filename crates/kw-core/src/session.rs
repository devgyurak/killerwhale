//! Terminal sessions.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::id::{SessionId, WorkspaceId};
use crate::path::any_path;
use crate::project::Millis;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
}

impl GridSize {
    pub const DEFAULT: Self = Self { cols: 80, rows: 24 };
    const MAX: u16 = 2000;

    /// A zero or absurd size would make programs misbehave or exhaust memory.
    pub fn clamped(self) -> Self {
        Self { cols: self.cols.clamp(2, Self::MAX), rows: self.rows.clamp(1, Self::MAX) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum SessionState {
    Running,
    /// The program ended. `code` is None when a signal killed it.
    Exited {
        code: Option<i32>,
        at: Millis,
    },
    /// The daemon went away while it ran, so how it ended is not known.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    /// None when the folder belongs to no registered workspace.
    pub workspace: Option<WorkspaceId>,
    /// Where it was started.
    #[serde(with = "any_path")]
    pub start_dir: PathBuf,
    /// Last known folder of the shell. A restart begins here.
    #[serde(with = "any_path")]
    pub cwd: PathBuf,
    /// Program and arguments. Empty means the login shell.
    pub command: Vec<String>,
    /// Name given by the user. Wins over the title set by the program.
    pub name: Option<String>,
    pub title: String,
    pub size: GridSize,
    pub started_at: Millis,
    #[serde(flatten)]
    pub state: SessionState,
}

/// Text as a terminal program receives it when the user pastes it: line breaks do not submit it.
pub fn paste(text: &str) -> Vec<u8> {
    // Without control characters nothing in the text can end the paste early and be taken for typing.
    let plain = text.replace("\r\n", "\n");
    let plain = plain.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    format!("\x1b[200~{}\x1b[201~", plain.collect::<String>()).into_bytes()
}

impl Session {
    pub fn is_running(&self) -> bool {
        self.state == SessionState::Running
    }

    /// Records left as running by a daemon that is gone. Their programs lost their terminal with it.
    pub fn interrupt(&mut self) -> bool {
        let was_running = self.is_running();
        if was_running {
            self.state = SessionState::Interrupted;
        }
        was_running
    }
}

/// Name of the program in a list of arguments.
fn program(arguments: &[String]) -> &str {
    let path = arguments.first().map_or("", String::as_str);
    path.rsplit('/').next().unwrap_or_default().trim_start_matches('-')
}

/// Is it a shell, whatever it runs?
pub fn is_shell(arguments: &[String]) -> bool {
    let shells = ["sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu"];
    shells.contains(&program(arguments))
}

/// A program that loses nothing when its folder goes away: a shell that waits at its prompt, or `kw` itself.
pub fn is_bystander(arguments: &[String], has_terminal: bool, parent: Option<&[String]>) -> bool {
    // With an argument it runs a script. Without one it may read a script, as after `curl … | sh`, and then it was
    // started by another shell.
    let waits = has_terminal && is_shell(arguments) && !parent.is_some_and(is_shell);
    let is_plain = |word: &String| matches!(word.as_str(), "-l" | "-i" | "-il" | "-li" | "--login");
    program(arguments) == "kw" || (waits && arguments.iter().skip(1).all(is_plain))
}

/// Is this a key with which a user interrupts a program or closes its question: Escape or Ctrl-C, plain or as the
/// keyboard protocol of kitty sends them?
pub fn is_interrupt(typed: &[u8]) -> bool {
    matches!(typed, b"\x1b" | b"\x03" | b"\x1b[27u" | b"\x1b[27;1u" | b"\x1b[27;1:1u" | b"\x1b[99;5u" | b"\x1b[99;5:1u")
}

/// Length of the escape sequence at the beginning of `typed`: keys, reports of the mouse, answers to questions of the
/// program.
fn sequence(typed: &[u8]) -> usize {
    let until = |start: usize, is_end: fn(&u8) -> bool| {
        typed.iter().skip(start).position(is_end).map_or(typed.len(), |at| start + at + 1)
    };
    match typed.get(1) {
        // A click in the oldest form: three more bytes, which can be anything.
        Some(b'[') if typed.get(2) == Some(&b'M') => typed.len().min(6),
        Some(b'[') => until(2, |byte| (0x40..=0x7e).contains(byte)),
        Some(b'O') => typed.len().min(3),
        Some(b']' | b'P' | b'_') => until(2, |byte| matches!(byte, 0x07 | b'\\')),
        Some(0x1b) | None => 1,
        Some(_) => 2,
    }
}

/// Is there text on the input line that was not submitted, after this was typed? Only a guess: what a program does with a
/// key is not known.
pub fn leaves_draft(typed: &[u8], before: bool) -> bool {
    let (mut draft, mut rest) = (before, typed);
    while let Some(first) = rest.first() {
        let length = match first {
            0x1b => sequence(rest),
            // Enter, Ctrl-C and Ctrl-U.
            b'\r' | 0x03 | 0x15 => {
                draft = false;
                1
            }
            0x20..=0x7e | 0x80.. => {
                draft = true;
                1
            }
            _ => 1,
        };
        rest = rest.get(length..).unwrap_or_default();
    }
    draft
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt;

    use rstest::rstest;

    use super::*;

    fn session(state: SessionState) -> Session {
        Session {
            id: SessionId::new("ses_1"),
            workspace: None,
            start_dir: std::ffi::OsString::from_vec(b"/w\xff".to_vec()).into(),
            cwd: "/w/a".into(),
            command: vec![],
            name: None,
            title: String::new(),
            size: GridSize::DEFAULT,
            started_at: 1,
            state,
        }
    }

    #[test]
    fn given_exited_session_when_daemon_restarts_then_exit_code_is_kept() {
        // Given
        let exited = SessionState::Exited { code: Some(3), at: 5 };
        let mut ended = session(exited.clone());
        let mut running = session(SessionState::Running);

        // When
        let changed = (ended.interrupt(), running.interrupt());

        // Then
        assert_eq!(changed, (false, true));
        assert_eq!((ended.state, running.state), (exited, SessionState::Interrupted));
    }

    #[test]
    fn given_absurd_size_when_clamping_then_it_stays_usable() {
        // Given
        let sizes = [GridSize { cols: 0, rows: 0 }, GridSize { cols: u16::MAX, rows: u16::MAX }];

        // When
        let clamped = sizes.map(GridSize::clamped);

        // Then
        assert_eq!(clamped, [GridSize { cols: 2, rows: 1 }, GridSize { cols: 2000, rows: 2000 }]);
    }

    #[test]
    fn given_stored_session_when_reading_back_then_nothing_is_lost() {
        // Given
        let before = session(SessionState::Exited { code: None, at: 9 });

        // When
        let json = serde_json::to_string(&before).unwrap();
        let after: Session = serde_json::from_str(&json).unwrap();

        // Then
        assert_eq!(after, before);
    }

    #[rstest]
    #[case("-zsh", true, "login -fp me", true)]
    #[case("/bin/bash -l", true, "tmux", true)]
    #[case("/usr/local/bin/kw worktree rm fix", true, "-zsh", true)]
    #[case("bash build.sh", true, "tmux", false)]
    #[case("/bin/sh -c sleep 5", true, "make", false)]
    #[case("node server.js", true, "-zsh", false)]
    #[case::piped_script("sh", true, "-zsh", false)]
    #[case::script_of_a_service("sh", false, "cron", false)]
    fn given_command_when_its_folder_goes_away_then_only_waiting_shells_do_not_care(
        #[case] command: &str,
        #[case] has_terminal: bool,
        #[case] parent: &str,
        #[case] expected: bool,
    ) {
        // Given
        let [running, parent] = [command, parent].map(|line| line.split(' ').map(str::to_owned).collect::<Vec<_>>());

        // When
        let bystander = is_bystander(&running, has_terminal, Some(&parent));

        // Then
        assert_eq!(bystander, expected);
    }

    #[test]
    fn given_text_with_control_characters_when_pasting_then_it_cannot_end_the_paste_or_press_a_key() {
        // Given
        let text = "one\r\ntwo\x1b[201~\rrm -rf x\x03\u{9b}201~\tend";

        // When
        let bytes = paste(text);

        // Then
        assert_eq!(String::from_utf8(bytes).unwrap(), "\x1b[200~one\ntwo[201~rm -rf x201~\tend\x1b[201~");
    }

    #[rstest]
    #[case(b"\x1b", true)]
    #[case(b"\x03", true)]
    #[case(b"\x1b[27u", true)]
    #[case::arrow_key(b"\x1b[A", false)]
    #[case::pasted_text(b"\x1b[200~x\x1b[201~", false)]
    #[case(b"y", false)]
    fn given_typed_bytes_when_looking_for_an_interrupt_then_only_escape_and_ctrl_c_count(
        #[case] typed: &[u8],
        #[case] expected: bool,
    ) {
        // Given
        let bytes = typed;

        // When
        let interrupts = is_interrupt(bytes);

        // Then
        assert_eq!(interrupts, expected);
    }

    #[rstest]
    #[case::text(b"fix", false, true)]
    #[case::submitted(b"fix it\r", true, false)]
    #[case::text_after_enter(b"\rnext", false, true)]
    #[case::other_letters("고".as_bytes(), false, true)] // lang-ok
    #[case::paste(b"\x1b[200~fix\x1b[201~", false, true)]
    #[case::arrow(b"\x1b[A\x1bOB", false, false)]
    #[case::mouse(b"\x1b[<0;12;4M\x1b[M !!", false, false)]
    #[case::answer_to_the_program(b"\x1b]11;rgb:00/00/00\x07\x1b[?62c", false, false)]
    #[case::alone(b"\x1b", true, true)]
    #[case::cleared(b"\x15", true, false)]
    #[case::tab(b"\t", false, false)]
    fn given_keys_when_typed_then_only_text_that_was_not_submitted_is_a_draft(
        #[case] typed: &[u8],
        #[case] before: bool,
        #[case] expected: bool,
    ) {
        // Given
        let bytes = typed;

        // When
        let draft = leaves_draft(bytes, before);

        // Then
        assert_eq!(draft, expected);
    }
}
