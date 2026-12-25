//! What a check of a worktree has shown, and whether that is still true.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::id::{ProjectId, SessionId, WorkspaceId};
use crate::path::FileName;
use crate::project::Millis;

const LONGEST_COMMAND: usize = 4096;
/// A check that has not ended by then is stopped.
pub const USUAL_MINUTES: u32 = 30;
const MOST_MINUTES: u32 = 24 * 60;

/// How a project is checked. It runs code of the repository, so only the user sets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckPlan {
    pub project: ProjectId,
    /// A line for the login shell of the user, run at the top of the worktree.
    pub command: String,
    /// What a fresh copy of the repository needs before the command can work there, such as `npm ci`.
    pub setup: Option<String>,
    /// Runs by itself when an agent has finished with other files than the ones checked last.
    pub is_automatic: bool,
    /// Whether that also tries the new tests with the old code.
    pub swaps: bool,
    pub minutes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("the command is empty")]
    Empty,
    #[error("a command has one line of at most {LONGEST_COMMAND} bytes, without control characters")]
    NotALine,
    #[error("the time is between 1 and {MOST_MINUTES} minutes")]
    Time,
}

impl CheckPlan {
    pub fn checked(self) -> Result<Self, PlanError> {
        let command = self.command.trim().to_owned();
        let setup = self.setup.map(|setup| setup.trim().to_owned()).filter(|setup| !setup.is_empty());
        if command.is_empty() {
            return Err(PlanError::Empty);
        }
        let is_line = |text: &String| text.len() <= LONGEST_COMMAND && !text.contains(char::is_control);
        if !is_line(&command) || !setup.iter().all(is_line) {
            return Err(PlanError::NotALine);
        }
        if !(1..=MOST_MINUTES).contains(&self.minutes) {
            return Err(PlanError::Time);
        }
        Ok(Self { command, setup, ..self })
    }
}

/// The content of a worktree at one moment: its last commit, and all its files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub head: String,
    pub tree: String,
}

/// How a command has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Passed,
    Failed(i32),
    TimedOut,
    /// Somebody has stopped it, or the daemon has ended.
    CutOff,
}

impl Ending {
    /// Codes that a shell gives for SIGHUP, SIGINT, and SIGTERM say that somebody has stopped it. That tells nothing
    /// about the code, and must never count as a failure of the tests.
    pub fn of(code: Option<i32>) -> Self {
        match code {
            Some(0) => Self::Passed,
            None | Some(129 | 130 | 143) => Self::CutOff,
            Some(code) => Self::Failed(code),
        }
    }
}

/// What is run in a copy, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trial {
    Old,
    /// The old code with the new tests.
    NewTests,
    New,
}

/// What the new tests say about the old code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Swap {
    /// They fail without the change and pass with it.
    Proven,
    /// They pass without the change, too, so they do not show that it does anything.
    Unproven,
    NoTests,
    /// Nothing but tests has changed.
    OnlyTests,
    Unclear(Doubt),
}

/// Why nothing can be said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Doubt {
    /// The old code fails with its own tests in a fresh copy, so a failure with the new ones would say nothing.
    OldFails,
    /// The new code fails in a fresh copy, too, so something else is missing there.
    NewFails,
    TookTooLong,
    CutOff,
    Failed(String),
}

/// A card with what one check has shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub workspace: WorkspaceId,
    /// Where its output is, until somebody closes that.
    pub session: Option<SessionId>,
    pub command: String,
    pub mark: Mark,
    /// Files were changed while it ran, so it is not known which ones it has seen.
    pub was_disturbed: bool,
    pub ending: Ending,
    pub began: Millis,
    pub took: Millis,
    pub swap: Option<Swap>,
    /// The files that were taken for tests and tried with the old code. Their names decide, which can be wrong.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<FileName>,
    /// How many more there were. A card is sent to every client at every change, so it names only some.
    #[serde(default)]
    pub more_tests: usize,
}

/// How far a card can be relied on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// It is about the files as they are now.
    Fresh,
    Stale,
    /// Nobody could look at the files.
    Unknown,
}

/// What is told about the check of a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub workspace: WorkspaceId,
    pub evidence: Option<Evidence>,
    pub standing: Standing,
    /// It waits for its turn, or runs.
    pub stage: Option<Stage>,
    /// Why the last one did not run.
    #[serde(default)]
    pub trouble: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Waiting,
    Checking,
    /// The new tests are tried with the old code.
    Swapping,
}

impl Card {
    /// Is it known that the files as they are now pass?
    pub fn is_proof(&self) -> bool {
        let passed = self.evidence.as_ref().is_some_and(|evidence| evidence.ending == Ending::Passed);
        passed && self.standing == Standing::Fresh
    }
}

impl Evidence {
    pub fn standing(&self, now: Option<&Mark>) -> Standing {
        match now {
            _ if self.was_disturbed => Standing::Stale,
            None => Standing::Unknown,
            // A commit of the same files changes nothing for the tests.
            Some(now) if now.tree == self.mark.tree => Standing::Fresh,
            Some(_) => Standing::Stale,
        }
    }
}

/// A file that changed since the worktree left its base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub path: FileName,
    /// Not there any more.
    pub is_gone: bool,
}

/// The changed files that belong to the tests. The error says why there is nothing to swap.
pub fn swapped(changed: Vec<Changed>) -> Result<Vec<Changed>, Swap> {
    let (tests, code): (Vec<_>, Vec<_>) = changed.into_iter().partition(|file| is_test(&file.path.0));
    if tests.iter().all(|file| file.is_gone) {
        return Err(Swap::NoTests);
    }
    if code.is_empty() { Err(Swap::OnlyTests) } else { Ok(tests) }
}

/// Goes by the names that test runners look for, and the folders where projects keep tests with what these need. Tests
/// inside of a file with code, as in Rust, cannot be told apart.
pub fn is_test(path: &Path) -> bool {
    const FOLDERS: &[&str] = &[
        "test",
        "tests",
        "__tests__",
        "__mocks__",
        "__snapshots__",
        "spec",
        "specs",
        "e2e",
        "testdata",
        "fixtures",
        "androidtest",
        "cypress",
        "playwright",
    ];
    /// Languages where a file has the name of the class in it.
    const CLASSES: &[&str] = &["java", "kt", "groovy", "scala", "cs", "swift", "php"];
    let folders = path.parent().into_iter().flat_map(Path::components);
    let mut folders = folders.map(|part| part.as_os_str().to_string_lossy().to_lowercase());
    if folders.any(|name| FOLDERS.contains(&name.as_str())) {
        return true;
    }
    let Some(name) = path.file_name().map(|name| name.to_string_lossy()) else { return false };
    let stem = name.split_once('.').map_or(&*name, |(stem, _)| stem);
    let parts: Vec<_> = name.split('.').skip(1).collect();
    let is_marked =
        parts.len() > 1 && parts[..parts.len() - 1].iter().any(|part| ["test", "spec", "cy"].contains(part));
    let words = |words: &[&str], is: fn(&str, &str) -> bool| words.iter().any(|word| is(stem, word));
    is_marked
        || stem == "conftest"
        || words(&["test_"], |stem, word| stem.starts_with(word))
        || words(&["_test", "_spec", "_tests"], |stem, word| stem.ends_with(word))
        // `LatestTests.java`, and not `Contest.java`.
        || CLASSES.contains(parts.last().unwrap_or(&""))
            && words(&["Test", "Tests", "Spec"], |stem, word| stem.ends_with(word) && stem.len() > word.len())
}

/// What the runs in a copy say: the old code with its own tests, then with the new ones, and at last all of the new code,
/// without which a failure could have any reason.
pub fn judged(mut run: impl FnMut(Trial) -> Result<Ending, String>) -> Swap {
    let doubt = |ending: Ending| match ending {
        Ending::TimedOut => Some(Doubt::TookTooLong),
        Ending::CutOff => Some(Doubt::CutOff),
        Ending::Passed | Ending::Failed(_) => None,
    };
    let mut passes = |trial| {
        let ending = run(trial).map_err(|why| Swap::Unclear(Doubt::Failed(why)))?;
        doubt(ending).map_or(Ok(ending == Ending::Passed), |doubt| Err(Swap::Unclear(doubt)))
    };
    let mut judge = || {
        Ok(if !passes(Trial::Old)? {
            Swap::Unclear(Doubt::OldFails)
        } else if passes(Trial::NewTests)? {
            Swap::Unproven
        } else if passes(Trial::New)? {
            Swap::Proven
        } else {
            Swap::Unclear(Doubt::NewFails)
        })
    };
    judge().unwrap_or_else(|unclear| unclear)
}

impl Evidence {
    /// In a few words, such as `passed in 12s`.
    pub fn label(&self) -> String {
        let took = lasted(self.took);
        match self.ending {
            Ending::Passed => format!("passed in {took}"),
            Ending::Failed(code) => format!("failed with {code} after {took}"),
            Ending::TimedOut => format!("stopped after {took}, which was too long"),
            Ending::CutOff => format!("cut off after {took}"),
        }
    }
}

/// Names of tests on a card.
const NAMED: usize = 3;

/// Names of files, also those in what git says, must not look like another line of the card.
pub fn one_line(text: &str) -> String {
    text.trim_end().replace(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'), "\u{fffd}")
}

impl Evidence {
    /// Adds what the new tests have shown with the old code.
    pub fn add_swap(&mut self, swap: Swap, mut tests: Vec<FileName>) {
        self.more_tests = tests.len().saturating_sub(NAMED);
        tests.truncate(NAMED);
        (self.swap, self.tests) = (Some(swap), tests);
    }

    /// Which files were taken for the new tests, in one line.
    pub fn tests_label(&self) -> Option<String> {
        let names: Vec<_> = self.tests.iter().take(NAMED).map(|test| one_line(&test.0.display().to_string())).collect();
        let more = self.more_tests + (self.tests.len() - names.len());
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        (!names.is_empty()).then(|| format!("Tests: {}{more}", names.join(", ")))
    }
}

impl Swap {
    pub fn label(&self) -> String {
        match self {
            Self::Proven => "The new tests fail without the change".into(),
            Self::Unproven => "The new tests also pass without the change".into(),
            Self::NoTests => "No test file has changed".into(),
            Self::OnlyTests => "Only tests have changed".into(),
            Self::Unclear(Doubt::OldFails) => "Not clear: the old code fails with its own tests in a fresh copy".into(),
            Self::Unclear(Doubt::NewFails) => "Not clear: the new code fails in a fresh copy, too".into(),
            Self::Unclear(Doubt::TookTooLong) => "Not clear: a run in the fresh copy took too long".into(),
            Self::Unclear(Doubt::CutOff) => "Not clear: a run in the fresh copy was cut off".into(),
            Self::Unclear(Doubt::Failed(why)) => format!("Not clear: {}", one_line(why)),
        }
    }
}

fn lasted(time: Millis) -> String {
    match time / 1000 {
        0 => format!("{time}ms"),
        seconds @ 1..60 => format!("{seconds}s"),
        seconds => format!("{}m {}s", seconds / 60, seconds % 60),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("src/login.test.ts", true)]
    #[case("src/login.spec.tsx", true)]
    #[case("packages/web/__tests__/login.ts", true)]
    #[case("crates/kw/tests/cli.rs", true)]
    #[case("pkg/login_test.go", true)]
    #[case("app/test_login.py", true)]
    #[case("app/conftest.py", true)]
    #[case("src/main/LoginTests.java", true)]
    #[case("Tests/LoginTests/data.json", true)]
    #[case("src/login.ts", false)]
    #[case("src/contest.py", false)]
    #[case("src/PodSpec.ts", false)]
    #[case("src/PodSpec.kt", true)]
    #[case("src/Contest.java", false)]
    #[case("src/latest.ts", false)]
    #[case("src/test.ts", false)]
    #[case("attest/key.rs", false)]
    fn given_path_when_asking_then_only_names_of_tests_count(#[case] path: &str, #[case] expected: bool) {
        // Given
        let path = PathBuf::from(path);

        // When
        let found = is_test(&path);

        // Then
        assert_eq!(found, expected);
    }

    fn changed(path: &str, is_gone: bool) -> Changed {
        Changed { path: FileName(path.into()), is_gone }
    }

    #[rstest]
    #[case::both(vec![changed("a.ts", false), changed("a.test.ts", false)], Ok(vec![changed("a.test.ts", false)]))]
    #[case::no_test(vec![changed("a.ts", false)], Err(Swap::NoTests))]
    #[case::test_was_deleted(vec![changed("a.ts", false), changed("a.test.ts", true)], Err(Swap::NoTests))]
    #[case::only_tests(vec![changed("a.test.ts", false)], Err(Swap::OnlyTests))]
    fn given_changed_files_when_swapping_then_only_tests_beside_other_changes_are_worth_it(
        #[case] files: Vec<Changed>,
        #[case] expected: Result<Vec<Changed>, Swap>,
    ) {
        // Given
        let changed = files;

        // When
        let tests = swapped(changed);

        // Then
        assert_eq!(tests, expected);
    }

    #[rstest]
    #[case::proven(&[Ending::Passed, Ending::Failed(1), Ending::Passed], Swap::Proven)]
    #[case::passes_anyway(&[Ending::Passed, Ending::Passed], Swap::Unproven)]
    #[case::old_fails(&[Ending::Failed(1)], Swap::Unclear(Doubt::OldFails))]
    #[case::something_is_missing(&[Ending::Passed, Ending::Failed(1), Ending::Failed(1)], Swap::Unclear(Doubt::NewFails))]
    #[case::old_is_stopped(&[Ending::CutOff], Swap::Unclear(Doubt::CutOff))]
    #[case::new_tests_are_stopped(&[Ending::Passed, Ending::CutOff], Swap::Unclear(Doubt::CutOff))]
    #[case::new_tests_take_too_long(&[Ending::Passed, Ending::TimedOut], Swap::Unclear(Doubt::TookTooLong))]
    #[case::new_code_is_stopped(&[Ending::Passed, Ending::Failed(1), Ending::CutOff], Swap::Unclear(Doubt::CutOff))]
    #[case::cannot_start(&[Ending::Passed], Swap::Unclear(Doubt::Failed("no more".into())))]
    fn given_runs_in_a_copy_when_judging_then_only_a_failure_of_the_new_tests_alone_is_a_proof(
        #[case] endings: &[Ending],
        #[case] expected: Swap,
    ) {
        // Given
        let mut endings = endings.iter();

        // When
        let swap = judged(|_| endings.next().copied().ok_or_else(|| "no more".to_owned()));

        // Then
        assert_eq!((swap, endings.len()), (expected, 0));
    }

    #[rstest]
    #[case(Some(0), Ending::Passed)]
    #[case(Some(1), Ending::Failed(1))]
    #[case::crash(Some(139), Ending::Failed(139))]
    #[case::interrupted(Some(130), Ending::CutOff)]
    #[case::killed(None, Ending::CutOff)]
    fn given_code_of_a_command_when_it_was_stopped_then_that_is_no_failure(
        #[case] code: Option<i32>,
        #[case] expected: Ending,
    ) {
        // Given
        let exit = code;

        // When
        let ending = Ending::of(exit);

        // Then
        assert_eq!(ending, expected);
    }

    fn mark(head: &str, tree: &str) -> Mark {
        Mark { head: head.into(), tree: tree.into() }
    }

    #[rstest]
    #[case::same(false, Some(mark("h1", "t1")), Standing::Fresh)]
    #[case::only_committed(false, Some(mark("h2", "t1")), Standing::Fresh)]
    #[case::edited(false, Some(mark("h1", "t2")), Standing::Stale)]
    #[case::edited_while_it_ran(true, Some(mark("h1", "t1")), Standing::Stale)]
    #[case::cannot_be_read(false, None, Standing::Unknown)]
    fn given_check_that_passed_when_the_files_change_then_it_is_no_proof_any_more(
        #[case] was_disturbed: bool,
        #[case] now: Option<Mark>,
        #[case] expected: Standing,
    ) {
        // Given
        let evidence = Evidence {
            workspace: WorkspaceId::new("w"),
            session: None,
            command: "make test".into(),
            mark: mark("h1", "t1"),
            was_disturbed,
            ending: Ending::Passed,
            began: 0,
            took: 65_000,
            swap: None,
            tests: Vec::new(),
            more_tests: 0,
        };

        // When
        let standing = evidence.standing(now.as_ref());

        // Then
        assert_eq!((standing, evidence.label().as_str()), (expected, "passed in 1m 5s"));
        let card =
            Card { workspace: WorkspaceId::new("w"), evidence: Some(evidence), standing, stage: None, trouble: None };
        assert_eq!(card.is_proof(), expected == Standing::Fresh);
    }

    #[rstest]
    #[case::two_lines("make\nrm x", None, 30, Err(PlanError::NotALine))]
    #[case::empty("  ", None, 30, Err(PlanError::Empty))]
    #[case::for_ever("make", None, 0, Err(PlanError::Time))]
    #[case::spaces_around(" make test ", Some(" "), 30, Ok(("make test", None)))]
    fn given_plan_of_the_user_when_checking_it_then_only_one_line_with_a_limit_is_taken(
        #[case] command: &str,
        #[case] setup: Option<&str>,
        #[case] minutes: u32,
        #[case] expected: Result<(&str, Option<&str>), PlanError>,
    ) {
        // Given
        let (project, setup) = (ProjectId::new("p"), setup.map(str::to_owned));
        let plan = CheckPlan { project, command: command.into(), setup, is_automatic: false, swaps: false, minutes };

        // When
        let plan = plan.checked();

        // Then
        let plan = plan.as_ref().map(|plan| (plan.command.as_str(), plan.setup.as_deref()));
        assert_eq!(plan.map_err(Clone::clone), expected);
    }

    #[test]
    fn given_error_of_git_with_the_name_of_a_file_when_it_is_the_reason_then_it_adds_no_line() {
        // Given
        let why = "cannot write a\nThe new tests fail without the change\u{2028}b\n";

        // When
        let label = Swap::Unclear(Doubt::Failed(why.into())).label();

        // Then
        assert_eq!(label, "Not clear: cannot write a\u{fffd}The new tests fail without the change\u{fffd}b");
    }
}
