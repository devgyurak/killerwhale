//! Finds git itself behind the go-between of macOS.
//!
//! `/usr/bin/git` belongs to the system and looks for the git of the developer tools each time, which takes longer than
//! most questions we have. It is the same git with the same settings. Only variables for compilers are missing without
//! the go-between, so what may run a hook of the user still goes through it.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::run::{self, Invocation};

const GO_BETWEEN: &str = "/usr/bin/git";
const FINDER: &str = "/usr/bin/xcrun";

/// None when the user has a git of their own, or none can be found.
pub fn behind_go_between(env: &[(String, OsString)]) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let own = env.iter().rev().find(|(key, _)| key == "PATH").map(|(_, path)| path.clone());
    let first = first_git(&own.or_else(|| std::env::var_os("PATH"))?)?;
    if first != Path::new(GO_BETWEEN) {
        return None;
    }
    let call = Invocation::read(Path::new("/"), &["-f", "git"]);
    let output = run::run(OsStr::new(FINDER), env, run::WRITE_TIMEOUT, call).ok().filter(|output| output.success)?;
    let found = PathBuf::from(crate::text(&output.stdout));
    (found.is_absolute() && is_program(&found)).then_some(found)
}

/// The git that a command finds with this `PATH`.
fn first_git(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path).map(|dir| dir.join("git")).find(|git| is_program(git))
}

pub fn is_program(path: &Path) -> bool {
    path.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_path(path: &str) -> Vec<(String, OsString)> {
        vec![("PATH".to_owned(), path.into())]
    }

    #[test]
    fn given_git_of_the_user_before_the_one_of_the_system_when_looking_then_theirs_is_left_alone() {
        // Given
        let tools = tempfile::tempdir().unwrap();
        let own = tools.path().join("git");
        std::fs::write(&own, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o755)).unwrap();

        // When
        let found = behind_go_between(&with_path(&format!("{}:/usr/bin:/bin", tools.path().display())));

        // Then
        assert_eq!(found, None);
    }

    #[test]
    fn given_folder_and_plain_file_with_the_name_when_looking_then_they_are_no_programs() {
        // Given
        let (folder, file) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir(folder.path().join("git")).unwrap();
        std::fs::write(file.path().join("git"), "").unwrap();

        // When
        let first = first_git(&std::env::join_paths([folder.path(), file.path()]).unwrap());

        // Then
        assert_eq!(first, None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn given_go_between_of_the_system_when_looking_then_git_itself_is_found_and_is_the_same() {
        // Given
        let env = with_path("/usr/bin:/bin");
        let version = |program: &OsStr| {
            let call = Invocation::read(Path::new("/"), &["--version"]);
            run::run(program, &env, run::WRITE_TIMEOUT, call).unwrap().stdout
        };

        // When
        let found = behind_go_between(&env).unwrap();

        // Then
        assert_ne!(found, Path::new(GO_BETWEEN));
        assert_eq!(version(found.as_os_str()), version(OsStr::new(GO_BETWEEN)));
    }
}
