//! What the real system tells about a real process.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use kw_app::ports::{Process, Processes};
use kw_host::SystemProcesses;

/// A program that was just started. Linux gives it no arguments for a moment, and then its name stands for them.
fn listed(pid: u32) -> Process {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let found = SystemProcesses.list().unwrap().into_iter().find(|process| process.pid == pid);
        if let Some(process) = found.filter(|process| process.arguments[0].starts_with('/')) {
            return process;
        }
        assert!(Instant::now() < until, "{pid} was never listed with its arguments");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn given_program_in_a_subfolder_when_listing_processes_then_its_folder_and_session_are_known() {
    // Given
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().canonicalize().unwrap().join("app/packages/web");
    std::fs::create_dir_all(&folder).unwrap();
    let mut child = Command::new("/bin/sleep").arg("60").current_dir(&folder).spawn().unwrap();

    // When
    let listed = listed(child.id());
    let place = (SystemProcesses.cwd(child.id()), SystemProcesses.session_of(child.id()));
    child.kill().unwrap();
    child.wait().unwrap();

    // Then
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
    let listed = listed(child.id());
    child.kill().unwrap();
    child.wait().unwrap();

    // Then
    assert_eq!(listed.arguments, ["/bin/sh", "-c", "read -r line", "/x/My Tools/claude", "fix  it"]);
}

#[test]
fn given_program_when_asking_when_it_began_then_it_is_later_than_its_parent_and_unknown_once_it_is_gone() {
    // Given
    let before = SystemTime::now();
    let mut child = Command::new("/bin/sleep").arg("60").spawn().unwrap();

    // When
    let began = SystemProcesses.began(child.id()).unwrap();
    let starter = SystemProcesses.started(std::os::unix::process::parent_id());
    let times = [(); 2].map(|()| SystemProcesses.started(child.id()));
    let group = SystemProcesses.group_of(child.id());
    child.kill().unwrap();
    child.wait().unwrap();

    // Then
    let unsure = Duration::from_secs(2);
    assert!(began + unsure >= before && began <= SystemTime::now() + unsure, "{began:?} {before:?}");
    assert!(starter.is_some() && starter < times[0] && times[0] == times[1], "{starter:?} {times:?}");
    assert_eq!(group, SystemProcesses.group_of(std::process::id()));
    assert_eq!(SystemProcesses.started(child.id()), None);
}

/// The kernel of Linux has programs without a session. They are not there in a container, but on every real computer.
#[test]
fn given_every_program_when_asking_for_its_group_and_session_then_all_that_are_still_there_have_an_answer() {
    // Given
    let own = std::process::id();

    // When
    let all = SystemProcesses.list().unwrap().into_iter();
    let told: Vec<_> =
        all.map(|p| (p.pid, SystemProcesses.group_of(p.pid), SystemProcesses.session_of(p.pid))).collect();

    // Then
    assert!(told.iter().any(|(pid, group, session)| *pid == own && group.is_some() && session.is_some()), "{told:?}");
    let is_there = |pid: u32| SystemProcesses.started(pid).is_some();
    assert!(told.iter().all(|(pid, _, session)| session.is_some() || !is_there(*pid)), "{told:?}");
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
