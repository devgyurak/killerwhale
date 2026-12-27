//! The rows of the file explorer: which folders are open, what git says about files, and where the keys lead.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::files::{Entry, EntryKind};
use crate::git::ChangeKind;
use crate::path::FileName;
use crate::source_control::ChangedFile;

/// Folders with nothing but one folder share its row, up to this many of them and letters.
const MOST_SHARED: usize = 3;
const LONGEST_SHARED: usize = 18;

/// What is known about a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    Entries(Vec<Entry>),
    Failed(String),
}

pub type Listings = BTreeMap<PathBuf, Listing>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The deepest folder of a row that several share.
    pub path: PathBuf,
    pub label: String,
    pub depth: usize,
    pub kind: RowKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Folder {
        is_open: bool,
        is_ignored: bool,
    },
    File {
        is_link: bool,
        is_ignored: bool,
    },
    /// What there is to say about the folder above. `path` is that folder.
    Remark {
        is_error: bool,
    },
}

impl Row {
    pub fn is_folder(&self) -> bool {
        matches!(self.kind, RowKind::Folder { .. })
    }

    pub fn is_remark(&self) -> bool {
        matches!(self.kind, RowKind::Remark { .. })
    }
}

/// The only thing in a folder, when that is a folder as well.
pub fn only_folder<'l>(listings: &'l Listings, folder: &Path) -> Option<&'l Entry> {
    match listings.get(folder)? {
        Listing::Entries(entries) => match entries.as_slice() {
            [only] if only.kind == EntryKind::Folder && !only.is_link => Some(only),
            _ => None,
        },
        Listing::Failed(_) => None,
    }
}

/// `named` gets a row of its own, because its name is being changed.
pub fn rows(listings: &Listings, expanded: &BTreeSet<FileName>, named: Option<&Path>) -> Vec<Row> {
    let mut rows = Vec::new();
    let tree = Tree { listings, expanded, named };
    tree.folder(Path::new(""), 0, false, &mut rows);
    rows
}

struct Tree<'t> {
    listings: &'t Listings,
    expanded: &'t BTreeSet<FileName>,
    named: Option<&'t Path>,
}

impl Tree<'_> {
    fn is_open(&self, folder: &Path) -> bool {
        self.expanded.contains(folder)
    }

    fn folder(&self, folder: &Path, depth: usize, is_ignored: bool, rows: &mut Vec<Row>) {
        let remark = |label: String, is_error| Row {
            path: folder.to_path_buf(),
            label,
            depth,
            kind: RowKind::Remark { is_error },
        };
        let entries = match self.listings.get(folder) {
            Some(Listing::Entries(entries)) => entries,
            Some(Listing::Failed(why)) => return rows.push(remark(why.clone(), true)),
            None => return rows.push(remark(t!("Loading\u{2026}").to_owned(), false)),
        };
        if entries.is_empty() {
            let text = if depth == 0 { t!("No files in this workspace") } else { t!("No files in this folder") };
            rows.push(remark(text.to_owned(), false));
        }
        for entry in entries {
            let is_ignored = is_ignored || entry.is_ignored;
            let mut path = folder.join(&entry.name);
            let mut label = entry.name.to_string_lossy().into_owned();
            if entry.kind != EntryKind::Folder {
                rows.push(Row { path, label, depth, kind: RowKind::File { is_link: entry.is_link, is_ignored } });
                continue;
            }
            let mut shared = 1;
            while shared < MOST_SHARED && !entry.is_link && self.named != Some(&*path) && self.is_open(&path) {
                let Some(only) = only_folder(self.listings, &path) else { break };
                let longer = format!("{label}/{}", only.name.to_string_lossy());
                let next = path.join(&only.name);
                if longer.chars().count() > LONGEST_SHARED || self.named == Some(&*next) {
                    break;
                }
                (path, label, shared) = (next, longer, shared + 1);
            }
            let is_open = self.is_open(&path);
            rows.push(Row { path: path.clone(), label, depth, kind: RowKind::Folder { is_open, is_ignored } });
            if is_open {
                self.folder(&path, depth + 1, is_ignored, rows);
            }
        }
    }
}

/// Folders above a path, the outermost first, without the root.
pub fn above(path: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<_> =
        path.ancestors().skip(1).filter(|folder| !folder.as_os_str().is_empty()).map(Path::to_path_buf).collect();
    folders.reverse();
    folders
}

/// What git says about files, and about the folders they are in.
pub fn decorate(files: &[ChangedFile]) -> HashMap<PathBuf, ChangeKind> {
    /// A folder shows the most important change in it.
    fn weight(kind: ChangeKind) -> u8 {
        match kind {
            ChangeKind::Conflicted => 6,
            ChangeKind::Deleted => 5,
            ChangeKind::Modified | ChangeKind::TypeChanged => 4,
            ChangeKind::Added | ChangeKind::Untracked => 3,
            ChangeKind::Renamed => 2,
            ChangeKind::Ignored => 0,
        }
    }
    let mut marks: HashMap<PathBuf, ChangeKind> = HashMap::new();
    let mut mark = |path: &Path, kind: ChangeKind| match marks.get_mut(path) {
        Some(known) if weight(*known) >= weight(kind) => {}
        Some(known) => *known = kind,
        None => drop(marks.insert(path.to_path_buf(), kind)),
    };
    for file in files {
        mark(&file.path, file.kind);
        // What is gone has no row, so its folder would have a color that nothing explains.
        if file.kind != ChangeKind::Deleted {
            above(&file.path).iter().for_each(|folder| mark(folder, file.kind));
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::source_control::Area;

    fn entry(name: &str) -> Entry {
        let (name, kind) = name.strip_suffix('/').map_or((name, EntryKind::File), |name| (name, EntryKind::Folder));
        Entry { name: name.into(), kind, is_link: false, is_ignored: name == "target" }
    }

    fn listings(folders: &[(&str, &[&str])]) -> Listings {
        let listing = |names: &[&str]| Listing::Entries(names.iter().map(|name| entry(name)).collect());
        folders.iter().map(|(folder, names)| (PathBuf::from(folder), listing(names))).collect()
    }

    fn open(folders: &[&str]) -> BTreeSet<FileName> {
        folders.iter().map(|folder| FileName(folder.into())).collect()
    }

    /// Two spaces for each level, `v` before open folders and `>` before closed ones.
    fn drawn(rows: &[Row]) -> Vec<String> {
        let draw = |row: &Row| {
            let sign = match row.kind {
                RowKind::Folder { is_open: true, .. } => "v ",
                RowKind::Folder { is_open: false, .. } => "> ",
                RowKind::File { is_ignored: true, .. } => "~ ",
                RowKind::File { .. } => "",
                RowKind::Remark { .. } => "# ",
            };
            format!("{}{sign}{}", "  ".repeat(row.depth), row.label)
        };
        rows.iter().map(draw).collect()
    }

    #[test]
    fn given_open_folders_when_listing_then_each_shows_what_is_known_about_it() {
        // Given
        let mut listings =
            listings(&[("", &["guide/", "empty/", "src/", "target/", "a"]), ("empty", &[]), ("target", &["x"])]);
        listings.insert("guide".into(), Listing::Failed("not allowed".into()));

        // When
        let rows = rows(&listings, &open(&["guide", "empty", "src", "target"]), None);

        // Then
        let expected = [
            "v guide",
            "  # not allowed",
            "v empty",
            "  # No files in this folder",
            "v src",
            "  # Loading\u{2026}",
            "v target",
            "  ~ x",
            "a",
        ];
        assert_eq!(drawn(&rows), expected);
    }

    #[rstest]
    #[case::chain(&["a", "a/b"], None, &["v a/b", "  c", "  d"], "a/b")]
    #[case::closed_end(&["a"], None, &["> a/b"], "a/b")]
    #[case::closed_begin(&["a/b"], None, &["> a"], "a")]
    #[case::being_renamed(&["a", "a/b"], Some("a"), &["v a", "  v b", "    c", "    d"], "a")]
    fn given_folder_with_one_folder_when_listing_then_they_share_a_row(
        #[case] expanded: &[&str],
        #[case] named: Option<&str>,
        #[case] expected: &[&str],
        #[case] first: &str,
    ) {
        // Given
        let listings = listings(&[("", &["a/"]), ("a", &["b/"]), ("a/b", &["c", "d"])]);

        // When
        let rows = rows(&listings, &open(expanded), named.map(Path::new));

        // Then
        assert_eq!(
            (drawn(&rows), rows[0].path.as_path()),
            (expected.iter().map(|it| (*it).to_owned()).collect(), Path::new(first))
        );
    }

    #[test]
    fn given_long_chain_when_listing_then_its_row_stays_short() {
        // Given
        let listings = listings(&[("", &["java/"]), ("java", &["com/"]), ("java/com", &["example-company/"])]);

        // When
        let rows = rows(&listings, &open(&["java", "java/com"]), None);

        // Then
        assert_eq!(drawn(&rows), ["v java/com", "  > example-company"]);
    }

    #[test]
    fn given_changed_files_when_decorating_then_folders_show_the_most_important_change_that_has_a_row() {
        // Given
        let file = |path: &str, kind| ChangedFile {
            path: path.into(),
            original: None,
            area: Area::Changes,
            kind,
            conflict: None,
            submodule: None,
            lines: None,
            stamp: 0,
            on_disk: 0,
        };
        let files = [
            file("src/web/new.ts", ChangeKind::Untracked),
            file("src/old.ts", ChangeKind::Modified),
            file("guide/gone.md", ChangeKind::Deleted),
        ];

        // When
        let marks = decorate(&files);

        // Then
        let mark = |path: &str| marks.get(Path::new(path)).copied();
        assert_eq!(
            ["src", "src/web", "guide"].map(mark),
            [Some(ChangeKind::Modified), Some(ChangeKind::Untracked), None]
        );
        assert_eq!(mark("guide/gone.md"), Some(ChangeKind::Deleted));
    }
}
