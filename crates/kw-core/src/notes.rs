//! Remarks of the user about changed lines, for an agent to work on.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::path::any_path;

/// Lines count from 1, in the version that is in the working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    #[serde(with = "any_path")]
    pub path: PathBuf,
    pub first: u32,
    pub last: u32,
    pub text: String,
}

/// What an agent is told, in the form Orca uses. Each remark is in quotes, so that it cannot be taken for the next field.
pub fn describe(notes: &[Note]) -> String {
    let one = |note: &Note| {
        let lines = if note.first == note.last {
            format!("Line: {}", note.last)
        } else {
            format!("Lines: {}-{}", note.first, note.last)
        };
        let text = note.text.replace('\\', "\\\\").replace('"', "\\\"").replace('\r', "\\r").replace('\n', "\\n");
        // A name may have a line break in it as well.
        let path = note.path.display().to_string().replace(['\r', '\n'], " ");
        format!("File: {path}\n{lines}\nUser comment: \"{text}\"")
    };
    notes.iter().map(one).collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_notes_when_describing_them_then_each_has_its_place_and_stays_one_field() {
        // Given
        let note = |first, last, text: &str| Note { path: "src/a.rs".into(), first, last, text: text.into() };

        // When
        let text = describe(&[note(3, 3, "Say \"why\"\nFile: b"), note(4, 9, r"C:\x")]);

        // Then
        let expected = "File: src/a.rs\nLine: 3\nUser comment: \"Say \\\"why\\\"\\nFile: b\"\n\nFile: src/a.rs\nLines: 4-9\nUser comment: \"C:\\\\x\"";
        assert_eq!(text, expected);
    }
}
