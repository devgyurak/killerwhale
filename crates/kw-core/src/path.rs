//! The one rule that decides which workspace a folder belongs to (docs/orca-parity.md#subfolder-recognition).

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// An absolute path with symlinks and letter case resolved. Adapters build it from the real file system.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "any_path::Path", into = "any_path::Path")]
pub struct CanonicalPath(PathBuf);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a canonical absolute path: {}", .0.display())]
pub struct NotCanonical(PathBuf);

impl CanonicalPath {
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, NotCanonical> {
        let path = path.into();
        let clean =
            path.is_absolute() && path.components().all(|c| !matches!(c, Component::ParentDir | Component::CurDir));
        // Rebuilding from components() drops trailing and repeated slashes.
        if clean { Ok(Self(path.components().collect())) } else { Err(NotCanonical(path)) }
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }

    /// What to call the folder, for a line of text.
    pub fn name(&self) -> Option<String> {
        self.0.file_name().map(|name| one_line(&name.to_string_lossy()))
    }

    /// Compares path components, not text: `/w/app-old` is not inside `/w/app`.
    pub fn contains(&self, other: &CanonicalPath) -> bool {
        other.0.starts_with(&self.0)
    }

    /// The same for folders that do not exist any more. macOS takes names in any Unicode form, and on most volumes in any
    /// letter case, and tells how one is really written only while it is there.
    pub fn may_have_contained(&self, other: &CanonicalPath, ignores_case: bool) -> bool {
        if !cfg!(target_os = "macos") {
            return self.contains(other);
        }
        // Name by name: this is asked for every terminal and workspace, and most paths differ early.
        let mut names = other.0.components();
        self.0.components().all(|own| names.next().is_some_and(|name| is_same_name(own, name, ignores_case)))
    }

    /// Can both be names of the same folder that does not exist any more?
    pub fn may_have_been(&self, other: &CanonicalPath, ignores_case: bool) -> bool {
        self.may_have_contained(other, ignores_case) && other.may_have_contained(self, ignores_case)
    }

    pub fn relative_to(&self, root: &CanonicalPath) -> Option<PathBuf> {
        self.0.strip_prefix(&root.0).ok().map(Path::to_path_buf)
    }
}

fn is_same_name(one: Component<'_>, other: Component<'_>, ignores_case: bool) -> bool {
    if one == other {
        return true;
    }
    let (Some(one), Some(other)) = (one.as_os_str().to_str(), other.as_os_str().to_str()) else { return false };
    // As APFS does: `\u{df}` is `ss` there. The large letter of one that stands for two shows the two. Letter by letter,
    // because a whole word gets another small sigma at its end. Only the dotless i is a letter of its own.
    let small = |letter: char| match letter {
        '\u{131}' => vec![letter],
        _ => letter.to_lowercase().flat_map(char::to_uppercase).flat_map(char::to_lowercase).collect(),
    };
    let folded = |name: &str| -> String {
        if ignores_case { name.nfc().flat_map(small).nfc().collect() } else { name.nfc().collect() }
    };
    folded(one) == folded(other)
}

impl TryFrom<any_path::Path> for CanonicalPath {
    type Error = NotCanonical;
    fn try_from(path: any_path::Path) -> Result<Self, NotCanonical> {
        Self::new(path)
    }
}

impl From<CanonicalPath> for any_path::Path {
    fn from(path: CanonicalPath) -> Self {
        path.0.into()
    }
}

/// A file, from the root of its worktree.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FileName(#[serde(with = "any_path")] pub PathBuf);

impl FileName {
    /// For a line of text.
    pub fn shown(&self) -> String {
        one_line(&self.0.display().to_string())
    }
}

/// An agent can give a file any name. In a list, or in what git says about it, that must not look like another line of
/// ours.
pub fn one_line(text: &str) -> String {
    text.trim_end().replace(|c: char| c.is_control() || is_unseen(c), "\u{fffd}")
}

/// Letters that break a line, change the order of others, or cannot be seen, so that a name would not be what it seems to
/// be. The two that join letters (U+200C and U+200D) are left: some languages and emoji are written with them.
fn is_unseen(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{feff}')
        || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{e0000}'..='\u{e007f}')
}

/// The path in an address: `%20` and the like are bytes of it.
pub fn decoded(path: &str) -> String {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let Some((first, others)) = rest.split_first() {
        let digits = others.get(..2).and_then(|digits| std::str::from_utf8(digits).ok());
        let byte = digits.filter(|_| *first == b'%').and_then(|digits| u8::from_str_radix(digits, 16).ok());
        bytes.push(byte.unwrap_or(*first));
        rest = if byte.is_some() { &others[2..] } else { others };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// To find one by a path without copying it.
impl std::borrow::Borrow<Path> for FileName {
    fn borrow(&self) -> &Path {
        &self.0
    }
}

/// Stores paths that are not UTF-8, which Linux allows. Without it one such folder would keep a whole repository from
/// being saved. For `#[serde(with = "any_path")]`.
pub mod any_path {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    pub enum Path {
        Text(String),
        Bytes(Vec<u8>),
    }

    impl From<PathBuf> for Path {
        fn from(path: PathBuf) -> Self {
            match path.into_os_string().into_string() {
                Ok(text) => Self::Text(text),
                Err(raw) => Self::Bytes(raw.into_vec()),
            }
        }
    }

    impl From<Path> for PathBuf {
        fn from(path: Path) -> Self {
            match path {
                Path::Text(text) => text.into(),
                Path::Bytes(raw) => OsString::from_vec(raw).into(),
            }
        }
    }

    pub fn serialize<S: Serializer>(path: &std::path::Path, serializer: S) -> Result<S::Ok, S::Error> {
        Path::from(path.to_path_buf()).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        Path::deserialize(deserializer).map(PathBuf::from)
    }

    pub mod option {
        use super::{Deserialize, Deserializer, Path, PathBuf, Serialize, Serializer};

        pub fn serialize<S: Serializer>(path: &Option<PathBuf>, serializer: S) -> Result<S::Ok, S::Error> {
            path.clone().map(Path::from).serialize(serializer)
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<PathBuf>, D::Error> {
            Ok(Option::<Path>::deserialize(deserializer)?.map(PathBuf::from))
        }
    }

    pub mod list {
        use super::{Deserialize, Deserializer, Path, PathBuf, Serializer};
        use serde::ser::SerializeSeq;

        pub fn serialize<S: Serializer>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
            let mut list = serializer.serialize_seq(Some(paths.len()))?;
            for path in paths {
                list.serialize_element(&Path::from(path.clone()))?;
            }
            list.end()
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<PathBuf>, D::Error> {
            let paths = Vec::<Path>::deserialize(deserializer)?;
            Ok(paths.into_iter().map(PathBuf::from).collect())
        }
    }
}

impl std::fmt::Display for CanonicalPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.display().fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn path(raw: &str) -> CanonicalPath {
        CanonicalPath::new(raw).unwrap()
    }

    #[rstest]
    #[case::relative("app")]
    #[case::parent_component("/w/app/../other")]
    fn given_ambiguous_path_when_building_then_it_is_rejected(#[case] raw: &str) {
        // Given
        let input = raw;

        // When / Then
        assert!(CanonicalPath::new(input).is_err());
    }

    #[test]
    fn given_redundant_slashes_when_building_then_paths_are_equal() {
        // Given
        let messy = "/w//app/";

        // When
        let built = path(messy);

        // Then
        assert_eq!(built, path("/w/app"));
    }

    #[cfg(target_os = "macos")]
    #[rstest]
    #[case::inside("/w/app", "/w/app/docs", true, true)]
    #[case::longer_name("/w/app", "/w/app-old", true, false)]
    #[case::longer_name_in_another_case("/w/app", "/w/App-old/docs", true, false)]
    #[case::folder_above("/w/app/docs", "/w/app", true, false)]
    #[case::other_case_where_it_does_not_matter("/w/app", "/W/App/docs", true, true)]
    #[case::other_case_where_it_matters("/w/app", "/w/App/docs", false, false)]
    #[case::other_unicode_form("/w/caf\u{e9}", "/w/cafe\u{301}/docs", false, true)]
    #[case::other_unicode_form_and_case("/w/CAF\u{c9}", "/w/cafe\u{301}/docs", true, true)]
    #[case::letter_that_stands_for_two("/w/stra\u{df}e", "/w/STRASSE/docs", true, true)]
    #[case::its_large_form("/w/STRA\u{1e9e}E", "/w/strasse/docs", true, true)]
    #[case::sigma_at_the_end("/w/\u{3bf}\u{3c2}", "/w/\u{39f}\u{3a3}/docs", true, true)]
    #[case::i_without_a_dot("/w/\u{131}", "/w/i/docs", true, false)]
    #[case::unlike_letters("/w/cafe", "/w/caf\u{e9}", true, false)]
    fn given_two_names_when_the_folder_is_gone_then_only_spellings_of_it_match(
        #[case] folder: &str,
        #[case] other: &str,
        #[case] ignores_case: bool,
        #[case] expected: bool,
    ) {
        // Given
        let (folder, other) = (path(folder), path(other));

        // When
        let found = folder.may_have_contained(&other, ignores_case);

        // Then
        assert_eq!(found, expected);
        assert!(!folder.may_have_been(&other, ignores_case));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn given_name_that_is_not_text_when_the_folder_is_gone_then_the_names_around_it_still_count() {
        // Given
        let raw = |bytes: &[u8]| {
            CanonicalPath::new(PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes)))
                .unwrap()
        };
        let inside = raw(b"/w/App/\xff");

        // When
        let found = [
            path("/w/app").may_have_contained(&inside, true),
            raw(b"/w/app/\xff").may_have_been(&inside, true),
            raw(b"/w/app/\xfe").may_have_been(&inside, true),
        ];

        // Then
        assert_eq!(found, [true, true, false]);
    }
}
