//! The branch with the backups, between repositories on this disk.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use kw_app::ports::{BackupPlace, PlaceError};
use kw_git::{BackupRepository, SystemGit};
use rstest::rstest;
use support::{git, isolated, write_program};

struct Place {
    dir: tempfile::TempDir,
}

/// A repository with code of the user, as a server has it.
fn place() -> Place {
    let place = Place { dir: tempfile::tempdir().unwrap() };
    std::fs::create_dir(place.path("code")).unwrap();
    git(&place.path("code"), &["init", "-q", "-b", "main"]);
    std::fs::write(place.path("code/main.rs"), "fn main() {}\n").unwrap();
    git(&place.path("code"), &["add", "-A"]);
    git(&place.path("code"), &["commit", "-qm", "code"]);
    git(&place.path(""), &["clone", "-q", "--bare", "code", "server.git"]);
    place
}

impl Place {
    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(relative)
    }

    fn server(&self) -> String {
        self.path("server.git").display().to_string()
    }

    /// The data folder of one computer.
    fn computer(&self, name: &str) -> BackupRepository {
        self.computer_with(name, vec![])
    }

    fn computer_with(&self, name: &str, more: Vec<(String, OsString)>) -> BackupRepository {
        let mut env = isolated();
        env.extend(more);
        BackupRepository::new(SystemGit::with_env(env), self.path(name))
    }

    fn on_server(&self, args: &[&str]) -> String {
        git(&self.path("server.git"), args).trim().to_owned()
    }
}

fn sealed(found: Result<Vec<kw_app::ports::SealedVersion>, PlaceError>) -> Vec<String> {
    found.unwrap().into_iter().map(|version| version.sealed).collect()
}

#[test]
fn given_repository_with_code_when_backing_up_twice_then_both_are_there_and_the_code_is_untouched() {
    // Given
    let place = place();
    let (one, server) = (place.computer("one"), place.server());
    let main = place.on_server(&["rev-parse", "main"]);

    // When
    let before = one.fetch(&server).unwrap();
    one.add(&server, None, "first\n").unwrap();
    let first = one.fetch(&server).unwrap();
    one.add(&server, Some(&first[0].id), "second\n").unwrap();

    // Then
    assert_eq!(before, []);
    assert_eq!(sealed(place.computer("other").fetch(&server)), ["second\n", "first\n"]);
    assert_eq!(place.on_server(&["rev-parse", "main"]), main);
    assert_eq!(place.on_server(&["rev-list", "--count", "killerwhale/settings", "^main"]), "2");
    assert_eq!(place.on_server(&["ls-tree", "--name-only", "killerwhale/settings"]), "README.md\nsettings.sealed");
}

#[test]
fn given_two_computers_when_both_back_up_at_the_same_time_then_the_later_one_is_told_and_nothing_is_lost() {
    // Given
    let place = place();
    let (one, other, server) = (place.computer("one"), place.computer("other"), place.server());
    one.add(&server, None, "first").unwrap();
    let known = other.fetch(&server).unwrap();
    one.add(&server, Some(&known[0].id), "of one").unwrap();

    // When
    let late = other.add(&server, Some(&known[0].id), "of the other");
    let first_as_well = place.computer("third").add(&server, None, "of a third");

    // Then
    assert_eq!((late, first_as_well), (Err(PlaceError::Faster), Err(PlaceError::Faster)));
    assert_eq!(sealed(one.fetch(&server)), ["of one", "first"]);
}

#[test]
fn given_backup_when_looking_at_the_commit_then_it_tells_nothing_about_the_user() {
    // Given
    let place = place();
    let user = vec![
        ("GIT_AUTHOR_NAME".to_owned(), "Ada".into()),
        ("GIT_COMMITTER_EMAIL".to_owned(), "ada@example.invalid".into()),
    ];

    // When
    place.computer_with("one", user).add(&place.server(), None, "sealed").unwrap();

    // Then
    let told = place.on_server(&["log", "--format=%an|%ae|%cn|%ce|%B", "killerwhale/settings"]);
    let expected = "killerwhale|backup@killerwhale.invalid|killerwhale|backup@killerwhale.invalid|\
                    Back up the settings of killerwhale [skip ci]";
    assert_eq!(told, expected);
}

/// Hooks and signatures are for the code of the user, and could ask for something while nobody is there.
#[test]
fn given_hooks_and_signatures_for_everything_when_backing_up_then_none_of_it_runs() {
    // Given
    let place = place();
    let config = place.path("config");
    let hooks = place.path("hooks");
    write_program(&hooks.join("pre-push"), "#!/bin/sh\nexit 1\n");
    let text = format!(
        "[core]\nhooksPath = {}\n[commit]\ngpgSign = true\n[push]\ngpgSign = true\nfollowTags = true\n[gpg]\nprogram = /bin/false\n",
        hooks.display()
    );
    std::fs::write(&config, text).unwrap();
    let computer = place.computer_with("one", vec![("GIT_CONFIG_GLOBAL".to_owned(), config.into())]);

    // When
    let added = computer.add(&place.server(), None, "sealed");

    // Then
    assert_eq!(added, Ok(()));
    assert_eq!(sealed(computer.fetch(&place.server())), ["sealed"]);
}

#[test]
fn given_branch_of_somebody_else_with_our_name_when_fetching_then_it_is_not_taken_for_ours() {
    // Given
    let place = place();
    place.on_server(&["branch", "killerwhale/settings", "main"]);

    // When
    let found = place.computer("one").fetch(&place.server());

    // Then
    assert_eq!(found, Err(PlaceError::Foreign));
}

fn refuse(server: &Path) {
    write_program(&server.join("hooks/pre-receive"), "#!/bin/sh\necho no >&2\nexit 1\n");
}

#[test]
fn given_server_that_takes_nothing_when_backing_up_then_it_says_so_and_nothing_is_there() {
    // Given
    let place = place();
    refuse(&place.path("server.git"));
    let one = place.computer("one");

    // When
    let added = one.add(&place.server(), None, "sealed");

    // Then
    assert!(matches!(added, Err(PlaceError::Denied(_))), "{added:?}");
    assert_eq!(one.fetch(&place.server()), Ok(vec![]));
}

#[rstest]
#[case::folder_that_is_not_there("/nowhere/settings.git", PlaceError::Missing)]
#[case::nobody_answers("http://127.0.0.1:9/settings.git", PlaceError::Offline)]
fn given_address_without_a_repository_when_fetching_then_it_says_why(
    #[case] address: &str,
    #[case] expected: PlaceError,
) {
    // Given
    let place = place();

    // When
    let found = place.computer("one").fetch(address);

    // Then
    assert_eq!(found, Err(expected));
}

#[test]
fn given_branch_that_was_deleted_there_when_fetching_then_old_backups_are_not_shown_as_if_they_were_there() {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "sealed").unwrap();
    one.fetch(&place.server()).unwrap();
    place.on_server(&["update-ref", "-d", "refs/heads/killerwhale/settings"]);

    // When
    let found = one.fetch(&place.server());

    // Then
    assert_eq!(found, Ok(vec![]));
}

#[test]
fn given_file_that_is_far_too_large_when_fetching_then_the_others_are_still_there() {
    // Given
    let place = place();
    let one = place.computer("one");
    let large = "x".repeat(5 << 20);
    one.add(&place.server(), None, &large).unwrap();
    let id = place.on_server(&["rev-parse", "killerwhale/settings"]);
    one.add(&place.server(), Some(&id), "sealed").unwrap();

    // When
    let found = one.fetch(&place.server());

    // Then
    assert_eq!(sealed(found), ["sealed"]);
}

#[test]
fn given_something_else_on_top_when_fetching_then_the_backup_below_is_still_there() {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "sealed").unwrap();
    git(&place.path(""), &["clone", "-q", "-b", "killerwhale/settings", "server.git", "other"]);
    let other = place.path("other");
    git(&other, &["rm", "-q", "settings.sealed"]);
    git(&other, &["commit", "-qm", "other"]);
    git(&other, &["push", "-q"]);

    // When
    let found = one.fetch(&place.server());

    // Then
    assert_eq!(sealed(found), ["", "sealed"]);
}

#[test]
fn given_file_of_somebody_else_beside_the_backup_when_fetching_then_the_newest_is_not_taken_for_ours() {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "sealed").unwrap();
    git(&place.path(""), &["clone", "-q", "-b", "killerwhale/settings", "server.git", "other"]);
    let other = place.path("other");
    std::fs::write(other.join("notes.md"), "do not lose this\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-qm", "notes"]);
    git(&other, &["push", "-q"]);

    // When
    let found = one.fetch(&place.server());

    // Then
    assert_eq!(sealed(found), ["", "sealed", "sealed"]);
}

#[test]
fn given_git_that_uses_bare_repositories_only_by_name_when_backing_up_then_it_works() {
    // Given
    let place = place();
    let config = place.path("config");
    std::fs::write(&config, "[safe]\n\tbareRepository = explicit\n[init]\n\tdefaultObjectFormat = sha256\n").unwrap();
    let one = place.computer_with("one", vec![("GIT_CONFIG_GLOBAL".into(), config.into())]);

    // When
    one.add(&place.server(), None, "sealed").unwrap();

    // Then
    assert_eq!(sealed(one.fetch(&place.server())), ["sealed"]);
}

#[test]
fn given_half_made_folder_inside_a_repository_of_the_user_when_backing_up_then_only_our_own_is_used() {
    // Given
    let place = place();
    std::fs::create_dir_all(place.path("code/data/sha1")).unwrap();
    std::fs::write(place.path("code/data/sha1/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(place.path("code/data/sha1/made-by-killerwhale"), "").unwrap();
    let one = place.computer("code/data");

    // When
    one.add(&place.server(), None, "sealed").unwrap();
    let found = one.fetch(&place.server());

    // Then
    assert_eq!(sealed(found), ["sealed"]);
    assert_eq!(git(&place.path("code"), &["for-each-ref", "--format=%(refname)"]), "refs/heads/main");
}

#[test]
fn given_text_of_somebody_else_in_our_readme_when_backing_up_again_then_it_stays() {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "first\n").unwrap();
    git(&place.path(""), &["clone", "-q", "-b", "killerwhale/settings", "server.git", "theirs"]);
    std::fs::write(place.path("theirs/README.md"), "notes\n").unwrap();
    git(&place.path("theirs"), &["commit", "-qam", "notes"]);
    git(&place.path("theirs"), &["push", "-q"]);
    let newest = one.fetch(&place.server()).unwrap().remove(0);

    // When
    one.add(&place.server(), Some(&newest.id), "second\n").unwrap();

    // Then
    assert_eq!(place.on_server(&["show", "killerwhale/settings:README.md"]), "notes");
    assert_eq!(place.on_server(&["show", "killerwhale/settings:settings.sealed"]), "second");
}

#[test]
fn given_file_of_somebody_else_in_our_broken_repository_when_it_is_made_anew_then_that_file_stays() {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "first\n").unwrap();
    std::fs::write(place.path("one/sha1/notes.txt"), "mine").unwrap();
    std::fs::write(place.path("one/sha1/HEAD"), "").unwrap();

    // When
    let found = one.fetch(&place.server());

    // Then
    assert_eq!(sealed(found), ["first\n"]);
    assert_eq!(std::fs::read_to_string(place.path("one/sha1/notes.txt")).unwrap(), "mine");
}

#[rstest]
#[case::folder("one/sha1")]
#[case::behind_a_link("elsewhere/sha1")]
fn given_checkout_of_the_user_where_our_repository_goes_when_backing_up_then_it_is_left_alone(#[case] folder: &str) {
    // Given
    let place = place();
    std::fs::create_dir_all(place.path(folder)).unwrap();
    git(&place.path(folder), &["init", "-q"]);
    std::fs::write(place.path(folder).join("work.txt"), "not committed").unwrap();
    let _ = std::os::unix::fs::symlink(place.path("elsewhere"), place.path("one"));
    let one = place.computer("one");

    // When
    let added = one.add(&place.server(), None, "sealed");
    let found = one.fetch(&place.server());

    // Then
    let whys = [added.unwrap_err().to_string(), found.unwrap_err().to_string()];
    assert!(whys.iter().all(|why| why.contains("left alone")), "{whys:?}");
    assert_eq!(std::fs::read_to_string(place.path(folder).join("work.txt")).unwrap(), "not committed");
}

fn wait_for(is_so: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(30);
    while !is_so() {
        assert!(Instant::now() < until, "waited in vain");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Like a server that does not answer: git waits for the program that gets the commits.
#[test]
fn given_server_that_takes_forever_when_the_program_ends_then_git_is_gone_and_no_other_one_begins() {
    // Given
    let place = place();
    let slow = place.path("slow");
    write_program(&slow, &format!("#!/bin/sh\necho $$ > {}\nexec sleep 600\n", place.path("pid").display()));
    let one = place.computer_with("one", vec![("GIT_SSH".into(), slow.into())]);

    // When
    let (waiting, later) = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| one.fetch("ssh://example.invalid/settings.git"));
        wait_for(|| std::fs::read_to_string(place.path("pid")).is_ok_and(|pid| pid.ends_with('\n')));
        one.end();
        (waiting.join().unwrap(), one.fetch(&place.server()))
    });

    // Then
    assert_eq!((waiting, later), (Err(PlaceError::Offline), Err(PlaceError::Offline)));
    let pid = std::fs::read_to_string(place.path("pid")).unwrap();
    assert!(!Command::new("kill").args(["-0", pid.trim()]).status().unwrap().success());
}

#[test]
fn given_lock_that_a_git_left_here_when_fetching_then_it_works_again() {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "first\n").unwrap();
    one.fetch(&place.server()).unwrap();
    let kept = std::fs::read_dir(place.path("one/sha1/refs/backups")).unwrap().next().unwrap().unwrap().path();
    let mut lock = kept.clone().into_os_string();
    lock.push(".lock");
    // It locks only what has to change.
    std::fs::remove_file(&kept).unwrap();
    std::fs::write(&lock, "").unwrap();

    // When
    let found = one.fetch(&place.server());

    // Then
    assert_eq!(sealed(found), ["first\n"]);
}

#[test]
fn given_folder_with_the_name_of_our_file_when_fetching_then_the_newest_is_not_taken_for_ours() {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "first\n").unwrap();
    git(&place.path(""), &["clone", "-q", "-b", "killerwhale/settings", "server.git", "theirs"]);
    let theirs = place.path("theirs");
    std::fs::remove_file(theirs.join("README.md")).unwrap();
    std::fs::create_dir(theirs.join("README.md")).unwrap();
    std::fs::write(theirs.join("README.md/notes.md"), "notes").unwrap();
    git(&theirs, &["add", "-A"]);
    git(&theirs, &["commit", "-qm", "notes"]);
    git(&theirs, &["push", "-q"]);

    // When
    let found = sealed(one.fetch(&place.server()));

    // Then
    assert_eq!(found, ["", "first\n", "first\n"]);
}

#[test]
fn given_server_that_names_commits_in_the_newer_way_when_backing_up_twice_then_both_are_there() {
    // Given
    let place = place();
    git(&place.path(""), &["init", "-q", "--bare", "--object-format=sha256", "modern.git"]);
    let (one, server) = (place.computer("one"), place.path("modern.git").display().to_string());

    // When
    let before = one.fetch(&server).unwrap();
    one.add(&server, None, "first\n").unwrap();
    let first = one.fetch(&server).unwrap();
    one.add(&server, Some(&first[0].id), "second\n").unwrap();

    // Then
    assert_eq!(before, []);
    assert_eq!(sealed(place.computer("other").fetch(&server)), ["second\n", "first\n"]);
}

#[rstest]
#[case::empty_file("HEAD", "")]
#[case::other_way_to_keep_branches("HEAD", "ref: refs/heads/.invalid\n")]
#[case::broken_settings("config", "[core\n")]
fn given_own_repository_that_was_damaged_when_backing_up_then_it_is_made_anew(#[case] file: &str, #[case] text: &str) {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "first\n").unwrap();
    let first = one.fetch(&place.server()).unwrap();
    std::fs::write(place.path("one/sha1").join(file), text).unwrap();

    // When
    let again = one.fetch(&place.server());
    let added = one.add(&place.server(), Some(&first[0].id), "second\n");

    // Then
    assert_eq!((sealed(again), added), (vec!["first\n".to_owned()], Ok(())));
}

/// Empties the file of the branch, or of something that its newest commit has.
fn empty(place: &Place, what: &str) {
    let folder = place.path("one/sha1");
    let branch = git(&folder, &["for-each-ref", "--format=%(refname)"]);
    let file = match what {
        "" => folder.join(&branch),
        what => {
            let id = git(&folder, &["rev-parse", &format!("{branch}{what}")]);
            folder.join("objects").join(&id[..2]).join(&id[2..])
        }
    };
    std::fs::remove_file(&file).unwrap();
    std::fs::write(file, "").unwrap();
}

#[rstest]
#[case::branch("")]
#[case::commit("^{commit}")]
#[case::folder("^{tree}")]
#[case::settings(":settings.sealed")]
fn given_file_that_was_lost_with_the_power_when_backing_up_then_the_repository_is_made_anew(#[case] what: &str) {
    // Given
    let place = place();
    let one = place.computer("one");
    one.add(&place.server(), None, "first\n").unwrap();
    let first = one.fetch(&place.server()).unwrap();
    empty(&place, what);

    // When
    let again = one.fetch(&place.server());
    let added = one.add(&place.server(), Some(&first[0].id), "second\n");

    // Then
    assert_eq!((sealed(again), added), (vec!["first\n".to_owned()], Ok(())));
}

#[test]
fn given_git_that_shall_keep_branches_in_another_way_from_now_on_when_backing_up_then_it_still_works() {
    // Given
    let place = place();
    place.computer("one").add(&place.server(), None, "first\n").unwrap();
    let config = place.path("config");
    std::fs::write(&config, "[init]\n\tdefaultRefFormat = reftable\n").unwrap();
    let one = place.computer_with("one", vec![("GIT_CONFIG_GLOBAL".into(), config.into())]);

    // When
    let found = one.fetch(&place.server());

    // Then
    assert_eq!(sealed(found), ["first\n"]);
}

#[test]
fn given_branch_in_the_way_of_ours_when_backing_up_then_it_is_named() {
    // Given
    let place = place();
    place.on_server(&["branch", "killerwhale", "main"]);

    // When
    let refused = place.computer("one").add(&place.server(), None, "sealed").unwrap_err();

    // Then
    assert!(refused.to_string().contains("a branch called `killerwhale`"), "{refused}");
}
