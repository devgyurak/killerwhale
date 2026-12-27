//! Parses git's porcelain formats. kw-git runs the commands.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// One entry of `git worktree list --porcelain -z`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ListedWorktree {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Name without `refs/heads/`. None when detached.
    pub branch: Option<String>,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
}

/// `end` is what stands after each piece: NUL, or a line break from git before 2.36.
pub fn parse_worktree_list(output: &[u8], end: u8) -> Vec<ListedWorktree> {
    let mut out: Vec<ListedWorktree> = Vec::new();
    for field in output.split(|b| *b == end) {
        let (key, value) = match field.iter().position(|b| *b == b' ') {
            Some(at) => (&field[..at], &field[at + 1..]),
            None => (field, &[][..]),
        };
        if key == b"worktree" {
            out.push(ListedWorktree { path: bytes_to_path(value), ..Default::default() });
            continue;
        }
        let Some(current) = out.last_mut() else {
            continue;
        };
        let text = || String::from_utf8_lossy(value).into_owned();
        match key {
            b"HEAD" => current.head = Some(text()),
            b"branch" => {
                let name = text();
                current.branch = Some(name.strip_prefix("refs/heads/").unwrap_or(&name).to_owned());
            }
            b"bare" => current.bare = true,
            b"locked" => current.locked = true,
            b"prunable" => current.prunable = true,
            _ => {}
        }
    }
    out
}

#[cfg(unix)]
pub(crate) fn bytes_to_path(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    TypeChanged,
    Conflicted,
    Untracked,
    Ignored,
}

/// What changed in a submodule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Submodule {
    /// It is at another commit than the one that is recorded.
    pub new_commits: bool,
    /// Its files have changes that are not committed there.
    pub changed: bool,
    pub untracked: bool,
}

/// What one side did to a file both have changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Changed,
    Added,
    Deleted,
}

impl From<u8> for Side {
    fn from(code: u8) -> Self {
        match code {
            b'A' => Self::Added,
            b'D' => Self::Deleted,
            _ => Self::Changed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub ours: Side,
    pub theirs: Side,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: PathBuf,
    /// Path before a rename.
    pub original: Option<PathBuf>,
    pub staged: Option<ChangeKind>,
    pub unstaged: Option<ChangeKind>,
    /// Set for submodules, also when nothing changed inside.
    pub submodule: Option<Submodule>,
    pub conflict: Option<Conflict>,
    /// Ids of its content in the last commit and in the index, as git wrote them. Empty for a file git does not know.
    #[serde(default)]
    pub content: String,
}

/// Result of `git status --porcelain=v2 -z --branch`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Status {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<FileChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot parse git status output: {0}")]
pub struct BadStatus(String);

/// Needs the output of `--branch`: without its first lines nothing was read, which is not the same as no changes.
pub fn parse_status(output: &[u8]) -> Result<Status, BadStatus> {
    let mut status = Status::default();
    let mut records = output.split(|b| *b == 0).filter(|r| !r.is_empty());
    let mut has_header = false;
    while let Some(record) = records.next() {
        has_header |= record.starts_with(b"# branch.oid ");
        let bad = || BadStatus(String::from_utf8_lossy(&record[..record.len().min(80)]).into_owned());
        match record[0] {
            b'#' => parse_header(&String::from_utf8_lossy(record), &mut status),
            b'1' => status.changes.push(parse_entry(record, 8, None).ok_or_else(bad)?),
            b'2' => {
                let original = records.next().map(bytes_to_path);
                status.changes.push(parse_entry(record, 9, original).ok_or_else(bad)?);
            }
            b'u' => {
                let fields: Vec<_> = record.splitn(11, |b| *b == b' ').collect();
                let [_, [ours, theirs], sub, .., path] = fields[..] else { return Err(bad()) };
                let conflict = Some(Conflict { ours: (*ours).into(), theirs: (*theirs).into() });
                let submodule = submodule(sub);
                let content = String::from_utf8_lossy(&fields[7..10].join(&b' ')).into_owned();
                let change = simple_change(path, ChangeKind::Conflicted);
                status.changes.push(FileChange { conflict, submodule, content, ..change });
            }
            b'?' => status.changes.push(simple_change(&record[2..], ChangeKind::Untracked)),
            b'!' => status.changes.push(simple_change(&record[2..], ChangeKind::Ignored)),
            _ => return Err(bad()),
        }
    }
    if has_header { Ok(status) } else { Err(BadStatus("it is empty or incomplete".into())) }
}

fn parse_header(line: &str, status: &mut Status) {
    let mut words = line.split(' ').skip(1);
    let (key, value) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    match key {
        "branch.oid" if value != "(initial)" => status.head = Some(value.to_owned()),
        "branch.head" if value != "(detached)" => status.branch = Some(value.to_owned()),
        "branch.upstream" => status.upstream = Some(value.to_owned()),
        "branch.ab" => {
            status.ahead = value.trim_start_matches('+').parse().unwrap_or(0);
            status.behind = words.next().unwrap_or("").trim_start_matches('-').parse().unwrap_or(0);
        }
        _ => {}
    }
}

fn parse_entry(record: &[u8], path_at: usize, original: Option<PathBuf>) -> Option<FileChange> {
    let fields: Vec<&[u8]> = record.splitn(path_at + 1, |b| *b == b' ').collect();
    let (xy, sub, path) = (fields.get(1)?, fields.get(2)?, fields.get(path_at)?);
    Some(FileChange {
        path: bytes_to_path(path),
        original,
        staged: ChangeKind::from_code(*xy.first()?),
        unstaged: ChangeKind::from_code(*xy.get(1)?),
        submodule: submodule(sub),
        conflict: None,
        content: String::from_utf8_lossy(&fields.get(6..8)?.join(&b' ')).into_owned(),
    })
}

/// From the field `S<c><m><u>`, or `N...` for what is no submodule.
fn submodule(field: &[u8]) -> Option<Submodule> {
    let &[b'S', commit, changed, untracked] = field else { return None };
    Some(Submodule { new_commits: commit == b'C', changed: changed == b'M', untracked: untracked == b'U' })
}

impl ChangeKind {
    /// None for a side on which nothing changed.
    pub(crate) fn from_code(code: u8) -> Option<Self> {
        match code {
            b'M' => Some(Self::Modified),
            b'A' => Some(Self::Added),
            b'D' => Some(Self::Deleted),
            b'R' | b'C' => Some(Self::Renamed),
            b'T' => Some(Self::TypeChanged),
            b'U' => Some(Self::Conflicted),
            _ => None,
        }
    }
}

fn simple_change(path: &[u8], kind: ChangeKind) -> FileChange {
    FileChange {
        path: bytes_to_path(path),
        original: None,
        staged: None,
        unstaged: Some(kind),
        submodule: None,
        conflict: None,
        content: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_worktree_list_when_parsing_then_every_attribute_is_read() {
        // Given
        let output = b"worktree /w/app\0HEAD aaa\0branch refs/heads/main\0\0\
            worktree /w/fix login\0HEAD bbb\0detached\0locked by user\0prunable gone\0\0";

        // When
        let list = parse_worktree_list(output, 0);

        // Then
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].branch.as_deref(), Some("main"));
        assert_eq!(
            list[1],
            ListedWorktree {
                path: "/w/fix login".into(),
                head: Some("bbb".into()),
                branch: None,
                bare: false,
                locked: true,
                prunable: true,
            }
        );
    }

    #[test]
    fn given_worktree_list_of_an_old_git_when_parsing_then_it_is_read_by_line() {
        // Given
        let output = b"worktree /w/app\nHEAD aaa\nbranch refs/heads/main\n\n\
            worktree /w/fix login\nHEAD bbb\ndetached\nprunable gone\n\n";

        // When
        let list = parse_worktree_list(output, b'\n');

        // Then
        let expected = [("/w/app".into(), Some("main".to_owned()), false), (PathBuf::from("/w/fix login"), None, true)];
        assert_eq!(list.into_iter().map(|w| (w.path, w.branch, w.prunable)).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn given_mixed_changes_when_parsing_status_then_paths_and_kinds_are_kept() {
        // Given
        let output = b"# branch.oid abc\0# branch.head topic\0# branch.upstream origin/topic\0# branch.ab +2 -1\0\
            1 .M N... 100644 100644 100644 a a a b.txt\0\
            2 R. N... 100644 100644 100644 a a R100 new name.txt\0old name.txt\0\
            1 .M SC.. 160000 160000 160000 a a vendor/lib\0\
            u UU N... 1 1 1 1 a b c both.txt\0? new.txt\0";

        // When
        let status = parse_status(output).unwrap();

        // Then
        assert_eq!((status.ahead, status.behind), (2, 1));
        assert_eq!(status.changes[0].unstaged, Some(ChangeKind::Modified));
        assert_eq!(status.changes[1].path, PathBuf::from("new name.txt"));
        assert_eq!(status.changes[1].original, Some(PathBuf::from("old name.txt")));
        assert!(status.changes[2].submodule.is_some_and(|submodule| submodule.new_commits && !submodule.changed));
        assert_eq!(status.changes[3].path, PathBuf::from("both.txt"));
        assert_eq!(status.changes[4].unstaged, Some(ChangeKind::Untracked));
    }

    #[test]
    fn given_no_or_unknown_output_when_parsing_status_then_it_is_an_error_not_a_clean_tree() {
        // Given
        let outputs: [&[u8]; 4] = [b"", b"fatal: something", b"? new.txt\0", b"# branch.oid abc\0what"];

        // When
        let results = outputs.map(|output| parse_status(output).is_err());

        // Then
        assert_eq!(results, [true; 4]);
    }
}
