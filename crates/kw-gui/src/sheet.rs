//! Changed files one below the other, as the items of one long list. Only what is visible gets loaded and drawn.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kw_core::diff::{CONTEXT, Hunk, Marks, Pair, Row, Text, Whitespace, compare, marks, rows, side_by_side};
use kw_core::source_control::{Area, ChangedFile, Comparison, Content, Versions};
use unicode_width::UnicodeWidthStr as _;

use crate::syntax::{Ink, inks};

/// Source: Orca src/renderer/src/components/editor/combined-diff/load-sections/combined-diff-on-demand-load.ts
const MOST_AUTOMATIC: u32 = 10_000;

/// Two versions of a file, compared.
#[derive(Debug, Default)]
pub struct Body {
    pub before: Text,
    pub after: Text,
    pub hunks: Vec<Hunk>,
    /// Changed words of each hunk.
    pub marks: Vec<Option<Marks>>,
    pub before_inks: Vec<Ink>,
    pub after_inks: Vec<Ink>,
    /// Of the longest line, in narrow letters. Korean ones count as two.
    pub widest: usize,
}

impl Body {
    /// The marks of a line, on the side it is on.
    pub fn marked(&self, line: u32, is_after: bool) -> &[Range<usize>] {
        let side = |hunk: &Hunk| if is_after { hunk.after.clone() } else { hunk.before.clone() };
        let at = self.hunks.partition_point(|hunk| side(hunk).end <= line);
        let Some(hunk) = self.hunks.get(at).map(side).filter(|lines| lines.contains(&line)) else { return &[] };
        let Some(marks) = self.marks[at].as_ref() else { return &[] };
        let lines = if is_after { &marks.after } else { &marks.before };
        lines.get((line - hunk.start) as usize).map_or(&[], Vec::as_slice)
    }
}

#[derive(Debug, Clone)]
pub enum Load {
    Waiting,
    Loading,
    Ready(Arc<Body>),
    /// There is nothing to compare, for this reason.
    Nothing(&'static str),
    /// Never looks like a file without changes.
    Failed(String),
    /// Only when the user wants it.
    OnDemand(String),
}

/// Compares two versions, each with its own path. Takes long for large files.
pub fn load(versions: Versions, paths: [&Path; 2], whitespace: Whitespace, is_dark: bool) -> Load {
    let sides = [versions.before, versions.after];
    if sides.contains(&Content::TooLarge) {
        return Load::Nothing(t!("One version of this file is over 10 MB"));
    }
    if sides.contains(&Content::Binary) {
        return Load::Nothing(t!("Binary file changed"));
    }
    let is_same = sides[0] == sides[1];
    let texts = sides.map(|side| match side {
        Content::Text(text) => Text::new(text),
        _ => Some(Text::default()),
    });
    let [Some(before), Some(after)] = texts else {
        return Load::Nothing(t!("This file is too large to compare here"));
    };
    let hunks = compare(&before, &after, whitespace);
    if hunks.is_empty() {
        return Load::Nothing(match is_same {
            _ if before.is_empty() && after.is_empty() => t!("Empty file"),
            true => t!("Only its name or its mode changed"),
            false => t!("Only whitespace changed"),
        });
    }
    let widest = |text: &Text| (0..text.len()).map(|line| text.line(line).width()).max().unwrap_or(0);
    Load::Ready(Arc::new(Body {
        marks: hunks.iter().map(|hunk| marks(&before, &after, hunk)).collect(),
        before_inks: inks(before.content(), paths[0], is_dark),
        after_inks: inks(after.content(), paths[1], is_dark),
        widest: widest(&before).max(widest(&after)),
        hunks,
        before,
        after,
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Inline(Row),
    Sides(Pair),
}

impl Line {
    fn is_change(self) -> bool {
        matches!(self, Self::Inline(Row::Removed(_) | Row::Added(_)) | Self::Sides(Pair::Changed { .. }))
    }

    fn is_gone_at(self, line: u32) -> bool {
        match self {
            Self::Inline(Row::Removed(before)) => before == line,
            Self::Sides(Pair::Changed { before, .. }) => before == Some(line),
            _ => false,
        }
    }

    fn is_only_gone(self) -> bool {
        matches!(self, Self::Inline(Row::Removed(_)) | Self::Sides(Pair::Changed { after: None, .. }))
    }

    /// Its number in the new version, if it is there and shown.
    pub fn after(self) -> Option<u32> {
        match self {
            Self::Inline(Row::Same { after, .. } | Row::Added(after)) | Self::Sides(Pair::Same { after, .. }) => {
                Some(after)
            }
            Self::Sides(Pair::Changed { after, .. }) => after,
            Self::Inline(Row::Removed(_) | Row::Folded { .. }) | Self::Sides(Pair::Folded { .. }) => None,
        }
    }

    /// Its number in the new version, or in the old one if it is gone.
    fn number(self) -> u32 {
        match self {
            Self::Inline(Row::Same { after, .. } | Row::Added(after) | Row::Folded { after, .. }) => after,
            Self::Inline(Row::Removed(before)) => before,
            Self::Sides(Pair::Same { after, .. } | Pair::Folded { after, .. }) => after,
            Self::Sides(Pair::Changed { before, after }) => after.or(before).unwrap_or(0),
        }
    }
}

pub struct Section {
    pub file: ChangedFile,
    pub comparison: Comparison,
    pub load: Load,
    /// What is shown is older than the file.
    pub is_stale: bool,
    pub is_folded: bool,
    lines: Vec<Line>,
    /// First hidden line of each part the user has unfolded.
    open: BTreeSet<u32>,
}

impl Section {
    fn new(file: ChangedFile, comparison: Comparison) -> Self {
        let load = match file.lines {
            Some(lines) if lines.added.saturating_add(lines.removed) > MOST_AUTOMATIC => {
                Load::OnDemand(t!("{count} lines changed", count = lines.added.saturating_add(lines.removed)))
            }
            _ => Load::Waiting,
        };
        Self { file, comparison, load, is_stale: false, is_folded: false, lines: Vec::new(), open: BTreeSet::new() }
    }

    fn arrange(&mut self, is_split: bool) {
        self.lines = match &self.load {
            Load::Ready(body) => {
                let rows = rows(&body.before, &body.hunks, Some(CONTEXT), |line| self.open.contains(&line));
                match is_split {
                    true => side_by_side(&rows).into_iter().map(Line::Sides).collect(),
                    false => rows.into_iter().map(Line::Inline).collect(),
                }
            }
            _ => Vec::new(),
        };
    }

    /// Its heading, and its lines or the reason why there are none.
    fn len(&self) -> usize {
        if self.is_folded { 1 } else { 1 + self.lines.len().max(1) }
    }

    pub fn wants_loading(&self) -> bool {
        matches!(self.load, Load::Waiting) || self.is_stale
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Heading(usize),
    /// Instead of lines.
    Notice(usize),
    Line(usize, Line),
}

impl Item {
    pub fn section(self) -> usize {
        match self {
            Self::Heading(section) | Self::Notice(section) | Self::Line(section, _) => section,
        }
    }
}

/// Which file it is, while the list changes. The same path can be staged and changed again.
pub type Key = (Area, PathBuf);

#[derive(Default)]
pub struct Sheet {
    sections: Vec<Section>,
    /// First item of each section, and the end.
    starts: Vec<usize>,
    is_split: bool,
}

impl Sheet {
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    pub fn len(&self) -> usize {
        self.starts.last().copied().unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    fn count(&mut self) {
        let mut at = 0;
        self.starts.clear();
        self.starts.push(0);
        for section in &self.sections {
            at += section.len();
            self.starts.push(at);
        }
    }

    pub fn items(&self, section: usize) -> Range<usize> {
        self.starts[section]..self.starts[section + 1]
    }

    pub fn item(&self, at: usize) -> Option<Item> {
        if at >= self.len() {
            return None;
        }
        let section = self.starts.partition_point(|start| *start <= at) - 1;
        let Some(line) = (at - self.starts[section]).checked_sub(1) else { return Some(Item::Heading(section)) };
        let line = self.sections[section].lines.get(line);
        Some(line.map_or(Item::Notice(section), |line| Item::Line(section, *line)))
    }

    pub fn find(&self, (area, path): &Key) -> Option<usize> {
        self.sections.iter().position(|section| section.file.area == *area && section.file.path == *path)
    }

    /// Adds a file that is not in the list, such as one reached from the class diagram beyond the cap.
    pub fn add(&mut self, file: ChangedFile, comparison: Comparison) -> bool {
        if self.find(&(file.area, file.path.clone())).is_some() {
            return false;
        }
        self.sections.push(Section::new(file, comparison));
        self.count();
        true
    }

    /// Takes a new list of files. What is loaded stays until its newer version has arrived. Returns false when the
    /// list looks the same as before.
    pub fn update(&mut self, files: Vec<(ChangedFile, Comparison)>) -> bool {
        let is_same = self.sections.len() == files.len()
            && self.sections.iter().zip(&files).all(|(old, (file, by))| old.file == *file && old.comparison == *by);
        if is_same {
            return false;
        }
        let old = std::mem::take(&mut self.sections).into_iter();
        let mut old: HashMap<Key, Section> =
            old.map(|section| ((section.file.area, section.file.path.clone()), section)).collect();
        let is_split = self.is_split;
        self.sections = files
            .into_iter()
            .map(|(file, comparison)| {
                let Some(mut section) = old.remove(&(file.area, file.path.clone())) else {
                    return Section::new(file, comparison);
                };
                let is_other = file.stamp != section.file.stamp
                    || file.original != section.file.original
                    || comparison != section.comparison;
                (section.file, section.comparison) = (file, comparison);
                if is_other {
                    match section.load {
                        Load::OnDemand(_) | Load::Waiting => {}
                        // An answer that is on its way may be about the older version.
                        _ => section.is_stale = true,
                    }
                }
                section.arrange(is_split);
                section
            })
            .collect();
        self.count();
        true
    }

    /// Changes one section. Returns the items it had, and how many it has now.
    pub fn change(&mut self, section: usize, change: impl FnOnce(&mut Section)) -> (Range<usize>, usize) {
        let before = self.items(section);
        change(&mut self.sections[section]);
        self.sections[section].arrange(self.is_split);
        self.count();
        (before, self.items(section).len())
    }

    pub fn unfold(&mut self, section: usize, line: u32) -> (Range<usize>, usize) {
        self.change(section, |section| {
            section.open.insert(line);
        })
    }

    pub fn split(&mut self, is_split: bool) {
        self.is_split = is_split;
        self.sections.iter_mut().for_each(|section| section.arrange(is_split));
        self.count();
    }

    pub fn is_split(&self) -> bool {
        self.is_split
    }

    pub fn fold_all(&mut self, is_folded: bool) {
        self.sections.iter_mut().for_each(|section| section.is_folded = is_folded);
        self.count();
    }

    /// Everything has to be compared again.
    pub fn reload(&mut self) {
        for section in &mut self.sections {
            if !matches!(section.load, Load::OnDemand(_) | Load::Waiting) {
                section.is_stale = true;
            }
        }
    }

    pub fn widest(&self) -> usize {
        let widths = self.sections.iter().map(|section| match &section.load {
            Load::Ready(body) => body.widest,
            _ => 0,
        });
        widths.max().unwrap_or(0)
    }

    /// First item of a change. A file whose changes are not known yet counts as one.
    fn starts_change(&self, at: usize) -> bool {
        let is_change = |at: usize| matches!(self.item(at), Some(Item::Line(_, line)) if line.is_change());
        matches!(self.item(at), Some(Item::Notice(_))) || (is_change(at) && !(at > 0 && is_change(at - 1)))
    }

    pub fn next_change(&self, from: Option<usize>) -> Option<usize> {
        (from.map_or(0, |from| from + 1)..self.len()).find(|at| self.starts_change(*at))
    }

    pub fn previous_change(&self, from: usize) -> Option<usize> {
        (0..from.min(self.len())).rev().find(|at| self.starts_change(*at))
    }

    /// Something that stays the same while files come and go: the number of a line, and whether that is gone from the new
    /// version. Two lines of a change can have one number.
    pub fn place_of(&self, at: usize) -> Option<(Key, Option<(u32, bool)>)> {
        let item = self.item(at)?;
        let file = &self.sections[item.section()].file;
        let line = if let Item::Line(_, line) = item { Some((line.number(), line.is_only_gone())) } else { None };
        Some(((file.area, file.path.clone()), line))
    }

    /// The item that shows a line of the new version, or of the old one, also when it is folded away there.
    pub fn at_line(&self, key: &Key, line: u32, is_gone: bool) -> Option<usize> {
        let section = self.find(key)?;
        let lines = &self.sections[section].lines;
        let own = if is_gone { lines.iter().position(|it| it.is_gone_at(line)) } else { None };
        let is_before = |it: &Line| !it.is_only_gone() && it.number() <= line;
        let at = own.or_else(|| lines.iter().rposition(is_before)).unwrap_or(0);
        Some((self.items(section).start + 1 + at).min(self.items(section).end - 1))
    }

    /// The item at a place, or the closest one that is left.
    pub fn at_place(&self, (key, line): &(Key, Option<(u32, bool)>)) -> Option<usize> {
        let section = self.find(key)?;
        let items = self.items(section);
        let Some((line, is_gone)) = *line else { return Some(items.start) };
        let lines = &self.sections[section].lines;
        let nearest = if is_gone {
            let own = lines.iter().position(|candidate| candidate.is_gone_at(line));
            own.or_else(|| lines.iter().position(|candidate| candidate.number() >= line))
        } else {
            lines.iter().position(|candidate| !candidate.is_only_gone() && candidate.number() >= line)
        };
        Some((items.start + 1 + nearest.unwrap_or(lines.len())).min(items.end - 1))
    }
}

#[cfg(test)]
mod tests {
    use kw_core::git::ChangeKind;
    use kw_core::source_control::LineCount;
    use rstest::rstest;

    use super::*;

    fn file(path: &str, stamp: u64) -> (ChangedFile, Comparison) {
        let file = ChangedFile {
            path: path.into(),
            original: None,
            area: Area::Changes,
            kind: ChangeKind::Modified,
            conflict: None,
            submodule: None,
            lines: Some(LineCount { added: 1, removed: 1 }),
            stamp,
            on_disk: 0,
        };
        (file, Comparison::Unstaged)
    }

    fn text(content: &str) -> Content {
        Content::Text(content.to_owned())
    }

    fn compared(before: Content, after: Content) -> Load {
        load(Versions { before, after }, [Path::new("notes"); 2], Whitespace::Ignored, true)
    }

    fn colors(load: Load) -> [Vec<Ink>; 2] {
        match load {
            Load::Ready(body) => [body.before_inks.clone(), body.after_inks.clone()],
            _ => [vec![], vec![]],
        }
    }

    /// Twenty lines of which the second and the last one changed.
    fn body() -> Load {
        let before: String = (0..20).map(|line| format!("line {line}\n")).collect();
        let after = before.replace("line 1\n", "first\n").replace("line 19\n", "last\n");
        compared(text(&before), text(&after))
    }

    fn sheet() -> Sheet {
        let mut sheet = Sheet::default();
        sheet.update(vec![file("a", 1), file("b", 1)]);
        sheet.change(0, |section| section.load = body());
        sheet
    }

    #[test]
    fn given_script_that_became_a_file_with_another_ending_when_loading_it_then_each_version_has_its_own_colors() {
        // Given
        let versions =
            || Versions { before: text("#!/usr/bin/env python3\ndef a(): pass\n"), after: text("local a = 1\n") };
        let [script, lua] = ["bin/run", "run.lua"].map(Path::new);

        // When
        let [before, after] = colors(load(versions(), [script, lua], Whitespace::Shown, true));

        // Then
        let [as_script, _] = colors(load(versions(), [script; 2], Whitespace::Shown, true));
        let [as_lua, only_lua] = colors(load(versions(), [lua; 2], Whitespace::Shown, true));
        assert_eq!((&before, &after), (&as_script, &only_lua));
        assert_ne!(before, as_lua);
    }

    #[rstest]
    #[case::narrow("abc", 3)]
    #[case::korean("\u{ac00}\u{b098} a", 6)]
    fn given_long_line_when_loading_it_then_one_can_scroll_as_far_as_its_letters_go(
        #[case] line: &str,
        #[case] expected: usize,
    ) {
        // Given
        let mut sheet = sheet();

        // When
        sheet.change(1, |section| section.load = compared(text("x"), text(line)));
        sheet.change(0, |section| section.load = Load::Waiting);

        // Then
        assert_eq!(sheet.widest(), expected);
    }

    #[test]
    fn given_loaded_and_waiting_files_when_listing_then_each_has_a_heading_and_lines_or_a_notice() {
        // Given
        let sheet = sheet();

        // When
        let items: Vec<_> = (0..sheet.len()).map(|at| sheet.item(at).unwrap()).collect();

        // Then
        // Line 0, the change, lines 2 to 4, the fold, lines 16 to 18, and the other change.
        let folded = Row::Folded { before: 5, after: 5, lines: 11 };
        assert_eq!(items.len(), 1 + 1 + 2 + 3 + 1 + 3 + 2 + 2);
        assert_eq!((items[0], items[7]), (Item::Heading(0), Item::Line(0, Line::Inline(folded))));
        assert_eq!((items[13], items[14], sheet.item(15)), (Item::Heading(1), Item::Notice(1), None));
    }

    #[test]
    fn given_folded_lines_when_unfolding_then_only_that_file_gets_longer() {
        // Given
        let mut sheet = sheet();

        // When
        let (before, now) = sheet.unfold(0, 5);

        // Then
        assert_eq!((before, now), (0..13, 1 + 22));
        assert_eq!(sheet.item(23), Some(Item::Heading(1)));
    }

    #[test]
    fn given_changes_when_stepping_then_each_is_reached_once_in_both_directions() {
        // Given
        let sheet = sheet();

        // When
        let down: Vec<_> = std::iter::successors(sheet.next_change(None), |at| sheet.next_change(Some(*at))).collect();
        let up: Vec<_> =
            std::iter::successors(sheet.previous_change(sheet.len()), |at| sheet.previous_change(*at)).collect();

        // Then
        assert_eq!((down, up), (vec![2, 11, 14], vec![14, 11, 2]));
    }

    #[test]
    fn given_file_that_changes_again_when_updating_then_the_old_comparison_stays_until_the_new_one_is_there() {
        // Given
        let mut sheet = sheet();
        let place = sheet.place_of(5).unwrap();

        // When
        let changed = sheet.update(vec![file("0", 1), file("a", 2), file("b", 1)]);

        // Then
        let a = &sheet.sections()[1];
        assert!(changed && a.is_stale && matches!(a.load, Load::Ready(_)));
        assert_eq!(sheet.at_place(&place), Some(5 + 2));
        assert!(!sheet.update(vec![file("0", 1), file("a", 2), file("b", 1)]));
    }

    #[rstest]
    #[case::removed(1, true, 2)]
    #[case::added(1, false, 3)]
    #[case::folded(9, false, 7)]
    #[case::not_really_removed(9, true, 7)]
    #[case::last(19, false, 12)]
    #[case::beyond_the_end(500, false, 12)]
    fn given_line_of_one_version_when_looking_for_it_then_the_item_that_shows_it_is_found(
        #[case] line: u32,
        #[case] is_gone: bool,
        #[case] expected: usize,
    ) {
        // Given
        let sheet = sheet();

        // When
        let found = sheet.at_line(&(Area::Changes, "a".into()), line, is_gone);

        // Then
        assert_eq!(found, Some(expected));
    }

    /// Why no lines are shown.
    fn reason(load: &Load) -> String {
        match load {
            Load::Nothing(why) => (*why).to_owned(),
            Load::OnDemand(why) => why.clone(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn given_very_many_changed_lines_when_listing_then_the_file_waits_for_the_user() {
        // Given
        let mut huge = file("huge", 1);
        huge.0.lines = Some(LineCount { added: MOST_AUTOMATIC, removed: 1 });
        let mut sheet = Sheet::default();

        // When
        sheet.update(vec![huge]);

        // Then
        assert_eq!(reason(&sheet.sections()[0].load), "10001 lines changed");
        assert!(!sheet.sections()[0].wants_loading());
    }

    #[rstest]
    #[case::binary(text("a"), Content::Binary, "Binary file changed")]
    #[case::huge(Content::TooLarge, text("a"), "One version of this file is over 10 MB")]
    #[case::renamed(text("a\n"), text("a\n"), "Only its name or its mode changed")]
    #[case::indented(text("a\n"), text("  a\n"), "Only whitespace changed")]
    #[case::empty(Content::Missing, text(""), "Empty file")]
    fn given_versions_without_lines_to_show_when_loading_then_the_reason_is_told(
        #[case] before: Content,
        #[case] after: Content,
        #[case] expected: &str,
    ) {
        // Given
        let versions = (before, after);

        // When
        let loaded = compared(versions.0, versions.1);

        // Then
        assert_eq!(reason(&loaded), expected);
    }

    #[test]
    fn given_replaced_words_when_asking_for_a_line_then_its_own_marks_are_found() {
        // Given
        let Load::Ready(body) = compared(text("same\nlet a = 1;\n"), text("same\nlet b = 1;\n")) else {
            panic!("expected a comparison")
        };

        // When
        let marked = [(0, true), (1, false), (1, true), (2, true)]
            .map(|(line, after)| body.marked(line, after).first().cloned());

        // Then
        assert_eq!(marked, [None, Some(4..5), Some(4..5), None]);
    }
}
