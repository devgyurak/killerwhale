//! Asks a program that stands in for `gh`. Nobody's account is used.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use kw_app::ports::{Audience, NewPull, PullError, PullRequests};
use kw_core::backup::Readers;
use kw_core::forge::Forge;
use kw_core::path::CanonicalPath;
use kw_git::GitHub;
use rstest::rstest;

const LISTED: &str = r#"[{"number": 7, "title": "Fix", "url": "https://github.com/acme/shop/pull/7", "state": "OPEN",
    "baseRefName": "main", "headRefOid": "c1", "headRepositoryOwner": {"login": "me"}, "isCrossRepository": true}]"#;

struct Place {
    dir: tempfile::TempDir,
}

/// `gh` that writes down how it was called, line by line, and then does what the script says.
fn place(script: &str) -> Place {
    let place = Place { dir: tempfile::tempdir().unwrap() };
    let program = place.path("tools/gh");
    let home = place.path("");
    let start = format!(
        "#!/bin/sh\ncd '{}'\nprintf '%s\\n' \"$@\" >> args\necho \"${{GH_PROMPT_DISABLED-}} ${{GIT_DIR-}}\" > env\n",
        home.display()
    );
    write_program(&program, &(start + script));
    place
}

/// Linux starts no file that somebody has open to write, and a program that another test starts right now would have this one
/// open until it runs. So another process writes it.
fn write_program(path: &Path, script: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write = "printf %s \"$1\" > \"$0\" && exec /bin/chmod 755 \"$0\"";
    let written = Command::new("/bin/sh").args(["-c", write]).arg(path).arg(script).status();
    assert!(written.unwrap().success());
}

impl Place {
    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(relative)
    }

    fn github(&self) -> GitHub {
        Self::found_in(&format!("{}:/usr/bin:/bin", self.path("tools").display()))
    }

    fn found_in(path: &str) -> GitHub {
        let variables: Vec<(OsString, OsString)> =
            vec![("PATH".into(), path.into()), ("GIT_DIR".into(), "/elsewhere".into())];
        GitHub::new(move || Ok(variables.clone()))
    }

    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("args")).unwrap_or_default().lines().map(str::to_owned).collect()
    }
}

fn forge() -> Forge {
    Forge { host: "github.com".into(), owner: "acme".into(), repo: "shop".into() }
}

fn fork() -> Forge {
    Forge { owner: "me".into(), ..forge() }
}

fn new_pull() -> NewPull {
    NewPull {
        from: fork(),
        branch: "fix".into(),
        base: "main".into(),
        title: "--web".into(),
        body: "Why\n$(touch hacked)\n".into(),
        is_draft: true,
    }
}

#[test]
fn given_pull_request_from_a_fork_when_asking_for_the_branch_then_it_is_found_without_a_prompt() {
    // Given
    let place = place(&format!("cat <<'END'\n{LISTED}\nEND\n"));

    // When
    let found = place.github().of_branch(&forge(), &fork(), "--web", Some("c1")).unwrap();

    // Then
    assert_eq!(found.map(|one| one.number), Some(7));
    let args = place.args();
    assert_eq!(args[..4], ["pr", "list", "--repo=github.com/acme/shop", "--head=--web"]);
    let env = std::fs::read_to_string(place.path("env")).unwrap();
    assert_eq!(env, "1 \n");
}

/// `gh` that knows this many pull requests of others from branches with this name, and in a long list also ours.
fn crowded(others: usize) -> Place {
    let place =
        place("[ \"$1 $2\" = 'pr view' ] && exec cat \"view-$3\"\n[ \"$1\" = api ] && exec cat api\ncat -- \"$6\"\n");
    let other = r#"{"number": 1, "title": "x", "url": "u", "state": "OPEN", "baseRefName": "main", "headRefOid": "c0", "headRepositoryOwner": {"login": "you"}, "isCrossRepository": true}"#;
    let own = other.replace("you", "me").replace(": 1,", ": 7,");
    let web = r#"[{"number": 9, "state": "closed", "head": {"sha": "c9"}}, {"number": 7, "state": "open", "head": {"sha": "c0"}}]"#;
    std::fs::write(place.path("api"), web).unwrap();
    std::fs::write(place.path("view-7"), &own).unwrap();
    let all: Vec<_> = std::iter::repeat_n(other, others).chain([own.as_str()]).collect();
    for most in [10, 100] {
        let list = format!("[{}]", all[..most.min(all.len())].join(","));
        std::fs::write(place.path(&format!("--limit={most}")), list).unwrap();
    }
    place
}

#[rstest]
#[case::few(3, Ok(Some(7)))]
#[case::more_than_a_short_list(10, Ok(Some(7)))]
#[case::more_than_any_list(100, Ok(Some(7)))]
fn given_requests_of_others_from_branches_of_the_same_name_when_asking_then_ours_is_never_said_to_be_missing(
    #[case] others: usize,
    #[case] expected: Result<Option<u64>, PullError>,
) {
    // Given
    let place = crowded(others);

    // When
    let found = place.github().of_branch(&forge(), &fork(), "fix", None);

    // Then
    assert_eq!(found.map(|one| one.map(|one| one.number)), expected);
}

#[test]
fn given_more_requests_than_a_list_shows_when_asking_then_the_owner_is_a_part_of_the_question() {
    // Given
    let place = crowded(100);

    // When
    place.github().of_branch(&forge(), &fork(), "@fix", None).unwrap();

    // Then
    let args = place.args();
    let asked = args.iter().position(|arg| arg == "api").unwrap();
    let expected =
        ["api", "--method=GET", "--hostname=github.com", "repos/acme/shop/pulls", "--raw-field=head=me:@fix"];
    assert_eq!(args[asked..asked + 5], expected);
    assert_eq!(args[asked + 7..asked + 10], ["pr", "view", "7"]);
}

#[rstest]
#[case::project(Forge { owner: "Acme".into(), ..forge() }, "--head=fix")]
#[case::other_project_of_the_owner(Forge { repo: "shop-fork".into(), ..forge() }, "--head=acme:fix")]
fn given_branch_when_creating_then_only_one_of_the_project_itself_goes_without_an_owner(
    #[case] from: Forge,
    #[case] expected: &str,
) {
    // Given
    let place = place("echo https://github.com/acme/shop/pull/8\n");
    let worktree = CanonicalPath::new(place.path("")).unwrap();

    // When
    place.github().create(&worktree, &forge(), &NewPull { from, ..new_pull() }).unwrap();

    // Then
    assert_eq!(place.args()[4], expected);
}

#[rstest]
#[case::signed_out("To get started with GitHub CLI, please run:  gh auth login", PullError::SignedOut)]
#[case::other_account("GraphQL: Could not resolve to a Repository with the name 'acme/shop'.", PullError::Denied)]
#[case::offline("error connecting to api.github.com", PullError::Offline)]
#[case::anything_else("it broke", PullError::Failed("it broke".into()))]
fn given_gh_that_fails_when_asking_then_the_reason_is_told(#[case] message: &str, #[case] expected: PullError) {
    // Given
    let place = place(&format!("echo \"{message}\" >&2\nexit 1\n"));

    // When
    let result = place.github().of_branch(&forge(), &forge(), "fix", None);

    // Then
    assert_eq!(result.unwrap_err(), expected);
}

#[test]
fn given_rate_limit_when_asking_again_then_github_is_left_alone() {
    // Given
    let place = place("echo 'API rate limit exceeded for user' >&2\nexit 1\n");
    let github = place.github();

    // When
    let results = [(); 2].map(|()| github.of_branch(&forge(), &forge(), "fix", None).unwrap_err());

    // Then
    assert_eq!(results, [PullError::RateLimited, PullError::RateLimited]);
    assert_eq!(place.args().iter().filter(|arg| *arg == "list").count(), 1);
}

#[test]
fn given_no_gh_when_asking_then_that_is_told() {
    // Given
    let folder = tempfile::tempdir().unwrap();
    // Not where the system has its programs: whoever runs the tests may have `gh` there.
    let github = Place::found_in(folder.path().to_str().unwrap());

    // When
    let result = github.of_branch(&forge(), &forge(), "fix", None);

    // Then
    assert_eq!(result, Err(PullError::Missing));
}

#[test]
fn given_text_that_looks_like_options_and_commands_when_creating_then_it_arrives_as_text() {
    // Given
    let place = place("cat > body\necho 'Creating draft pull request'\necho https://github.com/acme/shop/pull/8\n");
    let worktree = CanonicalPath::new(place.path("")).unwrap();

    // When
    let url = place.github().create(&worktree, &forge(), &new_pull()).unwrap();

    // Then
    assert_eq!(url, "https://github.com/acme/shop/pull/8");
    assert_eq!(std::fs::read_to_string(place.path("body")).unwrap(), "Why\n$(touch hacked)\n");
    let options =
        ["--body-file=-", "--repo=github.com/acme/shop", "--head=me:fix", "--base=main", "--title=--web", "--draft"];
    assert_eq!(place.args(), [&["pr", "create"][..], &options].concat());
}

#[rstest]
#[case::public("echo public", "git@github.com:acme/settings.git", Readers::Everybody)]
#[case::of_a_company("echo internal", "https://github.acme.com/web/settings", Readers::Company)]
#[case::private("echo private", "https://github.com/acme/settings.git", Readers::Invited)]
#[case::signed_out("echo 'gh auth login' >&2; exit 4", "https://github.com/acme/settings.git", Readers::Unknown)]
#[case::another_answer("echo null", "https://github.com/acme/settings.git", Readers::Unknown)]
#[case::elsewhere("echo public", "https://gitlab.com/acme/settings.git", Readers::Unknown)]
#[case::folder("echo public", "/srv/settings.git", Readers::Unknown)]
fn given_repository_when_asking_who_can_read_it_then_nothing_is_guessed(
    #[case] script: &str,
    #[case] address: &str,
    #[case] expected: Readers,
) {
    // Given
    let place = place(script);

    // When
    let readers = place.github().readers(address);

    // Then
    assert_eq!(readers, expected);
}
