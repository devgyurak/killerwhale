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

    /// Compares path components, not text: `/w/app-old` is not inside `/w/app`.
    pub fn contains(&self, other: &CanonicalPath) -> bool {
        other.0.starts_with(&self.0)
    }

    /// The same for folders that do not exist any more. The file system of macOS takes names in any letter case and
    /// Unicode form, and tells how one is really written only while it is there. Existing folders have to be compared with
    /// `contains`, because some volumes tell letter cases apart.
    pub fn may_have_contained(&self, other: &CanonicalPath) -> bool {
        self.contains(other) || (cfg!(target_os = "macos") && folded(&other.0).starts_with(folded(&self.0)))
    }

    /// Can both be names of the same folder that does not exist any more?
    pub fn may_have_been(&self, other: &CanonicalPath) -> bool {
        self.may_have_contained(other) && other.may_have_contained(self)
    }

    pub fn relative_to(&self, root: &CanonicalPath) -> Option<PathBuf> {
        self.0.strip_prefix(&root.0).ok().map(Path::to_path_buf)
    }
}

fn folded(path: &Path) -> PathBuf {
    let fold = |text: &str| text.nfc().flat_map(char::to_lowercase).nfc().collect::<String>();
    path.to_str().map_or_else(|| path.to_path_buf(), |text| fold(text).into())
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
}

impl std::fmt::Display for CanonicalPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.display().fmt(f)
    }
}

/// The innermost workspace containing `dir`. Launching, hooks, session restore, usage and the CLI all use this.
pub fn innermost<'a, T>(dir: &CanonicalPath, roots: impl IntoIterator<Item = (&'a CanonicalPath, T)>) -> Option<T> {
    innermost_by(roots, |root| root.contains(dir))
}

/// Same, with another way to tell what is inside.
pub fn innermost_by<'a, T>(
    roots: impl IntoIterator<Item = (&'a CanonicalPath, T)>,
    contains: impl Fn(&CanonicalPath) -> bool,
) -> Option<T> {
    roots
        .into_iter()
        .filter(|(root, _)| contains(root))
        .max_by_key(|(root, _)| root.0.components().count())
        .map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn path(raw: &str) -> CanonicalPath {
        CanonicalPath::new(raw).unwrap()
    }

    #[rstest]
    #[case::root("/w/app", Some("app"))]
    #[case::direct_child("/w/app/packages", Some("app"))]
    #[case::deep_child("/w/app/packages/web/src", Some("app"))]
    #[case::nested_workspace("/w/app/vendor/lib/src", Some("lib"))]
    #[case::same_prefix("/w/app-old/src", Some("app-old"))]
    #[case::prefix_only("/w/application", None)]
    #[case::parent("/w", None)]
    fn given_registered_roots_when_resolving_folder_then_innermost_owner_is_found(
        #[case] dir: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let roots = [path("/w/app"), path("/w/app/vendor/lib"), path("/w/app-old")];
        let named = roots.iter().zip(["app", "lib", "app-old"]);

        // When
        let owner = innermost(&path(dir), named);

        // Then
        assert_eq!(owner, expected);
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
}
