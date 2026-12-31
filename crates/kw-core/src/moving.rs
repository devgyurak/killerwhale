//! What has to be written anew when the folder with all data gets another name.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// Name of the folder with all data, in the home of the user.
pub const DATA: &str = ".seiren";
/// Its name before 0.2.0.
pub const OLD_DATA: &str = ".killerwhale";

/// Where something is now that was in `from` before that became `to`.
pub fn rebased(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(from).ok()?;
    // An empty rest would leave a slash at the end.
    Some(if rest.as_os_str().is_empty() { to.into() } else { to.join(rest) })
}

/// The same for a folder that has another name now. `ignores_case` when its disk takes a name in other letter case for the
/// same one: what is stored has the spelling that somebody has used.
pub fn renamed(path: &Path, old: &Path, new: &Path, ignores_case: bool) -> Option<PathBuf> {
    let name = old.file_name()?;
    let mut below = path.strip_prefix(old.parent()?).ok()?.components();
    let own = below.next()?.as_os_str();
    let is_same = own == name || ignores_case && own.eq_ignore_ascii_case(name);
    rebased(below.as_path(), Path::new(""), new).filter(|_| is_same)
}

/// Fields of stored documents that have a whole path. Everything else may be what somebody has written, and stays.
const FIELDS: &[&str] = &["root", "start_dir", "path", "cwd", "repo"];

/// Where a path leads now. None when it is still the same.
pub type Now<'a> = &'a dyn Fn(&Path) -> Option<PathBuf>;

/// A stored document with the paths as they are now. None when all are the same.
pub fn relocated(json: &str, now: Now<'_>) -> Option<String> {
    let mut document = serde_json::from_str(json).ok()?;
    relocate(&mut document, now).then(|| document.to_string())
}

fn relocate(value: &mut Value, now: Now<'_>) -> bool {
    match value {
        Value::Array(items) => items.iter_mut().fold(false, |changed, item| relocate(item, now) | changed),
        Value::Object(fields) => fields.iter_mut().fold(false, |changed, (name, field)| {
            let new = if FIELDS.contains(&name.as_str()) { moved(field, now) } else { None };
            let is_moved = new.is_some();
            if let Some(new) = new {
                *field = new;
            }
            is_moved | relocate(field, now) | changed
        }),
        _ => false,
    }
}

fn moved(path: &Value, now: Now<'_>) -> Option<Value> {
    match path {
        Value::String(own) => now(Path::new(own))?.into_os_string().into_string().ok().map(Value::from),
        Value::Array(items) => {
            let new = now(&bytes(items)?)?;
            Some(new.as_os_str().as_bytes().iter().copied().map(Value::from).collect())
        }
        _ => None,
    }
}

/// A path that is not UTF-8 is stored as its bytes (`any_path`).
fn bytes(items: &[Value]) -> Option<PathBuf> {
    let bytes: Option<Vec<u8>> = items.iter().map(|item| u8::try_from(item.as_u64()?).ok()).collect();
    Some(OsString::from_vec(bytes?).into())
}

/// The path without `.` and `..`, without looking at the disk.
pub fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

/// The way from one folder to a place. Both have to be absolute and plain.
pub fn way(from: &Path, to: &Path) -> PathBuf {
    let shared = from.components().zip(to.components()).take_while(|(one, other)| one == other).count();
    let up = from.components().skip(shared).map(|_| Component::ParentDir);
    up.chain(to.components().skip(shared)).collect()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::the_folder_itself(r#"{"path":"/h/.old"}"#, r#"{"path":"/h/.new"}"#)]
    #[case::below_it(r#"{"a":[{"cwd":"/h/.old/worktrees/w/src"}]}"#, r#"{"a":[{"cwd":"/h/.new/worktrees/w/src"}]}"#)]
    #[case::not_utf8(r#"{"path":[47,104,47,46,111,108,100,47,255]}"#, r#"{"path":[47,104,47,46,110,101,119,47,255]}"#)]
    #[case::among_others(
        r#"{"cwd":"/h/.old/w","n":18446744073709551615}"#,
        r#"{"cwd":"/h/.new/w","n":18446744073709551615}"#
    )]
    fn given_document_with_a_path_in_the_folder_when_relocating_then_only_that_changes(
        #[case] json: &str,
        #[case] expected: &str,
    ) {
        // Given
        let (from, to) = (Path::new("/h/.old"), Path::new("/h/.new"));

        // When
        let new = relocated(json, &|path| rebased(path, from, to));

        // Then
        assert_eq!(new.as_deref(), Some(expected));
    }

    #[rstest]
    #[case::longer_name(r#"{"path":"/h/.older/w"}"#)]
    #[case::in_a_sentence(r#"{"task":"look at /h/.old/w"}"#)]
    #[case::elsewhere(r#"{"path":"/w/.old"}"#)]
    #[case::numbers(r#"{"path":[47,1000]}"#)]
    #[case::words_of_somebody(r#"{"body":"/h/.old/w was the place","task":"/h/.old/w"}"#)]
    #[case::broken("{")]
    fn given_document_without_such_a_path_when_relocating_then_it_is_left_alone(#[case] json: &str) {
        // Given
        let (from, to) = (Path::new("/h/.old"), Path::new("/h/.new"));

        // When
        let new = relocated(json, &|path| rebased(path, from, to));

        // Then
        assert_eq!(new, None);
    }

    #[rstest]
    #[case::as_we_call_it("/h/.old/w/src", false, Some("/h/.new/w/src"))]
    #[case::the_folder_itself("/h/.old", false, Some("/h/.new"))]
    #[case::other_letters_on_such_a_disk("/h/.Old/w", true, Some("/h/.new/w"))]
    #[case::another_folder_on_other_disks("/h/.Old/w", false, None)]
    #[case::other_letters_above_it("/H/.old/w", true, None)]
    #[case::longer_name("/h/.older/w", true, None)]
    #[case::above_it("/h", true, None)]
    fn given_folder_with_a_new_name_when_asking_for_a_path_then_it_is_found_as_the_disk_would(
        #[case] path: &str,
        #[case] ignores_case: bool,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let (old, new) = (Path::new("/h/.old"), Path::new("/h/.new"));

        // When
        let now = renamed(Path::new(path), old, new, ignores_case);

        // Then
        assert_eq!(now.as_deref(), expected.map(Path::new));
    }

    #[rstest]
    #[case::sideways("/r/.git/modules/lib", "/h/w/lib", "../../../../h/w/lib")]
    #[case::down("/r", "/r/a/b", "a/b")]
    #[case::up("/r/a/b", "/r", "../..")]
    fn given_two_places_when_asking_for_the_way_then_it_leads_from_one_to_the_other(
        #[case] from: &str,
        #[case] to: &str,
        #[case] expected: &str,
    ) {
        // Given
        let (from, to) = (Path::new(from), Path::new(to));

        // When
        let way = way(from, to);

        // Then
        assert_eq!(way, Path::new(expected));
        assert_eq!(plain(&from.join(way)), to);
    }
}
