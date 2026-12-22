//! The one rule that decides which workspace a folder belongs to (docs/orca-parity.md#subfolder-recognition).

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// An absolute path with symlinks and letter case resolved. Adapters build it from the real file system.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "PathBuf", into = "PathBuf")]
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

    pub fn relative_to(&self, root: &CanonicalPath) -> Option<PathBuf> {
        self.0.strip_prefix(&root.0).ok().map(Path::to_path_buf)
    }
}

impl TryFrom<PathBuf> for CanonicalPath {
    type Error = NotCanonical;
    fn try_from(path: PathBuf) -> Result<Self, NotCanonical> {
        Self::new(path)
    }
}

impl From<CanonicalPath> for PathBuf {
    fn from(path: CanonicalPath) -> Self {
        path.0
    }
}

impl std::fmt::Display for CanonicalPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.display().fmt(f)
    }
}

/// The innermost workspace containing `dir`. Launching, hooks, session restore, usage and the CLI all use this.
pub fn innermost<'a, T>(dir: &CanonicalPath, roots: impl IntoIterator<Item = (&'a CanonicalPath, T)>) -> Option<T> {
    roots
        .into_iter()
        .filter(|(root, _)| root.contains(dir))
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
