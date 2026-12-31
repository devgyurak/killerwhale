//! Remarks of the user about changed lines, for an agent to work on.

use std::collections::BTreeSet;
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

/// The lines a drag reaches from its anchor, in the order the user made them.
///
/// A line that cannot take a note ends the range: a folded part or another hunk keeps lines apart, as in Orca's
/// `clampFocusLineToCommentable`.
pub fn clamp_focus_line(anchor: u32, focus: u32, commentable: &BTreeSet<u32>) -> u32 {
    let mut line = anchor;
    while line != focus {
        let next = if focus > anchor { line.checked_add(1) } else { line.checked_sub(1) };
        let Some(next) = next.filter(|next| commentable.contains(next)) else { return line };
        line = next;
    }
    line
}

/// Both ends of a selection, lower first.
pub fn order_lines(anchor: u32, focus: u32) -> (u32, u32) {
    (anchor.min(focus), anchor.max(focus))
}

/// Another line for a keyboard extension, only while it can take a note.
pub fn step_line(focus: u32, down: bool, commentable: &BTreeSet<u32>) -> Option<u32> {
    let next = if down { focus.checked_add(1) } else { focus.checked_sub(1) }?;
    commentable.contains(&next).then_some(next)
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
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::single(5, 5, 5)]
    #[case::down(5, 6, 6)]
    #[case::up(6, 5, 5)]
    #[case::stops_at_fold(5, 20, 6)]
    #[case::stops_at_fold_backwards(20, 5, 20)]
    #[case::stops_before_gap(4, 20, 6)]
    fn given_lines_with_a_fold_when_choosing_a_focus_then_only_the_lines_beside_the_anchor_are_reached(
        #[case] anchor: u32,
        #[case] focus: u32,
        #[case] expected: u32,
    ) {
        // Given
        let commentable = BTreeSet::from([4, 5, 6, 20, 21]);

        // When
        let reached = clamp_focus_line(anchor, focus, &commentable);

        // Then
        assert_eq!(reached, expected);
    }

    #[test]
    fn given_selection_when_ordering_it_then_the_lower_line_comes_first() {
        // Given
        let (anchor, focus) = (8, 3);

        // When
        let ordered = order_lines(anchor, focus);

        // Then
        assert_eq!(ordered, (3, 8));
    }

    #[test]
    fn given_line_that_can_take_a_note_when_stepping_to_another_then_it_must_also_take_one() {
        // Given
        let commentable = BTreeSet::from([4, 5]);

        // When
        let down = (step_line(4, true, &commentable), step_line(5, true, &commentable));
        let up = (step_line(5, false, &commentable), step_line(4, false, &commentable));

        // Then
        assert_eq!((down, up), ((Some(5), None), (Some(4), None)));
    }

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
