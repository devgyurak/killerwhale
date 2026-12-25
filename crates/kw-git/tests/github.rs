//! Asks a program that stands in for `gh`. Nobody's account is used.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use kw_app::ports::{NewPull, PullError, PullRequests};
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
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    let home = place.path("");
    let start = format!("#!/bin/sh\ncd '{}'\nprintf '%s\\n' \"$@\" >> args\nenv > env\n", home.display());
    std::fs::write(&program, start + script).unwrap();
    std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755)).unwrap();
    place
}

impl Place {
    fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(relative)
    }

    fn github(&self) -> GitHub {
        let path = format!("{}:/usr/bin:/bin", self.path("tools").display());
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

fn new_pull() -> NewPull {
    NewPull {
        owner: "me".into(),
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
    let found = place.github().of_branch(&forge(), "me", "--web", Some("c1")).unwrap();

    // Then
    assert_eq!(found.map(|one| one.number), Some(7));
    let args = place.args();
    assert_eq!(args[..4], ["pr", "list", "--repo=github.com/acme/shop", "--head=--web"]);
    let env = std::fs::read_to_string(place.path("env")).unwrap();
    assert!(env.contains("GH_PROMPT_DISABLED=1") && !env.contains("GIT_DIR="), "{env}");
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
    let result = place.github().of_branch(&forge(), "acme", "fix", None);

    // Then
    assert_eq!(result.unwrap_err(), expected);
}

#[test]
fn given_rate_limit_when_asking_again_then_github_is_left_alone() {
    // Given
    let place = place("echo 'API rate limit exceeded for user' >&2\nexit 1\n");
    let github = place.github();

    // When
    let results = [(); 2].map(|()| github.of_branch(&forge(), "acme", "fix", None).unwrap_err());

    // Then
    assert_eq!(results, [PullError::RateLimited, PullError::RateLimited]);
    assert_eq!(place.args().iter().filter(|arg| *arg == "list").count(), 1);
}

#[test]
fn given_no_gh_when_asking_then_that_is_told() {
    // Given
    let place = place("");
    std::fs::remove_file(place.path("tools/gh")).unwrap();

    // When
    let result = place.github().of_branch(&forge(), "acme", "fix", None);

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
