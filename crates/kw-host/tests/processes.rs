//! What the real system tells about a real process.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::process::Command;

use kw_app::ports::Processes;
use kw_host::SystemProcesses;

#[test]
fn given_program_in_a_subfolder_when_listing_processes_then_its_folder_and_session_are_known() {
    // Given
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().canonicalize().unwrap().join("app/packages/web");
    std::fs::create_dir_all(&folder).unwrap();
    let mut child = Command::new("/bin/sleep").arg("60").current_dir(&folder).spawn().unwrap();

    // When
    let listed = SystemProcesses.list().unwrap().into_iter().find(|process| process.pid == child.id());
    let place = (SystemProcesses.cwd(child.id()), SystemProcesses.session_of(child.id()));
    child.kill().unwrap();
    child.wait().unwrap();

    // Then
    let listed = listed.unwrap();
    assert_eq!((listed.parent, listed.command.as_str()), (std::process::id(), "/bin/sleep 60"));
    assert_eq!(place, (Some(folder), SystemProcesses.session_of(std::process::id())));
    assert_eq!(SystemProcesses.cwd(child.id()), None);
}
