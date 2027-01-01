//! Remarks of the user about changed lines, for an agent to work on.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::diff::Text;
use crate::path::any_path;

/// Lines count from 1, in the version that is in the working tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    #[serde(with = "any_path")]
    pub path: PathBuf,
    pub first: u32,
    pub last: u32,
    pub text: String,
    /// Saved while its staged row could not be checked; kept for the user instead of being lost.
    #[serde(default)]
    pub unverified: bool,
}

/// Lines that can take notes, and the places where a selection cannot go on from one working-tree line to the next.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Commentable {
    lines: BTreeSet<u32>,
    stops: BTreeSet<u32>,
}

impl Commentable {
    pub fn insert(&mut self, line: u32) {
        self.lines.insert(line);
    }

    /// A deletion-only row or another gap keeps a selection from crossing to the next working-tree line.
    pub fn stop_after(&mut self, line: u32) {
        self.stops.insert(line);
    }

    pub fn contains(&self, line: u32) -> bool {
        self.lines.contains(&line)
    }

    /// Every line from `first` to `last` can take a note and no stop separates them.
    pub fn contains_range(&self, first: u32, last: u32) -> bool {
        if first > last || !self.contains(first) || !self.contains(last) {
            return false;
        }
        let mut line = first;
        while line < last {
            let Some(next) = self.step(line, true) else { return false };
            line = next;
        }
        true
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.stops.clear();
    }

    fn step(&self, from: u32, down: bool) -> Option<u32> {
        let next = if down { from.checked_add(1)? } else { from.checked_sub(1)? };
        let between = from.min(next);
        (self.contains(next) && !self.stops.contains(&between)).then_some(next)
    }
}

impl FromIterator<u32> for Commentable {
    fn from_iter<I: IntoIterator<Item = u32>>(items: I) -> Self {
        Self { lines: items.into_iter().collect(), stops: BTreeSet::new() }
    }
}

/// The lines a drag reaches from its anchor, in the order the user made them.
///
/// A line that cannot take a note ends the range: a folded part, a removed row, or another hunk keeps lines apart, as
/// in Orca's `clampFocusLineToCommentable`.
pub fn clamp_focus_line(anchor: u32, focus: u32, commentable: &Commentable) -> u32 {
    let mut line = anchor;
    while line != focus {
        let Some(next) = commentable.step(line, focus > anchor) else { return line };
        line = next;
    }
    line
}

/// Both ends of a selection, lower first.
pub fn order_lines(anchor: u32, focus: u32) -> (u32, u32) {
    (anchor.min(focus), anchor.max(focus))
}

/// Another line for a keyboard extension, only while it can take a note.
pub fn step_line(focus: u32, down: bool, commentable: &Commentable) -> Option<u32> {
    commentable.step(focus, down)
}

/// Moves a chosen line range through one refresh of its file, as Orca's `remapDiffCommentDraft`.
///
/// The refresh is the one edit between the common first and last lines, so repeated lines do not attract a note. A
/// range with an end inside the edited part keeps its carried place, clamped to the refreshed file as Orca's
/// `clampDiffCommentDraft` does, with the inner endpoint bounding the outer one for a reversed selection.
pub fn remap_lines(from: u32, to: u32, old: &Text, new: &Text) -> (u32, u32) {
    let shared = old.len().min(new.len());
    let mut prefix = 0;
    while prefix < shared && old.line(prefix) == new.line(prefix) {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < shared - prefix && old.line(old.len() - 1 - suffix) == new.line(new.len() - 1 - suffix) {
        suffix += 1;
    }
    let suffix_start = old.len() - suffix;
    let delta = i64::from(new.len()) - i64::from(old.len());
    let map = |line: u32| -> Option<u32> {
        if line <= prefix {
            Some(line)
        } else if line > suffix_start {
            Some(u32::try_from((i64::from(line) + delta).max(0)).unwrap_or(u32::MAX))
        } else {
            None
        }
    };
    let reversed = from > to;
    let (start, end) = if reversed { (to, from) } else { (from, to) };
    let (start, end) = match (map(start), map(end)) {
        (Some(start), Some(end)) => (start, end),
        _ => {
            let end = end.min(new.len());
            (start.min(end), end)
        }
    };
    if reversed { (end, start) } else { (start, end) }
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
        let commentable = Commentable::from_iter([4, 5, 6, 20, 21]);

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
        let commentable = Commentable::from_iter([4, 5]);

        // When
        let down = (step_line(4, true, &commentable), step_line(5, true, &commentable));
        let up = (step_line(5, false, &commentable), step_line(4, false, &commentable));

        // Then
        assert_eq!((down, up), ((Some(5), None), (Some(4), None)));
    }

    #[test]
    fn given_edited_file_when_moving_a_range_through_the_refresh_then_it_follows_orca() {
        // Given
        let old = |lines: &str| Text::new(lines.to_owned()).unwrap();

        // When
        let lines = old("one\ntwo\nthree\nfour\nfive\n");
        let shifted = old("one\ntwo\ninserted\nalso inserted\nthree\nfour\nfive\n");
        let removed = old("one\nfour\nfive\n");
        let four = old("one\ntwo\nthree\nfour\n");
        let edited = old("one\ntwo\nthree edited\nfour\nfive\n");
        let shorter = old("one\ntwo edited\n");
        let repeated = old("a\nreturn null;\nb\nreturn null;\nc\n");
        let inserted = old("new\na\nreturn null;\nb\nreturn null;\nc\n");

        // Then
        assert_eq!(remap_lines(2, 2, &lines, &shifted), (2, 2));
        assert_eq!(remap_lines(2, 4, &lines, &shifted), (2, 6));
        assert_eq!(remap_lines(2, 3, &lines, &removed), (2, 3));
        assert_eq!(remap_lines(2, 3, &lines, &edited), (2, 3));
        assert_eq!(remap_lines(3, 3, &lines, &edited), (3, 3));
        assert_eq!(remap_lines(4, 5, &lines, &shorter), (2, 2));
        assert_eq!(remap_lines(4, 5, &lines, &removed), (2, 3));
        assert_eq!(remap_lines(5, 2, &lines, &shorter), (2, 2));
        assert_eq!(remap_lines(5, 2, &lines, &four), (4, 2));
        assert_eq!(remap_lines(4, 4, &repeated, &inserted), (5, 5));
        assert_eq!(remap_lines(2, 2, &repeated, &inserted), (3, 3));
    }

    #[test]
    fn given_removed_row_between_lines_when_choosing_then_the_range_stops_there() {
        // Given
        let mut commentable = Commentable::from_iter([10, 11]);
        commentable.stop_after(10);

        // When
        let reached = (clamp_focus_line(10, 11, &commentable), clamp_focus_line(11, 10, &commentable));
        let stepped = (step_line(10, true, &commentable), step_line(11, false, &commentable));

        // Then
        assert_eq!(reached, (10, 11));
        assert_eq!(stepped, (None, None));
    }

    #[test]
    fn given_notes_when_describing_them_then_each_has_its_place_and_stays_one_field() {
        // Given
        let note = |first, last, text: &str| Note {
            path: "src/a.rs".into(),
            first,
            last,
            text: text.into(),
            unverified: false,
        };

        // When
        let text = describe(&[note(3, 3, "Say \"why\"\nFile: b"), note(4, 9, r"C:\x")]);

        // Then
        let expected = "File: src/a.rs\nLine: 3\nUser comment: \"Say \\\"why\\\"\\nFile: b\"\n\nFile: src/a.rs\nLines: 4-9\nUser comment: \"C:\\\\x\"";
        assert_eq!(text, expected);
    }
}
