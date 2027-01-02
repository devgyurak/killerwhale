//! The changes of a working tree as a list to act on: what is where, and what may be done with it.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::git::{ChangeKind, Conflict, FileChange, Status, Submodule};
use crate::path::any_path;

/// More files of one area are counted and not listed. Source: Orca src/main/git/source-control/status/status-read.ts
pub const MOST_FILES: usize = 1000;

/// A file can be in `Changes` and in `Staged` at once, with different content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Conflicts,
    /// Not staged, with the files git does not know yet.
    Changes,
    Staged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LineCount {
    pub added: u32,
    pub removed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// From the root of the working tree.
    #[serde(with = "any_path")]
    pub path: PathBuf,
    /// Path before a rename.
    #[serde(default, with = "any_path::option")]
    pub original: Option<PathBuf>,
    pub area: Area,
    pub kind: ChangeKind,
    pub conflict: Option<Conflict>,
    pub submodule: Option<Submodule>,
    /// None when they were not counted, as for binary files.
    pub lines: Option<LineCount>,
    /// Another number means that the content may be another one.
    #[serde(default)]
    pub stamp: u64,
    /// The same for the file on the disk alone, whatever the index has.
    #[serde(default)]
    pub on_disk: u64,
}

/// One number for whatever tells contents apart.
pub fn stamp(of: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

impl ChangedFile {
    /// A submodule in which only files changed has nothing to stage out here.
    fn is_only_inside(&self) -> bool {
        self.submodule.is_some_and(|submodule| !submodule.new_commits) && self.area == Area::Changes
    }

    /// git takes a staged conflict for a solved one, so that is a decision of its own.
    pub fn can_stage(&self) -> bool {
        self.area == Area::Changes && !self.is_only_inside()
    }

    pub fn can_unstage(&self) -> bool {
        self.area == Area::Staged
    }

    /// Work inside a submodule is never thrown away from outside.
    pub fn can_discard(&self) -> bool {
        self.area == Area::Changes && self.submodule.is_none()
    }

    /// Discarding deletes the file instead of bringing an earlier version back.
    pub fn is_deleted_by_discarding(&self) -> bool {
        matches!(self.kind, ChangeKind::Untracked | ChangeKind::Added)
    }
}

/// What a view of all changes shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Uncommitted,
    /// Since the branch left this one. None means the one the worktree was made from.
    Since(Option<String>),
    /// What another branch has got since this one left it.
    Incoming(String),
    Commit(String),
}

/// What git was doing when it stopped to let somebody decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    /// `git am`
    Patches,
    Bisect,
}

impl Operation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => t!("merge"),
            Self::Rebase => t!("rebase"),
            Self::CherryPick => t!("cherry-pick"),
            Self::Revert => t!("revert"),
            Self::Patches => "git am",
            Self::Bisect => t!("bisect"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkingTree {
    /// None before the first commit.
    pub head: Option<String>,
    /// None when detached.
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub operation: Option<Operation>,
    /// Conflicts first, then changes, then what is staged.
    pub files: Vec<ChangedFile>,
    /// How many are not in `files`.
    pub left_out: u32,
}

/// Where a worktree is, compared with the branch it was made from.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Distance {
    pub base: String,
    /// Commits only this one has.
    pub ahead: u32,
    /// Commits only the base has.
    pub behind: u32,
    /// Everything since the branch left the base, committed or not.
    pub lines: LineCount,
}

/// What is known about the base that the worktree is compared with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseState {
    /// A base was compared, or no failure was reported.
    #[default]
    Known,
    /// The repository has no commits yet.
    NoCommits,
    /// There are commits, but no base could be resolved or compared.
    Unknown,
    /// Looking up or naming the base failed.
    Failed,
}

/// What a worktree has come to, in a few numbers for a list of many.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Digest {
    pub branch: Option<String>,
    pub upstream: Option<String>,
    /// Compared with the upstream.
    pub ahead: u32,
    pub behind: u32,
    pub operation: Option<Operation>,
    /// Files that are not committed, with the ones in conflict.
    pub uncommitted: u32,
    pub conflicts: u32,
    /// None when there is nothing to compare with.
    pub distance: Option<Distance>,
    /// Why a comparison is missing, when that is known. Missing from an older daemon is unknown when there is no distance.
    #[serde(default = "unreported_base")]
    pub base: BaseState,
}

fn unreported_base() -> BaseState {
    BaseState::Unknown
}

impl Digest {
    /// The first view of the changes that is worth showing, or none when there is nothing to review.
    pub fn review_scope(&self) -> Option<Scope> {
        if self.uncommitted > 0 || self.conflicts > 0 {
            return Some(Scope::Uncommitted);
        }
        let has_commits = self
            .distance
            .as_ref()
            .is_some_and(|distance| distance.ahead > 0 || distance.lines.added > 0 || distance.lines.removed > 0);
        has_commits.then_some(Scope::Since(None))
    }

    /// The commits cannot be counted because their base is missing or unrelated.
    pub fn has_unknown_base(&self) -> bool {
        self.distance.is_none() && self.base == BaseState::Unknown
    }

    /// Looking up the base failed, while the rest of the digest is still there.
    pub fn has_failed_base(&self) -> bool {
        self.distance.is_none() && self.base == BaseState::Failed
    }
}

/// A branch to start from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    /// Full name of the ref, which nothing else can be called.
    pub name: String,
    /// Of its last commit, in seconds since 1970.
    pub time: i64,
}

/// `refs/remotes/origin/main` as `origin/main`.
pub fn short_ref(name: &str) -> &str {
    let rest = name.strip_prefix("refs/heads/").or_else(|| name.strip_prefix("refs/remotes/"));
    rest.unwrap_or(name)
}

impl Branch {
    pub fn label(&self) -> &str {
        short_ref(&self.name)
    }
}

/// Which two versions of a file to compare. Commits are full object names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    /// What is staged with the file as it is.
    Unstaged,
    /// The last commit with what is staged.
    Staged,
    /// A commit with the file as it is.
    Since(String),
    /// Two commits. Without the first one everything is new.
    Between(Option<String>, String),
}

/// One version of a file. A version that could not be read is an error and never one of these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    /// There is no such file.
    Missing,
    Text(String),
    Binary,
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    pub before: Content,
    pub after: Content,
}

/// A file to throw changes away from, and what the user saw when they decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discard {
    #[serde(with = "any_path")]
    pub path: PathBuf,
    pub kind: ChangeKind,
    /// As in [`ChangedFile::on_disk`]. Somebody may have written more into the file since.
    pub on_disk: u64,
}

impl From<&ChangedFile> for Discard {
    fn from(file: &ChangedFile) -> Self {
        Self { path: file.path.clone(), kind: file.kind, on_disk: file.on_disk }
    }
}

/// Files that differ from a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSet {
    pub comparison: Comparison,
    pub files: Vec<ChangedFile>,
    pub left_out: u32,
    /// Another number means that one of the files that were left out may have changed.
    #[serde(default)]
    pub rest: u64,
}

impl ChangeSet {
    pub fn new(comparison: Comparison, mut files: Vec<ChangedFile>) -> Self {
        files.sort_by(|a, b| by_number(&a.path, &b.path));
        let left_out = u32::try_from(files.len().saturating_sub(MOST_FILES)).unwrap_or(u32::MAX);
        let others = files.iter().skip(MOST_FILES).map(|file| (&file.path, file.stamp, file.on_disk));
        let rest = stamp(others.collect::<Vec<_>>());
        files.truncate(MOST_FILES);
        Self { comparison, files, left_out, rest }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    /// The first one is what it is compared with.
    pub parents: Vec<String>,
    pub author: String,
    /// Seconds since 1970.
    pub time: i64,
    pub subject: String,
}

/// Records of `git log -z --format=%H%x1f%P%x1f%an%x1f%at%x1f%s`.
pub fn parse_log(output: &[u8]) -> Vec<Commit> {
    let commit = |record: &str| {
        let mut fields = record.splitn(5, '\x1f');
        let mut next = || fields.next().map(str::to_owned);
        let (id, parents, author, time, subject) = (next()?, next()?, next()?, next()?, next()?);
        let parents = parents.split(' ').filter(|parent| !parent.is_empty()).map(str::to_owned).collect();
        Some(Commit { id, parents, author, time: time.parse().ok()?, subject })
    };
    output.split(|byte| *byte == 0).filter_map(|record| commit(&String::from_utf8_lossy(record))).collect()
}

/// Records of `git diff --raw -z`.
pub fn parse_raw_diff(output: &[u8], counts: &HashMap<PathBuf, LineCount>) -> Option<Vec<ChangedFile>> {
    let mut files = Vec::new();
    let mut records = output.split(|byte| *byte == 0).filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        let fields: Vec<_> = record.strip_prefix(b":")?.split(|byte| *byte == b' ').collect();
        let &[_, mode, before, after, state] = &fields[..] else { return None };
        let kind = ChangeKind::from_code(*state.first()?)?;
        let mut path = crate::git::bytes_to_path(records.next()?);
        let mut original = None;
        if kind == ChangeKind::Renamed {
            original = Some(std::mem::replace(&mut path, crate::git::bytes_to_path(records.next()?)));
        }
        files.push(ChangedFile {
            lines: counts.get(&path).copied(),
            stamp: stamp((before, after)),
            on_disk: 0,
            path,
            original,
            area: Area::Changes,
            kind,
            conflict: None,
            submodule: (mode == b"160000").then(Submodule::default),
        });
    }
    Some(files)
}

/// What to do with a remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exchange {
    Fetch,
    Pull,
    /// Also the first time, which makes the branch follow the remote one.
    Push,
}

/// Lines per file, for what is staged and what is not.
#[derive(Debug, Default)]
pub struct Counts {
    pub changes: HashMap<PathBuf, LineCount>,
    pub staged: HashMap<PathBuf, LineCount>,
}

impl WorkingTree {
    pub fn new(status: Status, operation: Option<Operation>, counts: &Counts) -> Self {
        let mut files: Vec<_> = status.changes.into_iter().flat_map(|change| listed(change, counts)).collect();
        files.sort_by(|a, b| a.area.cmp(&b.area).then_with(|| by_number(&a.path, &b.path)));
        let all = files.len();
        let mut room = [MOST_FILES; 3];
        // Every area has room of its own: what is staged will be committed, so it must not disappear behind the rest.
        files.retain(|file| {
            let room = &mut room[file.area as usize];
            let fits = *room > 0;
            *room = room.saturating_sub(1);
            fits
        });
        Self {
            head: status.head,
            branch: status.branch,
            upstream: status.upstream,
            ahead: status.ahead,
            behind: status.behind,
            operation,
            left_out: u32::try_from(all - files.len()).unwrap_or(u32::MAX),
            files,
        }
    }

    /// The staged and unstaged entries of one path, keeping rename sources and without the list cap.
    pub fn for_path(status: Status, operation: Option<Operation>, counts: &Counts, path: &Path) -> Self {
        Self::for_paths(status, operation, counts, &[path.to_path_buf()])
    }

    /// The staged and unstaged entries of several paths, keeping rename sources and without the list cap.
    pub fn for_paths(status: Status, operation: Option<Operation>, counts: &Counts, paths: &[PathBuf]) -> Self {
        let Status { head, branch, upstream, ahead, behind, changes } = status;
        let all: Vec<_> = changes.into_iter().flat_map(|change| listed(change, counts)).collect();
        let wanted = |path: &Path| paths.iter().any(|wanted| wanted == path);
        let renamed: Vec<_> = all
            .iter()
            .filter(|file| file.original.as_deref().is_some_and(wanted))
            .map(|file| file.path.clone())
            .collect();
        let mut files: Vec<_> = all
            .into_iter()
            .filter(|file| {
                wanted(&file.path) || file.original.as_deref().is_some_and(wanted) || renamed.contains(&file.path)
            })
            .collect();
        files.sort_by(|a, b| a.area.cmp(&b.area).then_with(|| by_number(&a.path, &b.path)));
        Self { head, branch, upstream, ahead, behind, operation, files, left_out: 0 }
    }

    pub fn of(&self, area: Area) -> impl Iterator<Item = &ChangedFile> {
        self.files.iter().filter(move |file| file.area == area)
    }

    fn has(&self, area: Area) -> bool {
        self.of(area).next().is_some()
    }
}

fn listed(change: FileChange, counts: &Counts) -> Vec<ChangedFile> {
    let file = |area, kind, lines: Option<&LineCount>, original: Option<PathBuf>| ChangedFile {
        path: change.path.clone(),
        original,
        area,
        kind,
        conflict: change.conflict,
        submodule: change.submodule,
        lines: lines.copied(),
        stamp: stamp(&change.content),
        on_disk: 0,
    };
    if change.conflict.is_some() {
        return vec![file(Area::Conflicts, ChangeKind::Conflicted, None, None)];
    }
    // The old path belongs to the side that was renamed.
    let original = |kind: ChangeKind| change.original.clone().filter(|_| kind == ChangeKind::Renamed);
    let staged = change.staged.map(|kind| file(Area::Staged, kind, counts.staged.get(&change.path), original(kind)));
    let unstaged = change.unstaged.filter(|kind| *kind != ChangeKind::Ignored);
    let unstaged = unstaged.map(|kind| file(Area::Changes, kind, counts.changes.get(&change.path), original(kind)));
    unstaged.into_iter().chain(staged).collect()
}

/// `file2` comes before `file10`.
pub fn by_number(a: &Path, b: &Path) -> Ordering {
    let (left, right) = (a.to_string_lossy(), b.to_string_lossy());
    let (mut left, mut right) = (&*left, &*right);
    loop {
        let (Some(x), Some(y)) = (left.chars().next(), right.chars().next()) else {
            // Names that read the same can still be different.
            return left.len().cmp(&right.len()).then_with(|| a.cmp(b));
        };
        let digits = |text: &str| text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let (m, n) = (digits(left), digits(right));
        let order = if m > 0 && n > 0 {
            let (x, y) = (left[..m].trim_start_matches('0'), right[..n].trim_start_matches('0'));
            (left, right) = (&left[m..], &right[n..]);
            x.len().cmp(&y.len()).then_with(|| x.cmp(y))
        } else {
            (left, right) = (&left[x.len_utf8()..], &right[y.len_utf8()..]);
            x.to_lowercase().cmp(y.to_lowercase())
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Lines of `git diff -z --numstat`. Files without a count are binary.
pub fn parse_line_counts(output: &[u8]) -> HashMap<PathBuf, LineCount> {
    let mut counts = HashMap::new();
    let mut records = output.split(|byte| *byte == 0);
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |byte| *byte == b'\t');
        let (added, removed, path) = (fields.next(), fields.next(), fields.next());
        // For a rename the old and the new path follow as records of their own.
        let path = match path {
            Some(b"") => {
                records.next();
                records.next()
            }
            path => path,
        };
        let number = |field: Option<&[u8]>| std::str::from_utf8(field?).ok()?.parse().ok();
        if let (Some(added), Some(removed), Some(path)) = (number(added), number(removed), path) {
            counts.insert(crate::git::bytes_to_path(path), LineCount { added, removed });
        }
    }
    counts
}

/// What the main button does. Source: Orca src/shared/source-control/decisions/source-control-primary-action-decision.ts
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primary {
    Commit,
    StageAll,
    /// The first push of a branch.
    Publish,
    Push,
    Pull,
    /// Pull and then push.
    Sync,
    /// Nothing can be done now, for this reason.
    Blocked(&'static str),
}

pub fn primary(tree: &WorkingTree, has_message: bool) -> Primary {
    if tree.has(Area::Conflicts) {
        return Primary::Blocked(t!("Resolve the conflicts before committing"));
    }
    if tree.operation == Some(Operation::Patches) {
        return Primary::Blocked(t!("Finish or abort git am first"));
    }
    if tree.has(Area::Staged) {
        return if has_message { Primary::Commit } else { Primary::Blocked(t!("Enter a commit message")) };
    }
    if tree.files.iter().any(ChangedFile::can_stage) {
        return Primary::StageAll;
    }
    if tree.operation.is_some() {
        return Primary::Blocked(t!("Finish the operation in the terminal"));
    }
    match (&tree.head, &tree.branch, &tree.upstream) {
        (None, _, _) => Primary::Blocked(t!("Nothing to commit")),
        (_, None, _) => Primary::Blocked(t!("Nothing to commit, and no branch to push")),
        (_, _, None) => Primary::Publish,
        _ if tree.ahead > 0 && tree.behind > 0 => Primary::Sync,
        _ if tree.behind > 0 => Primary::Pull,
        _ if tree.ahead > 0 => Primary::Push,
        _ => Primary::Blocked(t!("Nothing to commit")),
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::git::parse_status;

    fn tree(records: &str) -> WorkingTree {
        let header = "# branch.oid abc\0# branch.head topic\0";
        let counts = Counts {
            changes: HashMap::from([("a.rs".into(), LineCount { added: 1, removed: 2 })]),
            staged: HashMap::from([("a.rs".into(), LineCount { added: 30, removed: 4 })]),
        };
        WorkingTree::new(parse_status(format!("{header}{records}").as_bytes()).unwrap(), None, &counts)
    }

    fn list(tree: &WorkingTree) -> Vec<(Area, ChangeKind, &str)> {
        tree.files.iter().map(|file| (file.area, file.kind, file.path.to_str().unwrap())).collect()
    }

    const BOTH: &str = "1 MM N... 1 1 1 a b a.rs\0";
    const CONFLICT: &str = "u UD N... 1 1 1 1 a b c gone.rs\0";
    const NEW: &str = "? new10.rs\0? new9.rs\0";
    const MOVED: &str = "2 RM N... 1 1 1 a b R90 to.rs\0from.rs\0";
    const DIRTY_SUBMODULE: &str = "1 .M S.M. 160000 160000 160000 a a lib\0";
    const MOVED_SUBMODULE: &str = "1 .M SC.. 160000 160000 160000 a a lib\0";

    #[test]
    fn given_file_with_staged_and_other_changes_when_listing_then_it_is_in_both_areas_with_its_own_counts() {
        // Given
        let tree = tree(&[NEW, BOTH, CONFLICT].concat());

        // When
        let files = list(&tree);

        // Then
        let expected = [
            (Area::Conflicts, ChangeKind::Conflicted, "gone.rs"),
            (Area::Changes, ChangeKind::Modified, "a.rs"),
            (Area::Changes, ChangeKind::Untracked, "new9.rs"),
            (Area::Changes, ChangeKind::Untracked, "new10.rs"),
            (Area::Staged, ChangeKind::Modified, "a.rs"),
        ];
        assert_eq!(files, expected);
        let added = tree.files.iter().map(|file| file.lines.map(|lines| lines.added)).collect::<Vec<_>>();
        assert_eq!(added, [None, Some(1), None, None, Some(30)]);
        assert_eq!(tree.files[0].conflict, Some(Conflict { ours: b'U'.into(), theirs: b'D'.into() }));
    }

    #[test]
    fn given_renamed_file_that_changed_again_when_listing_then_only_the_staged_side_has_the_old_name() {
        // Given
        let tree = tree(MOVED);

        // When
        let originals: Vec<_> = tree.files.iter().map(|file| (file.area, file.original.clone())).collect();

        // Then
        assert_eq!(originals, [(Area::Changes, None), (Area::Staged, Some("from.rs".into()))]);
    }

    #[test]
    fn given_more_files_than_fit_when_listing_then_what_is_staged_is_still_there() {
        // Given
        let new: String = (0..1200).map(|n| format!("? {n}.txt\0")).collect();

        // When
        let tree = tree(&[&new, BOTH].concat());

        // Then
        assert_eq!((tree.of(Area::Changes).count(), tree.of(Area::Staged).count(), tree.left_out), (1000, 1, 201));
    }

    #[rstest]
    #[case::new_file(NEW, [true, false, true])]
    #[case::conflict(CONFLICT, [false, false, false])]
    #[case::files_in_a_submodule(DIRTY_SUBMODULE, [false, false, false])]
    #[case::commit_in_a_submodule(MOVED_SUBMODULE, [true, false, false])]
    #[case::staged("1 M. N... 1 1 1 a b a.rs\0", [false, true, false])]
    fn given_listed_file_when_asking_what_can_be_done_then_nothing_can_lose_work_elsewhere(
        #[case] record: &str,
        #[case] expected: [bool; 3],
    ) {
        // Given
        let tree = tree(record);

        // When
        let file = &tree.files[0];

        // Then
        assert_eq!([file.can_stage(), file.can_unstage(), file.can_discard()], expected);
    }

    #[test]
    fn given_counts_of_git_when_parsing_then_renames_and_binary_files_are_understood() {
        // Given
        let output = b"3\t1\ta b.rs\0-\t-\tlogo.png\x002\t0\t\0old.rs\0new.rs\0";

        // When
        let mut counts: Vec<_> = parse_line_counts(output).into_iter().collect();
        counts.sort_by(|a, b| a.0.cmp(&b.0));

        // Then
        let count = |added, removed| LineCount { added, removed };
        assert_eq!(counts, [("a b.rs".into(), count(3, 1)), ("new.rs".into(), count(2, 0))]);
    }

    #[test]
    fn given_raw_diff_when_parsing_then_kinds_and_old_names_are_kept() {
        // Given
        let output = b":100644 100644 aa bb M\0a.rs\0:100644 100644 aa bb R087\0old.rs\0new.rs\0\
            :000000 160000 00 cc A\0lib\0:100644 000000 aa 00 D\0gone.rs\0";
        let counts = HashMap::from([("new.rs".into(), LineCount { added: 5, removed: 1 })]);

        // When
        let files = parse_raw_diff(output, &counts).unwrap();

        // Then
        let kinds: Vec<_> = files.iter().map(|file| file.kind).collect();
        assert_eq!(kinds, [ChangeKind::Modified, ChangeKind::Renamed, ChangeKind::Added, ChangeKind::Deleted]);
        assert_eq!((&files[1].path, &files[1].original), (&"new.rs".into(), &Some("old.rs".into())));
        assert_eq!((files[1].lines.map(|lines| lines.added), files[2].submodule.is_some()), (Some(5), true));
    }

    #[test]
    fn given_something_else_than_a_raw_diff_when_parsing_then_it_is_no_empty_list() {
        // Given
        let output = b"fatal: bad object\0";

        // When
        let files = parse_raw_diff(output, &HashMap::new());

        // Then
        assert_eq!(files, None);
    }

    #[test]
    fn given_log_when_parsing_then_the_first_commit_has_no_parent() {
        // Given
        let output = b"bb\x1faa\x1fAda\x1f1700000000\x1ffix: a | b\0aa\x1f\x1fAda\x1f1600000000\x1f\0";

        // When
        let log = parse_log(output);

        // Then
        let commit = |id: &str, parents: &[&str], time, subject: &str| Commit {
            id: id.into(),
            parents: parents.iter().map(ToString::to_string).collect(),
            author: "Ada".into(),
            time,
            subject: subject.into(),
        };
        assert_eq!(log, [commit("bb", &["aa"], 1_700_000_000, "fix: a | b"), commit("aa", &[], 1_600_000_000, "")]);
    }

    #[rstest]
    #[case::staged(BOTH, None, true, Primary::Commit)]
    #[case::staged_without_message(BOTH, None, false, Primary::Blocked(t!("Enter a commit message")))]
    #[case::conflict_too(&[BOTH, CONFLICT].concat(), None, true, Primary::Blocked(t!("Resolve the conflicts before committing")))]
    #[case::only_new_files(NEW, None, true, Primary::StageAll)]
    #[case::nothing_can_be_staged(DIRTY_SUBMODULE, None, false, Primary::Publish)]
    #[case::no_upstream("", None, false, Primary::Publish)]
    #[case::ahead("", Some((2, 0)), false, Primary::Push)]
    #[case::behind("", Some((0, 1)), false, Primary::Pull)]
    #[case::both("", Some((2, 1)), false, Primary::Sync)]
    #[case::level("", Some((0, 0)), false, Primary::Blocked(t!("Nothing to commit")))]
    fn given_working_tree_when_choosing_the_main_action_then_it_is_the_next_step(
        #[case] records: &str,
        #[case] upstream: Option<(u32, u32)>,
        #[case] has_message: bool,
        #[case] expected: Primary,
    ) {
        // Given
        let (ahead, behind) = upstream.unwrap_or_default();
        let tree = WorkingTree { upstream: upstream.map(|_| "origin/topic".into()), ahead, behind, ..tree(records) };

        // When
        let action = primary(&tree, has_message);

        // Then
        assert_eq!(action, expected);
    }

    #[test]
    fn given_digest_when_choosing_what_to_review_then_uncommitted_comes_before_branch_and_nothing_means_none() {
        // Given
        let distance = Distance { base: "refs/remotes/origin/main".into(), ahead: 2, ..Distance::default() };
        let uncommitted = Digest { uncommitted: 1, ..Digest::default() };
        let branch = Digest { distance: Some(distance), ..Digest::default() };
        let none = Digest::default();

        let ahead_without_base = Digest { branch: Some("topic".into()), ahead: 2, ..Digest::default() };
        let unknown = Digest { base: BaseState::Unknown, branch: Some("topic".into()), ..Digest::default() };
        let detached = Digest { base: BaseState::Unknown, ..Digest::default() };
        let unborn = Digest { base: BaseState::NoCommits, branch: Some("topic".into()), ..Digest::default() };
        let operation = Digest { operation: Some(Operation::Merge), ..Digest::default() };

        // When / Then
        assert_eq!(
            (
                uncommitted.review_scope(),
                branch.review_scope(),
                none.review_scope(),
                ahead_without_base.review_scope(),
                operation.review_scope(),
                unknown.has_unknown_base(),
                detached.has_unknown_base(),
                unborn.has_unknown_base(),
                none.has_unknown_base(),
            ),
            (Some(Scope::Uncommitted), Some(Scope::Since(None)), None, None, None, true, true, false, false)
        );
    }
    #[test]
    fn given_old_digest_without_base_when_deserialized_then_missing_distance_is_unknown() {
        // Given
        let old = r#"{
            "branch": "topic", "upstream": null, "ahead": 0, "behind": 0, "operation": null,
            "uncommitted": 0, "conflicts": 0, "distance": null
        }"#;

        // When
        let digest: Digest = serde_json::from_str(old).unwrap();
        let known: Digest = serde_json::from_value(serde_json::json!({
            "branch": "topic", "upstream": null, "ahead": 0, "behind": 0, "operation": null,
            "uncommitted": 0, "conflicts": 0, "distance": null, "base": "known"
        }))
        .unwrap();

        // Then
        assert_eq!((digest.has_unknown_base(), known.has_unknown_base()), (true, false));
    }
    #[test]
    fn given_digest_with_a_failed_base_when_choosing_what_to_review_then_it_is_told_apart_and_opens_none() {
        // Given
        let failed = Digest { base: BaseState::Failed, branch: Some("topic".into()), ..Digest::default() };

        // When / Then
        assert_eq!((failed.has_failed_base(), failed.has_unknown_base(), failed.review_scope()), (true, false, None));
    }
}
