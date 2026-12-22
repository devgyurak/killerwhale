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

/// A program that loses nothing when its folder goes away: a shell that waits at its prompt, or `kw` itself.
pub fn is_bystander(command: &str) -> bool {
    const SHELLS: &[&str] = &["sh", "bash", "zsh", "fish", "dash", "ksh", "tcsh", "csh", "nu"];
    let mut words = command.split_whitespace();
    let name = words.next().unwrap_or_default().rsplit('/').next().unwrap_or_default().trim_start_matches('-');
    // With an argument it runs a script.
    name == "kw"
        || (SHELLS.contains(&name) && words.all(|word| matches!(word, "-l" | "-i" | "-il" | "-li" | "--login")))
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt;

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

    #[rstest::rstest]
    #[case("-zsh", true)]
    #[case("/bin/bash -l", true)]
    #[case("/usr/local/bin/kw worktree rm fix", true)]
    #[case("bash build.sh", false)]
    #[case("/bin/sh -c sleep 5", false)]
    #[case("node server.js", false)]
    fn given_command_when_its_folder_goes_away_then_only_waiting_shells_do_not_care(
        #[case] command: &str,
        #[case] expected: bool,
    ) {
        // Given
        let running = command;

        // When
        let bystander = is_bystander(running);

        // Then
        assert_eq!(bystander, expected);
    }
}
