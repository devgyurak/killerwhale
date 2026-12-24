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
    assert_eq!((listed.parent, listed.arguments), (std::process::id(), vec!["/bin/sleep".to_owned(), "60".to_owned()]));
    assert_eq!(place, (Some(folder), SystemProcesses.session_of(std::process::id())));
    assert_eq!(SystemProcesses.cwd(child.id()), None);
}

#[test]
fn given_arguments_with_spaces_when_listing_processes_then_each_stays_whole() {
    // Given
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "read -r line", "/x/My Tools/claude", "fix  it", ""]).stdin(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();

    // When
    let listed = SystemProcesses.list().unwrap().into_iter().find(|process| process.pid == child.id());
    child.kill().unwrap();
    child.wait().unwrap();

    // Then
    assert_eq!(listed.unwrap().arguments, ["/bin/sh", "-c", "read -r line", "/x/My Tools/claude", "fix  it"]);
}

#[test]
fn given_program_when_asking_when_it_began_then_it_is_later_than_its_parent_and_unknown_once_it_is_gone() {
    // Given
    let mut child = Command::new("/bin/sleep").arg("60").spawn().unwrap();

    // When
    let starter = SystemProcesses.started(std::os::unix::process::parent_id());
    let times = [(); 2].map(|()| SystemProcesses.started(child.id()));
    let group = SystemProcesses.group_of(child.id());
    child.kill().unwrap();
    child.wait().unwrap();

    // Then
    assert!(starter.is_some() && starter < times[0] && times[0] == times[1], "{starter:?} {times:?}");
    assert_eq!(group, SystemProcesses.group_of(std::process::id()));
    assert_eq!(SystemProcesses.started(child.id()), None);
}

/// Linux adds this to the name of a deleted folder.
#[test]
fn given_folder_named_like_a_deleted_one_when_asking_for_the_folder_of_a_program_then_it_is_told_while_it_is_there() {
    // Given
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().canonicalize().unwrap().join("app (deleted)");
    std::fs::create_dir_all(&folder).unwrap();
    let mut child = Command::new("/bin/sleep").arg("60").current_dir(&folder).spawn().unwrap();

    // When
    let place = SystemProcesses.cwd(child.id());
    child.kill().unwrap();
    child.wait().unwrap();

    // Then
    assert_eq!(place, Some(folder));
}

#[cfg(target_os = "linux")]
#[test]
fn given_program_whose_name_is_not_text_when_listing_processes_then_it_is_listed() {
    use std::os::unix::ffi::OsStringExt;

    // Given
    let home = tempfile::tempdir().unwrap();
    let program = home.path().join(std::ffi::OsString::from_vec(b"slee\xff) p".to_vec()));
    // A copy could still be open for writing in a child of another test, and then it does not start. A shell runs under
    // any name, while `sleep` may be a part of a larger program that looks at its name.
    std::os::unix::fs::symlink("/bin/sh", &program).unwrap();
    let mut child = Command::new(&program).args(["-c", "read x"]).stdin(std::process::Stdio::piped()).spawn().unwrap();

    // When
    let listed = SystemProcesses.list().unwrap().into_iter().find(|process| process.pid == child.id());
    child.kill().unwrap();
    child.wait().unwrap();

    // Then
    assert_eq!(listed.unwrap().parent, std::process::id());
}
