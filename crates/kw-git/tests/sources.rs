//! Which source files there are before and after a change, and what is in them.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::{Path, PathBuf};

use kw_core::path::CanonicalPath;
use kw_core::source_control::Scope;
use kw_git::{SourceFile, SystemGit, Version};
use rstest::rstest;
use support::{World, git, git_adapter, write};

struct Repo {
    _world: World,
    root: PathBuf,
    git: SystemGit,
}

/// `same.py`, `twin.py` with the same content, `edited.py`, and `gone.py` are committed. The branch is `topic`.
fn repo() -> Repo {
    let world = World::new();
    let root = world.monorepo("app");
    let repo = Repo { _world: world, root, git: git_adapter() };
    repo.git(&["switch", "-qc", "topic"]);
    [("src/same.py", "same\n"), ("src/twin.py", "same\n"), ("edited.py", "old\n"), ("gone.py", "gone\n")]
        .iter()
        .for_each(|(path, content)| repo.write(path, content));
    repo.commit_all("one");
    repo
}

fn is_python(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == "py")
}

impl Repo {
    fn dir(&self) -> CanonicalPath {
        CanonicalPath::new(&self.root).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.root, args)
    }

    fn write(&self, path: &str, content: &str) {
        write(&self.root.join(path), content);
    }

    fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", message]);
    }

    fn change(&self) {
        self.write("edited.py", "new\n");
        self.write("added.py", "added\n");
        std::fs::remove_file(self.root.join("gone.py")).unwrap();
    }

    fn content(&self, path: &Path, version: Option<&Version>) -> String {
        let Some(version) = version else { return "-".into() };
        let content = self.git.contents(&self.dir(), &[(path, version)], 100).unwrap().remove(0);
        content.map_or("-".into(), |content| String::from_utf8(content).unwrap().trim().to_owned())
    }

    /// `path before after` for what has changed, only the path for the others.
    fn list(&self, scope: Option<&Scope>) -> Vec<String> {
        let line = |file: SourceFile| {
            let versions = [file.before.as_ref(), file.after.as_ref()].map(|it| self.content(&file.path, it));
            let path = file.path.display();
            if file.is_changed() { format!("{path} {}", versions.join(" ")) } else { path.to_string() }
        };
        self.git.sources(&self.dir(), scope, is_python).unwrap().into_iter().map(line).collect()
    }
}

#[rstest]
#[case::uncommitted(Scope::Uncommitted, false)]
#[case::since(Scope::Since(Some("main".into())), false)]
#[case::commit(Scope::Commit("HEAD".into()), true)]
fn given_changed_files_when_listing_sources_then_each_has_the_content_of_both_sides(
    #[case] scope: Scope,
    #[case] is_committed: bool,
) {
    // Given
    let repo = repo();
    repo.git(&["branch", "-f", "main", "topic"]);
    repo.change();
    is_committed.then(|| repo.commit_all("two"));

    // When
    let files = repo.list(Some(&scope));

    // Then
    let expected = ["added.py - added", "edited.py old new", "gone.py gone -", "src/same.py", "src/twin.py"];
    assert_eq!(files, expected);
}

#[test]
fn given_changed_files_when_comparing_nothing_then_the_files_are_those_on_disk() {
    // Given
    let repo = repo();
    repo.change();
    repo.commit_all("two");

    // When
    let files = repo.list(None);

    // Then
    assert_eq!(files, ["added.py", "edited.py", "src/same.py", "src/twin.py"]);
}

#[test]
fn given_repository_without_commits_when_listing_sources_then_everything_is_new() {
    // Given
    let repo = repo();
    repo.git(&["checkout", "-q", "--orphan", "empty"]);

    // When
    let files = repo.list(Some(&Scope::Uncommitted));

    // Then
    assert_eq!(files, ["edited.py - old", "gone.py - gone", "src/same.py - same", "src/twin.py - same"]);
}

#[test]
fn given_files_that_cannot_be_read_when_asking_for_contents_then_the_others_are_there_in_their_order() {
    // Given
    let repo = repo();
    repo.write("large.py", &"x".repeat(101));
    repo.commit_all("large");
    std::os::unix::fs::symlink("/etc/hosts", repo.root.join("link.py")).unwrap();
    let of = |path: &str| Version::Stored(repo.git(&["rev-parse", &format!("HEAD:{path}")]));
    let (same, large) = (of("src/same.py"), of("large.py"));
    let ask = [
        ("src/same.py", &same),
        ("large.py", &large),
        ("large.py", &Version::Disk),
        ("link.py", &Version::Disk),
        ("missing.py", &Version::Disk),
        ("src/twin.py", &same),
        ("edited.py", &Version::Disk),
    ]
    .map(|(path, version)| (Path::new(path), version));

    // When
    let contents = repo.git.contents(&repo.dir(), &ask, 100).unwrap();

    // Then
    let same = Some(b"same\n".to_vec());
    assert_eq!(contents, [same.clone(), None, None, None, None, same, Some(b"old\n".to_vec())]);
}
