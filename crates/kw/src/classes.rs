//! Classes of a worktree: `kw classes`, and the process that reads them for the daemon.
//!
//! Reading takes a lot of memory for a moment, and the parsers are C code that gets whatever is in a repository. In a
//! process of its own both end with the answer.

use std::collections::{BTreeSet, HashSet};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::Duration;

use kw_app::api::{Look, Reply, Request};
use kw_app::ports::ClassReader;
use kw_classes::{File, LARGEST_FILE, Language, Patient, Projects, link};
use kw_core::classes::{
    Change, Class, ClassAnswer, ClassChange, ClassMap, ClassName, ClassQuery, ClassReport, MOST_CLASSES, MemberChange,
    Relation, RelationChange, RelationKind, around, compare,
};
use kw_core::path::CanonicalPath;
use kw_core::source_control::Scope;
use kw_git::{SourceFile, SystemGit, Version};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::{Deserialize, Serialize};

use crate::{App, Result};

/// Long enough for tens of thousands of files on a slow disk.
const TIMEOUT: Duration = Duration::from_secs(60);
/// Larger answers are not the changes of a person.
const MOST_OUTPUT: u64 = 64 * 1024 * 1024;
/// Files that are read. The ones nearest to the changes come first.
const MOST_SOURCES: usize = 30_000;
const MOST_THREADS: usize = 4;
/// Files that one thread takes at a time, whose text it asks git for together.
const BATCH: usize = 64;

#[derive(Serialize, Deserialize)]
struct Question {
    worktree: CanonicalPath,
    query: ClassQuery,
}

/// Starts this program again for each question.
pub struct ClassProcess {
    program: PathBuf,
    timeout: Duration,
    /// One at a time: each takes several cores.
    turn: Mutex<()>,
}

impl ClassProcess {
    pub fn new(program: PathBuf) -> Self {
        Self { program, timeout: TIMEOUT, turn: Mutex::new(()) }
    }
}

fn end(child: &mut Child) {
    if let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
        // It has not been waited for, so the number is still its own. Its git ends as soon as
        // nobody reads what it writes.
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let _ = child.wait();
}

impl ClassReader for ClassProcess {
    fn classes(&self, worktree: &CanonicalPath, query: &ClassQuery) -> Result<ClassAnswer, String> {
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        let question = Question { worktree: worktree.clone(), query: query.clone() };
        let question = serde_json::to_vec(&question).map_err(|e| e.to_string())?;
        let mut command = Command::new(&self.program);
        command.arg("read-classes").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0);
        let mut child = command.spawn().map_err(|e| format!("cannot start {}: {e}", self.program.display()))?;
        let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            end(&mut child);
            return Err("no pipes to the process that reads the classes".into());
        };
        let (sender, answer) = mpsc::channel();
        std::thread::spawn(move || {
            // Without a question it ends, which shows in its answer.
            let _ = input.write_all(&question);
            drop(input);
            let mut bytes = Vec::new();
            let result = output.take(MOST_OUTPUT + 1).read_to_end(&mut bytes).map(|_| bytes);
            // Nobody listens any more once the time is up.
            let _ = sender.send(result);
        });
        let answer = answer.recv_timeout(self.timeout);
        end(&mut child);
        let bytes = answer.map_err(|_| "reading the classes took too long")?.map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MOST_OUTPUT {
            return Err("there are too many classes to show".into());
        }
        serde_json::from_slice::<Result<ClassAnswer, String>>(&bytes)
            .map_err(|_| "the process that reads the classes ended without an answer; one of the files may break it")?
    }
}

/// `kw read-classes`: takes a question from its input and prints the answer.
pub fn answer() -> Result<()> {
    // The window and the agents go first.
    let _ = rustix::process::nice(5);
    let mut question = Vec::new();
    std::io::stdin().lock().read_to_end(&mut question)?;
    let question: Question = serde_json::from_slice(&question)?;
    let answer = find(&question).map_err(|e| e.to_string());
    let mut output = std::io::stdout().lock();
    output.write_all(&serde_json::to_vec(&answer)?)?;
    Ok(output.flush()?)
}

fn wants(path: &Path) -> bool {
    path.to_str().is_some_and(|path| Language::of(path).is_some() || Projects::is_manifest(path))
}

/// Changed files first, then those that share the most folders with one. The number is of those that are left out.
fn nearest(mut files: Vec<SourceFile>, most: usize) -> (Vec<SourceFile>, u32) {
    let left_out = files.len().saturating_sub(most);
    if left_out > 0 {
        let changed = files.iter().filter(|file| file.is_changed());
        let folders: HashSet<PathBuf> =
            changed.flat_map(|file| file.path.ancestors().skip(1).map(Path::to_path_buf)).collect();
        let shared = |file: &SourceFile| {
            let own = file.path.ancestors().skip(1).find(|folder| folders.contains(*folder));
            own.map_or(0, |folder| folder.components().count())
        };
        files.sort_by_cached_key(|file| (!file.is_changed(), std::cmp::Reverse(shared(file))));
        files.truncate(most);
        files.sort_by(|a, b| a.path.cmp(&b.path));
    }
    (files, u32::try_from(left_out).unwrap_or(u32::MAX))
}

/// What is in one version of a file.
enum Text {
    Source(Box<File>),
    Manifest(String, String),
}

/// Reads and parses these versions on several threads. The places are those of the list.
fn parsed(git: &SystemGit, worktree: &CanonicalPath, versions: &[(&Path, &Version)]) -> Result<Vec<Option<Text>>> {
    let text = |patient: &mut Patient, path: &Path, bytes: Option<Vec<u8>>| {
        let (path, bytes) = (path.to_str()?, bytes?);
        if Projects::is_manifest(path) {
            return Some(Text::Manifest(path.to_owned(), String::from_utf8_lossy(&bytes).into_owned()));
        }
        patient.read(path, bytes).map(|file| Text::Source(Box::new(file)))
    };
    let next = AtomicUsize::new(0);
    let work = || {
        let (mut done, mut patient) = (Vec::new(), Patient::default());
        loop {
            let at = next.fetch_add(BATCH, Ordering::Relaxed);
            let Some(batch) = versions.get(at..).map(|rest| &rest[..rest.len().min(BATCH)]).filter(|it| !it.is_empty())
            else {
                return Ok(done);
            };
            let contents = git.contents(worktree, batch, LARGEST_FILE as u64).map_err(|e| e.to_string())?;
            let texts = batch.iter().zip(contents).map(|((path, _), bytes)| text(&mut patient, path, bytes));
            done.extend(texts.enumerate().map(|(index, text)| (at + index, text)));
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS);
    let done: Vec<Result<_, String>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let ended = |worker: std::thread::ScopedJoinHandle<'_, _>| worker.join();
        workers.into_iter().map(|it| ended(it).unwrap_or_else(|_| Err("a parser failed".into()))).collect()
    });
    let mut all: Vec<_> = versions.iter().map(|_| None).collect();
    for part in done {
        for (at, text) in part? {
            all[at] = text;
        }
    }
    Ok(all)
}

fn linked<'t>(texts: impl Iterator<Item = &'t Text>) -> ClassMap {
    let (mut projects, mut files) = (Projects::default(), Vec::new());
    for text in texts {
        match text {
            Text::Source(file) => files.push(&**file),
            Text::Manifest(path, content) => projects.add(path, content),
        }
    }
    link(&files, &projects)
}

fn find(question: &Question) -> Result<ClassAnswer> {
    find_with(&SystemGit::default(), question)
}

fn find_with(git: &SystemGit, question: &Question) -> Result<ClassAnswer> {
    let scope = match &question.query {
        ClassQuery::Changes(scope) | ClassQuery::ChangesIn { scope, .. } => Some(scope),
        ClassQuery::Around(_) | ClassQuery::Names => None,
    };
    let files = git.sources(&question.worktree, scope, wants)?;
    if scope.is_some() && !files.iter().any(SourceFile::is_changed) {
        return Ok(ClassAnswer::Report(Box::default())); // most of the time, and not worth reading every file for
    }
    let (files, unread) = nearest(files, MOST_SOURCES);
    let after: Vec<_> = files.iter().filter_map(|file| Some((file.path.as_path(), file.after.as_ref()?))).collect();
    // What stayed the same is parsed only once.
    let changed = files.iter().filter(|file| file.is_changed());
    let before: Vec<_> = changed.filter_map(|file| Some((file.path.as_path(), file.before.as_ref()?))).collect();
    let texts = parsed(git, &question.worktree, &[&after[..], &before[..]].concat())?;
    let (new, old) = texts.split_at(after.len());
    let map = linked(new.iter().flatten());

    let changed: HashSet<_> = files.iter().filter(|file| file.is_changed()).map(|file| &*file.path).collect();
    let mut before_it = HashSet::new();
    let changes = match &question.query {
        ClassQuery::Names => {
            let names = map.classes.into_iter().map(|class| {
                let Class { id, name, space, kind, .. } = class;
                ClassName { id, name, space, kind }
            });
            return Ok(ClassAnswer::Names(names.collect()));
        }
        ClassQuery::Around(ids) => around(&map, &ids.iter().cloned().collect()),
        ClassQuery::Changes(_) | ClassQuery::ChangesIn { .. } => {
            let same = after.iter().zip(new).filter(|((path, _), _)| !changed.contains(path));
            let old = linked(same.map(|(_, text)| text).chain(old).flatten());
            let mut changes = compare(&old, &map);
            if let ClassQuery::ChangesIn { paths, .. } = &question.query {
                let paths: BTreeSet<_> = paths.iter().cloned().collect();
                changes.keep_paths(&paths);
            }
            let is_changed = |class: &&ClassChange| class.change != Change::Same;
            let names: HashSet<_> = changes.classes.iter().filter(is_changed).map(|it| it.class.name.clone()).collect();
            // A class can have moved away from a file that is still there. One that the file still has is another one of that
            // name, or shown with it.
            let of = |class: &Class| (class.name.clone(), class.space.clone());
            let in_files = |class: &Class| class.places.iter().map(|place| (of(class), place.path.clone())).collect();
            let now: HashSet<_> = map.classes.iter().flat_map::<Vec<_>, _>(in_files).collect();
            let old = old.classes.iter().filter(|class| names.contains(&class.name));
            let left = old.flat_map::<Vec<_>, _>(in_files);
            before_it.extend(left.filter(|left| !now.contains(left)).map(|(_, path)| path));
            changes
        }
    };
    let mut report = ClassReport { changes, unread, ..ClassReport::default() };
    // Also those that are left out below: their number is told, too.
    let shown: HashSet<_> = report
        .changes
        .classes
        .iter()
        .filter(|class| class.change != Change::Same || !class.members.is_empty())
        .flat_map(|class| class.class.places.iter().map(|place| &place.path))
        .chain(before_it.iter().filter(|path| changed.contains(path.as_path())))
        .filter_map(|path| path.to_str())
        .collect();
    // What is missing in the old text of a file would be missing among what was removed. Each file once.
    let broken: BTreeSet<_> = new
        .iter()
        .chain(old.iter())
        .filter_map(|text| match text.as_ref()? {
            Text::Source(file) if file.is_given_up() || file.has_errors() && shown.contains(file.path()) => {
                Some(file.path().to_owned())
            }
            _ => None,
        })
        .collect();
    report.broken = broken.into_iter().collect();
    report.hidden = report.changes.limit(MOST_CLASSES);
    Ok(ClassAnswer::Report(Box::new(report)))
}

pub(crate) fn sign(change: Change) -> char {
    match change {
        Change::Added => '+',
        Change::Removed => '-',
        Change::Changed => '~',
        Change::Same => ' ',
    }
}

fn member_line(change: &MemberChange) -> String {
    let before = change.before.as_ref().map(|old| format!("  (was {})", old.signature())).unwrap_or_default();
    format!("  {} {}{before}", sign(change.change), change.member.signature())
}

fn relation_line(change: &RelationChange) -> String {
    format!("  {} {}", sign(change.change), relation_words(&change.relation))
}

pub(crate) fn relation_words(relation: &Relation) -> String {
    let Relation { to, kind, amount, .. } = relation;
    let verb = match kind {
        RelationKind::Extends => "extends",
        RelationKind::Implements => "implements",
        RelationKind::Holds => "holds",
        RelationKind::Uses => "uses",
    };
    let amount = amount.map(|amount| format!(" [{}]", amount.label())).unwrap_or_default();
    format!("{verb} {to}{amount}")
}

fn class_lines(class: &ClassChange, relations: &[RelationChange]) -> String {
    let own = &class.class;
    let kind = own.kind.label().map(|kind| format!("{kind} ")).unwrap_or_default();
    let place = own.places.first().map(|place| format!("  {}:{}", place.path.display(), place.first));
    let from = class.moved_from.as_ref().map(|from| format!("  moved from {from}")).unwrap_or_default();
    let head = format!("{} {kind}{}{}{from}", sign(class.change), own.id, place.unwrap_or_default());
    let members = class.members.iter().filter(|it| it.change != Change::Same).map(member_line);
    let relations = relations.iter().filter(|it| it.relation.from == own.id && it.change != Change::Same);
    std::iter::once(head).chain(members).chain(relations.map(relation_line)).collect::<Vec<_>>().join("\n")
}

fn report_lines(report: &ClassReport) -> String {
    let ClassReport { changes, hidden, unread, broken } = report;
    let is_changed = |class: &&ClassChange| {
        let of = |it: &RelationChange| it.change != Change::Same && it.relation.from == class.class.id;
        class.change != Change::Same || changes.relations.iter().any(of)
    };
    let mut parts: Vec<_> =
        changes.classes.iter().filter(is_changed).map(|class| class_lines(class, &changes.relations)).collect();
    if parts.is_empty() {
        parts.push("no class has changed".into());
    }
    parts.extend((*hidden > 0).then(|| format!("and {hidden} more classes")));
    parts
        .extend((*unread > 0).then(|| format!("{unread} files were not read; relations to their classes are missing")));
    parts.extend((!broken.is_empty()).then(|| format!("could not be read completely: {}", broken.join(", "))));
    parts.join("\n")
}

impl App {
    pub fn classes(
        &mut self,
        worktree: Option<&str>,
        since: Option<Option<String>>,
        commit: Option<String>,
    ) -> Result<()> {
        let workspace = self.workspace(worktree)?.id;
        let scope = commit.map(Scope::Commit).or(since.map(Scope::Since)).unwrap_or(Scope::Uncommitted);
        let look = Look::Classes { query: ClassQuery::Changes(scope) };
        match self.ask(&Request::Look { workspace, look })? {
            Reply::Classes(ClassAnswer::Report(report)) => self.show(&report, || report_lines(&report)),
            other => Err(format!("unexpected answer: {other:?}").into()),
        }
    }
}

#[cfg(test)]
mod tests {

    use kw_core::classes::ClassQuery;
    use rstest::rstest;

    use super::*;

    fn file(path: &str, is_changed: bool) -> SourceFile {
        let before = if is_changed { Version::Stored("1".into()) } else { Version::Disk };
        SourceFile { path: path.into(), before: Some(before), after: Some(Version::Disk) }
    }

    #[test]
    fn given_too_many_files_when_choosing_then_those_near_the_changes_stay_and_the_others_are_counted() {
        // Given
        let paths = ["a/far.py", "b/c/changed.py", "b/c/near.py", "b/other/close.py", "z.py"];
        let files = paths.map(|path| file(path, path.contains("changed"))).to_vec();

        // When
        let (kept, left_out) = nearest(files, 3);

        // Then
        let kept: Vec<_> = kept.iter().map(|file| file.path.to_str().unwrap()).collect();
        assert_eq!((kept, left_out), (vec!["b/c/changed.py", "b/c/near.py", "b/other/close.py"], 2));
    }

    fn isolated_git(root: &Path, home: &Path, args: &[&str]) {
        let mut command = Command::new("git");
        for (key, _) in std::env::vars_os().filter(|(key, _)| key.to_string_lossy().starts_with("GIT_")) {
            command.env_remove(key);
        }
        let output = command
            .current_dir(root)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn given_two_changed_files_when_asking_for_one_then_the_other_class_is_not_shown() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let git = |args: &[&str]| isolated_git(root, &home, args);
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(root.join("old.ts"), "export class Order { total() { return 1; } }\n").unwrap();
        std::fs::write(root.join("other.ts"), "export class Other { other() { return 1; } }\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "first"]);
        git(&["mv", "old.ts", "new.ts"]);
        std::fs::write(root.join("new.ts"), "export class Order { total() { return 2; } }\n").unwrap();
        std::fs::write(root.join("other.ts"), "export class Other { other() { return 2; } }\n").unwrap();
        let worktree = CanonicalPath::new(root).unwrap();
        let query = ClassQuery::ChangesIn { scope: Scope::Uncommitted, paths: vec![PathBuf::from("new.ts")] };

        // When
        let git = SystemGit::with_env(vec![
            ("HOME".into(), home.clone().into_os_string()),
            ("XDG_CONFIG_HOME".into(), home.clone().into_os_string()),
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ("GIT_CONFIG_SYSTEM".into(), "/dev/null".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ]);
        let answer = find_with(&git, &Question { worktree, query }).unwrap();

        // Then
        let ClassAnswer::Report(report) = answer else { panic!("expected a class report") };
        let names: Vec<_> = report.changes.classes.iter().map(|class| class.class.name.as_str()).collect();
        assert!(names.contains(&"Order"), "{names:?}");
        assert!(!names.contains(&"Other"), "{names:?}");
    }

    #[rstest]
    #[case::crashes("kill -SEGV $$", 60_000, "ended without an answer")]
    #[case::says_nonsense("echo nonsense", 60_000, "ended without an answer")]
    #[case::hangs("sleep 600", 200, "took too long")]
    #[case::fails(r#"cat > /dev/null; echo '{"Err":"no such commit"}'"#, 60_000, "no such commit")]
    fn given_process_that_gives_no_classes_when_asking_then_it_is_an_error_that_says_so(
        #[case] script: &str,
        #[case] timeout: u64,
        #[case] expected: &str,
    ) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("reader");
        // Linux runs no file that is open for writing. One of ours would stay open in a program that another test starts just
        // then, so another process writes it.
        let write = r#"printf '#!/bin/sh\n%s\n' "$1" > "$0" && chmod 755 "$0""#;
        assert!(Command::new("/bin/sh").args(["-c", write]).arg(&program).arg(script).status().unwrap().success());
        let reader = ClassProcess { timeout: Duration::from_millis(timeout), ..ClassProcess::new(program) };

        // When
        let answer = reader.classes(&CanonicalPath::new(dir.path()).unwrap(), &ClassQuery::Names);

        // Then
        let error = answer.unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}
