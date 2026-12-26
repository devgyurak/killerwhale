//! What the terminal of a real shell tells about it.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::time::{Duration, Instant};

use kw_app::ports::{Processes, TerminalSpec, TerminalUse, Terminals};
use kw_core::session::GridSize;
use kw_host::SystemProcesses;
use kw_term::PtyTerminals;

/// What the terminal tells once it is as wanted, or at last.
fn wait_for(shell: u32, reads_keys: bool) -> Option<TerminalUse> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let now = SystemProcesses.terminal_of(shell);
        if now.is_some_and(|now| now.reads_keys == reads_keys) || Instant::now() > until {
            return now;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn given_shell_when_it_runs_a_loop_itself_then_its_terminal_tells_that_it_does_not_wait() {
    // Given
    let home = tempfile::tempdir().unwrap();
    let spec = TerminalSpec {
        command: ["/bin/bash", "--norc", "--noprofile", "-i"].map(str::to_owned).to_vec(),
        cwd: home.path().into(),
        env: vec![("HOME".into(), home.path().display().to_string())],
        size: GridSize::DEFAULT,
        previous: None,
    };
    let terminal = PtyTerminals.spawn(&spec, Box::new(drop)).unwrap();
    let shell = terminal.leader().unwrap();

    // When
    let at_prompt = wait_for(shell, true);
    terminal.write(b"while :; do :; done\r").unwrap();
    let working = wait_for(shell, false);
    terminal.terminate();

    // Then
    let expected = |reads_keys| Some(TerminalUse { foreground: shell, is_own: true, reads_keys });
    assert_eq!((at_prompt, working), (expected(true), expected(false)));
}
