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
    /// The program ended. `code` is None when a signal killed it, or somebody has stopped it, whatever it made of that.
    Exited {
        code: Option<i32>,
        at: Millis,
    },
    /// It ended with the daemon, and can go on in the next one.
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
    /// When the title was last set, to tell a title from before the agent from one it wrote.
    #[serde(default)]
    pub title_at: Millis,
    /// Process group in front when the title was last set.
    #[serde(default)]
    pub title_front: Option<u32>,
    pub size: GridSize,
    pub started_at: Millis,
    #[serde(flatten)]
    pub state: SessionState,
}

/// What of a text is pasted. Without control characters nothing in it can end the paste early and be taken for typing.
pub fn pasted(text: &str) -> String {
    text.replace("\r\n", "\n").chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

/// Text as a terminal program receives it when the user pastes it: line breaks do not submit it.
pub fn paste(text: &str) -> Vec<u8> {
    format!("\x1b[200~{}\x1b[201~", pasted(text)).into_bytes()
}

impl Session {
    pub fn is_running(&self) -> bool {
        self.state == SessionState::Running
    }

    /// It ran when the daemon went away.
    pub fn is_cut_off(&self) -> bool {
        self.state == SessionState::Interrupted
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
pub fn program(arguments: &[String]) -> &str {
    let path = arguments.first().map_or("", String::as_str);
    path.rsplit('/').next().unwrap_or_default().trim_start_matches('-')
}

/// Is it a shell, whatever it runs?
pub fn is_shell(arguments: &[String]) -> bool {
    let shells = ["sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu"];
    shells.contains(&program(arguments))
}

/// First words after `kw`.
pub const COMMANDS: &[&str] = &[
    "status",
    "project",
    "worktree",
    "terminal",
    "agent",
    "run",
    "task",
    "worker",
    "mail",
    "ask",
    "decision",
    "computer",
    "guide",
    "changes",
    "classes",
    "settings",
    "check",
    "rewind",
    "conflicts",
    "merge-order",
    "cost",
    "score",
    "read-classes",
    "hooks",
    "hook",
    "statusline",
    "limits",
    "awake",
    "daemon",
];

/// Is it `kw` itself? Another program may have that name, too.
pub fn is_ours(arguments: &[String]) -> bool {
    let command = arguments.iter().skip(1).find(|word| !word.starts_with('-'));
    program(arguments) == "kw" && command.is_some_and(|word| COMMANDS.contains(&word.as_str()))
}

/// A program that may lose nothing when its folder goes away: `kw` itself, or a shell somebody types into. Whether that one
/// waits at its prompt only its terminal tells, because it runs `source` and loops itself.
pub fn is_bystander(arguments: &[String], has_terminal: bool, parent: Option<&[String]>) -> bool {
    // With an argument it runs a script. Without one it may read a script, as after `curl … | sh`, and then it was
    // started by another shell.
    let waits = has_terminal && is_shell(arguments) && !parent.is_some_and(is_shell);
    let is_plain = |word: &String| matches!(word.as_str(), "-l" | "-i" | "-il" | "-li" | "--login");
    is_ours(arguments) || (waits && arguments.iter().skip(1).all(is_plain))
}

/// What the daemon calls itself in the list of processes.
pub const DAEMON: &str = "killerwhale-daemon";

/// Does it work for killerwhale, and lose nothing when its folder goes away? That is git when the daemon asks it, also
/// through `kw` that reads classes, and what the window has started, such as a language server. `line` begins with the program itself, then comes the one that
/// started it, and so on. Terminals have the daemon above them, too, and a window may have started the daemon.
pub fn is_helper<'a>(has_terminal: bool, line: impl IntoIterator<Item = &'a [String]>) -> bool {
    // `ps` of macOS puts the name in parentheses, without arguments, while a program begins or ends.
    let is_only = |arguments: &[String], name: &str| matches!(arguments, [only] if only == name);
    // `/usr/bin/git` of macOS only finds the real one, and asks this first.
    let is_check = |arguments: &[String]| {
        is_only(arguments, "(xcodebuild)")
            || program(arguments) == "xcodebuild" && arguments[1..] == ["-license", "check"]
    };
    // Some have a script called `git` in front of the real one.
    let is_script =
        |arguments: &[String]| is_shell(arguments) && arguments.get(1).is_some_and(|script| script.ends_with("/git"));
    // What a hook of git runs is work of the user.
    let mut is_asked = true;
    for arguments in line {
        match program(arguments).trim_matches(['(', ')']) {
            "killerwhale" => return true,
            DAEMON => return is_asked && !has_terminal,
            name => {
                is_asked &= name == "git"
                    || is_ours(arguments)
                    || is_only(arguments, "(kw)")
                    || is_check(arguments)
                    || is_script(arguments);
            }
        }
    }
    false
}

/// Is this a key with which a user interrupts a program or closes its question: Escape or Ctrl-C, plain or as the
/// keyboard protocol of kitty sends them?
pub fn is_interrupt(typed: &[u8]) -> bool {
    is_ctrl_c(typed) || typed == b"\x1b" || kitty_key(typed) == Some((27, 1))
}

/// Ctrl-C, which ends a background wait, unlike Escape which only closes what is open.
pub fn is_ctrl_c(typed: &[u8]) -> bool {
    typed == b"\x03" || kitty_key(typed) == Some((99, 5))
}

/// A kitty keyboard protocol key with its code point and the keys held with it, one more than a bit for each. Locks are
/// not held. None for a key that is let go.
fn kitty_key(typed: &[u8]) -> Option<(u32, u32)> {
    let body = typed.strip_prefix(b"\x1b[")?.strip_suffix(b"u")?;
    let body = std::str::from_utf8(body).ok()?;
    let mut parts = body.split(';');
    let code = parts.next()?.split(':').next()?.parse().ok()?;
    let mut held = parts.next().unwrap_or("1").split(':');
    let modifier: u32 = held.next()?.parse().ok()?;
    if held.next() == Some("3") {
        return None;
    }
    Some((code, (modifier.saturating_sub(1) & !LOCKS) + 1))
}

/// A key that clears the input line: Enter, that of the number pad, Ctrl-U or Ctrl-C, also in the kitty keyboard encoding.
pub fn clears_line(typed: &[u8]) -> bool {
    matches!(typed, b"\r" | b"\x03" | b"\x15")
        || is_ctrl_c(typed)
        || matches!(kitty_key(typed), Some((13 | 57414, 1) | (117, 5)))
}

/// Length of the escape sequence at the beginning of `typed`: keys, reports of the mouse, answers to questions of the
/// program. None when the rest of it has not arrived.
fn sequence(typed: &[u8]) -> Option<usize> {
    let until =
        |start: usize, is_end: fn(&u8) -> bool| typed.iter().skip(start).position(is_end).map(|at| start + at + 1);
    let exactly = |length: usize| (typed.len() >= length).then_some(length);
    match typed.get(1)? {
        // A click in the oldest form: three more bytes, which can be anything.
        b'[' if typed.get(2) == Some(&b'M') => exactly(6),
        b'[' => until(2, |byte| (0x40..=0x7e).contains(byte)),
        b'O' => exactly(3),
        // Alone it is a letter with Alt. An answer never has an Enter in it.
        b']' | b'P' | b'_' if typed.len() > 2 => {
            let end = until(2, |byte| matches!(byte, 0x07 | b'\\' | b'\r'))?;
            Some(if typed.get(end - 1) == Some(&b'\r') { end - 1 } else { end })
        }
        0x1b => Some(1),
        _ => Some(2),
    }
}

/// Longest start of a sequence that is remembered.
const MAX_HALF: usize = 4096;
/// Longest draft whose words are told apart.
const MAX_DRAFT: usize = 4096;

/// Text on an input line that was not submitted. Only a guess: what a program does with a key is not known. The text
/// itself is not kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    /// For each character whether it is blank.
    blanks: Vec<bool>,
    /// Start of an escape sequence whose rest comes with the next keys.
    half: Vec<u8>,
    /// Inside of a paste, where Enter is a part of the text.
    pasting: bool,
    /// The last key was a backslash, after which Enter only begins a new line.
    escaped: bool,
    /// How many inputs back it is. Nobody knows how long an earlier one is.
    back: usize,
}

/// Caps Lock and Num Lock in the numbers of the keyboard protocol.
const LOCKS: u32 = 64 | 128;

/// Does this key go to an earlier input, or back from it? None for other keys, and for a key that is let go. The keyboard
/// protocol of kitty adds which others are held, also Caps Lock. A program may ignore an arrow with others, so that one
/// may have gone back, but is not sure to have returned.
fn goes_back(key: &[u8]) -> Option<bool> {
    let ([0x1b, b'[' | b'O', held @ .., last], false) = (key, key.ends_with(b":3A") || key.ends_with(b":3B")) else {
        return None;
    };
    let is_arrow = held.iter().all(|byte| matches!(byte, b'0'..=b'9' | b';' | b':'));
    let others = held.split(|byte| *byte == b';').nth(1).and_then(|part| part.split(|byte| *byte == b':').next());
    let others = others.and_then(|number| std::str::from_utf8(number).ok()?.parse::<u32>().ok()).unwrap_or(1);
    // One more than a bit for each. The locks are not held.
    let is_alone = others.saturating_sub(1) & !(LOCKS) == 0;
    match last {
        b'A' if is_arrow => Some(true),
        b'B' if is_arrow && is_alone => Some(false),
        _ => None,
    }
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.blanks.is_empty() && self.back == 0
    }

    /// None when that is not known.
    pub fn len(&self) -> Option<usize> {
        (self.back == 0).then_some(self.blanks.len())
    }

    pub fn forget_text(&mut self) {
        self.blanks.clear();
        self.back = 0;
    }

    fn add(&mut self, is_blank: bool) {
        if self.blanks.len() < MAX_DRAFT {
            self.blanks.push(is_blank);
        }
    }

    fn erase_word(&mut self) {
        while self.blanks.pop_if(|is_blank| *is_blank).is_some() {}
        while self.blanks.pop_if(|is_blank| !*is_blank).is_some() {}
    }

    pub fn type_in(&mut self, typed: &[u8]) {
        // A lone Escape is a key. Only what comes at once and looks like the rest of an arrow or a paste goes on.
        let goes_on = self.half.len() > 1 || matches!(typed, [b'[' | b'O', _, ..]);
        let mut all = if goes_on { std::mem::take(&mut self.half) } else { Vec::new() };
        self.half.clear();
        all.extend_from_slice(typed);
        let mut rest = all.as_slice();
        while let Some(first) = rest.first() {
            let mut length = 1;
            match first {
                0x1b => {
                    let Some(known) = sequence(rest) else {
                        // Nothing that long is a key or an answer.
                        self.half = if rest.len() <= MAX_HALF { rest.to_vec() } else { Vec::new() };
                        return;
                    };
                    length = known;
                    match rest.get(..length) {
                        Some(b"\x1b[200~") => self.pasting = true,
                        Some(b"\x1b[201~") => self.pasting = false,
                        // Alt and Backspace.
                        Some(b"\x1b\x7f") => self.erase_word(),
                        key if key.is_some_and(clears_line) => self.forget_text(),
                        key => match key.and_then(goes_back) {
                            Some(true) => self.back = self.back.saturating_add(1),
                            Some(false) => self.back = self.back.saturating_sub(1),
                            None => {}
                        },
                    }
                }
                b'\r' | b'\n' | b'\t' | b' ' if self.pasting => self.add(true),
                b'\r' if self.escaped => self.add(true),
                // Enter, Ctrl-C and Ctrl-U.
                b'\r' | 0x03 | 0x15 => self.forget_text(),
                // Ctrl-P and Ctrl-N, as up and down.
                0x10 => self.back = self.back.saturating_add(1),
                0x0e => self.back = self.back.saturating_sub(1),
                0x7f | 0x08 => drop(self.blanks.pop()),
                0x17 => self.erase_word(),
                b' ' => self.add(true),
                // The first byte of a character stands for all of it.
                0x21..=0x7e | 0xc0.. => self.add(false),
                _ => {}
            }
            self.escaped = *first == b'\\' && !self.pasting;
            rest = rest.get(length..).unwrap_or_default();
        }
    }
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
            title_at: 0,
            title_front: None,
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
    #[case("kw --json terminal attach ses_1", true, "-zsh", true)]
    #[case::another_program_of_that_name("kw convert main.kw", true, "-zsh", false)]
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

    #[rstest]
    #[case::git_of_the_daemon("/usr/bin/git status < killerwhale-daemon daemon run < launchd", false, true)]
    #[case::git_that_asks_git("git status < git status < killerwhale-daemon", false, true)]
    #[case::reader_of_classes("git rev-parse HEAD < /opt/kw read-classes < killerwhale-daemon", false, true)]
    #[case::git_that_is_ending("(git) < killerwhale-daemon", false, true)]
    #[case::git_of_macos("/a/xcodebuild -license check < /usr/bin/git status < killerwhale-daemon", false, true)]
    #[case::git_of_macos_that_is_ending("(xcodebuild) < /usr/bin/git status < killerwhale-daemon", false, true)]
    #[case::reader_of_classes_that_is_ending("(kw) < killerwhale-daemon", false, true)]
    #[case::program_of_a_hook_that_begins("(node) < git commit < killerwhale-daemon", false, false)]
    #[case::hook_that_is_ending("git gc < (sh) < git commit < killerwhale-daemon", false, false)]
    #[case::script_in_front_of_git("git status < /bin/sh /home/a/bin/git status < killerwhale-daemon", false, true)]
    #[case::script_in_the_folder_of_git("sh .git/hooks/post-merge < git merge < killerwhale-daemon", false, false)]
    #[case::build_of_a_hook("xcodebuild build < git commit < killerwhale-daemon", false, false)]
    #[case::hook_of_a_commit("node lint.js < sh pre-commit < git commit < killerwhale-daemon", false, false)]
    #[case::git_of_a_hook("git diff < sh pre-commit < git commit < killerwhale-daemon", false, false)]
    #[case::git_in_a_terminal("git rebase < killerwhale-daemon", true, false)]
    #[case::git_of_somebody_else("git gc < launchd", false, false)]
    #[case::language_server("cargo check < rust-analyzer < /Applications/a/killerwhale < -zsh", true, true)]
    #[case::terminal_of_a_daemon_the_window_has_started("claude < killerwhale-daemon < killerwhale", true, false)]
    #[case::nothing_of_ours("node server.js < -zsh < login", true, false)]
    fn given_program_and_what_started_it_when_its_folder_goes_away_then_only_our_helpers_do_not_care(
        #[case] line: &str,
        #[case] has_terminal: bool,
        #[case] expected: bool,
    ) {
        // Given
        let words = |command: &str| command.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let line: Vec<_> = line.split(" < ").map(words).collect();

        // When
        let is_helper = is_helper(has_terminal, line.iter().map(Vec::as_slice));

        // Then
        assert_eq!(is_helper, expected);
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
    #[case::ctrl_c_with_caps_lock(b"\x1b[99;69u", true)]
    #[case::ctrl_c_that_is_pressed(b"\x1b[99;5:1u", true)]
    #[case::ctrl_c_that_is_let_go(b"\x1b[99;5:3u", false)]
    #[case::escape_with_num_lock(b"\x1b[27;129u", true)]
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

    /// `|` stands between what comes separately.
    #[rstest]
    #[case::text("fix", true)]
    #[case::submitted("fix it\r", false)]
    #[case::text_after_enter("\rnext", true)]
    #[case::other_letters("고", true)] // lang-ok
    #[case::other_letters_erased("고|\x7f", false)] // lang-ok
    #[case::paste("\x1b[200~fix\rit\r\x1b[201~", true)]
    #[case::paste_submitted("\x1b[200~fix\rit\x1b[201~|\r", false)]
    #[case::up_and_down("\x1b[A\x1bOB", false)]
    #[case::twice_up_and_once_down("\x1b[A|\x1b[A|\x1b[B", true)]
    #[case::up_with_caps_lock("\x1b[1;65A", true)]
    #[case::down_with_shift("\x1b[A\x1b[1;2B", true)]
    #[case::down_with_caps_lock("\x1b[A\x1b[1;65B", false)]
    #[case::up_held_and_once_down("\x1b[1;1:1A\x1b[1;1:2A\x1b[1;1:3A\x1b[1;1:1B\x1b[1;1:3B", true)]
    #[case::up_and_down_and_let_go("\x1b[1;1:1A\x1b[1;1:3A\x1b[1;1:1B\x1b[1;1:3B", false)]
    #[case::twice_back_and_once_on("\x10\x10\x0e", true)]
    #[case::earlier_input("\x1b[A", true)]
    #[case::earlier_input_changed("\x1bOA|\x7f", true)]
    #[case::earlier_input_submitted("\x10|\r", false)]
    #[case::arrow_in_two_pieces("\x1b|[C", false)]
    #[case::new_line_after_a_backslash("one\\|\r", true)]
    #[case::pasted_backslash("\x1b[200~one\\\x1b[201~|\r", false)]
    #[case::text_after_escape_that_looks_like_an_answer("\x1b|Please", true)]
    #[case::text_after_alt_p("\x1bP|x", true)]
    #[case::enter_in_half_an_answer("\x1b]11;|\rnext", true)]
    #[case::answer_in_two_pieces("\x1b]11;rgb|:00/00/00\x07", false)]
    #[case::arrow_in_three_pieces("\x1b[|1;5|C", false)]
    #[case::text_after_escape("\x1b|fix", true)]
    #[case::mouse("\x1b[<0;12;4M\x1b[M !!", false)]
    #[case::answer_to_the_program("\x1b]11;rgb:00/00/00\x07\x1b[?62c", false)]
    #[case::escape_after_text("fix|\x1b", true)]
    #[case::cleared("fix|\x15", false)]
    #[case::submitted_with_caps_lock("fix|\x1b[13;65u", false)]
    #[case::submitted_with_the_number_pad("fix|\x1b[57414;129u", false)]
    #[case::cleared_with_num_lock("fix|\x1b[117;133u", false)]
    #[case::enter_let_go_after_the_next_letter("\x1b[13;1:1uf\x1b[13;1:3u", true)]
    #[case::new_line_with_shift_and_caps_lock("fix|\x1b[13;66u", true)]
    #[case::erased("wait|\x7f\x7f\x7f\x7f", false)]
    #[case::erased_in_part("wait|\x7f", true)]
    #[case::words_erased("wait for me |\x17\x17\x1b\x7f", false)]
    #[case::one_word_erased("wait for|\x17", true)]
    #[case::tab("\t", false)]
    fn given_keys_when_typed_then_only_text_that_was_not_submitted_is_a_draft(
        #[case] typed: &str,
        #[case] expected: bool,
    ) {
        // Given
        let mut draft = Draft::default();

        // When
        typed.split('|').for_each(|keys| draft.type_in(keys.as_bytes()));

        // Then
        assert_eq!(!draft.is_empty(), expected);
    }
}
