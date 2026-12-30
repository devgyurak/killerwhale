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

/// A stored document with every path in `from` changed to the one in `to`. None when it has no such path. Only a text that
/// begins with the path counts: in the middle of what somebody has written it may be anything.
pub fn relocated(json: &str, from: &Path, to: &Path) -> Option<String> {
    let mut document = serde_json::from_str(json).ok()?;
    relocate(&mut document, from, to).then(|| document.to_string())
}

fn relocate(value: &mut Value, from: &Path, to: &Path) -> bool {
    let text = |text: &str| rebased(Path::new(text), from, to)?.into_os_string().into_string().ok();
    match value {
        Value::String(own) => text(own).map(|new| *own = new).is_some(),
        Value::Array(items) => match bytes(items).and_then(|own| rebased(&own, from, to)) {
            Some(new) => {
                *items = new.as_os_str().as_bytes().iter().map(|byte| Value::from(*byte)).collect();
                true
            }
            None => items.iter_mut().fold(false, |changed, item| relocate(item, from, to) | changed),
        },
        Value::Object(fields) => {
            let keys: Vec<_> = fields.keys().filter_map(|key| Some((key.clone(), text(key)?))).collect();
            let has_keys = !keys.is_empty();
            for (old, new) in keys {
                if let Some(field) = fields.remove(&old) {
                    fields.insert(new, field);
                }
            }
            fields.values_mut().fold(has_keys, |changed, field| relocate(field, from, to) | changed)
        }
        _ => false,
    }
}

/// A path that is not UTF-8 is stored as its bytes (`any_path`).
fn bytes(items: &[Value]) -> Option<PathBuf> {
    if items.first().and_then(Value::as_u64) != Some(u64::from(b'/')) {
        return None;
    }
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
    #[case::name_of_a_field(r#"{"/h/.old/w":1}"#, r#"{"/h/.new/w":1}"#)]
    #[case::not_utf8("[47,104,47,46,111,108,100,47,255]", "[47,104,47,46,110,101,119,47,255]")]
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
        let new = relocated(json, from, to);

        // Then
        assert_eq!(new.as_deref(), Some(expected));
    }

    #[rstest]
    #[case::longer_name(r#"{"path":"/h/.older/w"}"#)]
    #[case::in_a_sentence(r#"{"task":"look at /h/.old/w"}"#)]
    #[case::elsewhere(r#"{"path":"/w/.old"}"#)]
    #[case::numbers("[47,1000]")]
    #[case::broken("{")]
    fn given_document_without_such_a_path_when_relocating_then_it_is_left_alone(#[case] json: &str) {
        // Given
        let (from, to) = (Path::new("/h/.old"), Path::new("/h/.new"));

        // When
        let new = relocated(json, from, to);

        // Then
        assert_eq!(new, None);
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
