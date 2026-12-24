//! What changed between two versions of a text, in the form a view shows it.

use std::hash::{Hash, Hasher};
use std::ops::Range;

use imara_diff::{Algorithm, Diff, IndentHeuristic, IndentLevel, InternedInput, TokenSource};

/// Larger texts are not compared. Source: Orca src/shared/source-control/diff/large-diff-render-limit.ts
pub const MAX_BYTES: usize = 6_000_000;
pub const MAX_LINES: usize = 120_000;
/// Longer changes get no marks within their lines: nobody reads those word by word.
const MAX_WORDS: usize = 4_000;
/// Unchanged lines that stay visible around a change.
pub const CONTEXT: u32 = 3;

/// A text with fast access to its lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Text {
    content: String,
    /// Where each line begins.
    starts: Vec<u32>,
}

impl Text {
    /// None when it is too large to compare.
    pub fn new(content: String) -> Option<Self> {
        if content.len() > MAX_BYTES {
            return None;
        }
        let mut starts = Vec::new();
        let mut at = 0;
        for line in content.split_inclusive('\n') {
            starts.push(u32::try_from(at).ok()?);
            at += line.len();
        }
        (starts.len() <= MAX_LINES).then_some(Self { content, starts })
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    /// Never more than `MAX_LINES`.
    pub fn len(&self) -> u32 {
        u32::try_from(self.starts.len()).unwrap_or(u32::MAX)
    }

    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    /// Where a line begins in the content.
    pub fn start(&self, line: u32) -> usize {
        self.starts.get(line as usize).map_or(self.content.len(), |start| *start as usize)
    }

    /// With what ends the line. Empty when there is no such line.
    fn whole_line(&self, line: u32) -> &str {
        let at = |line: usize| self.starts.get(line).map(|start| *start as usize);
        let Some(start) = at(line as usize) else { return "" };
        &self.content[start..at(line as usize + 1).unwrap_or(self.content.len())]
    }

    /// Without what ends the line.
    pub fn line(&self, line: u32) -> &str {
        let whole = self.whole_line(line);
        let whole = whole.strip_suffix('\n').unwrap_or(whole);
        whole.strip_suffix('\r').unwrap_or(whole)
    }
}

/// Which differences count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Whitespace {
    /// A line that is only indented differently, or has other space at its end, is the same line.
    #[default]
    Ignored,
    Shown,
}

/// Lines that were replaced by others. One of the ranges can be empty, never both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub before: Range<u32>,
    pub after: Range<u32>,
}

/// Lines are the same when their keys are.
struct Line<'a> {
    whole: &'a str,
    key: &'a str,
}

impl PartialEq for Line<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Line<'_> {}

impl Hash for Line<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

struct Lines<'a>(&'a Text, Whitespace);

impl<'a> TokenSource for Lines<'a> {
    type Token = Line<'a>;
    type Tokenizer = Box<dyn Iterator<Item = Line<'a>> + 'a>;

    fn tokenize(&self) -> Self::Tokenizer {
        let Self(text, whitespace) = *self;
        Box::new((0..text.len()).map(move |line| {
            let whole = text.whole_line(line);
            Line { whole, key: if whitespace == Whitespace::Ignored { whole.trim() } else { whole } }
        }))
    }

    fn estimate_tokens(&self) -> u32 {
        self.0.len()
    }
}

/// The changes in the order of the text.
pub fn compare(before: &Text, after: &Text, whitespace: Whitespace) -> Vec<Hunk> {
    let input = InternedInput::new(Lines(before, whitespace), Lines(after, whitespace));
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    // Where a change could begin at several lines, take the one that fits the indentation.
    let indent = |token| IndentLevel::for_ascii_line(input.interner[token].whole.bytes(), 4);
    diff.postprocess_with_heuristic(&input, IndentHeuristic::new(indent));
    diff.hunks().map(|hunk| Hunk { before: hunk.before, after: hunk.after }).collect()
}

/// One line of a view. Numbers count from 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Same {
        before: u32,
        after: u32,
    },
    Removed(u32),
    Added(u32),
    /// Stands for that many lines that did not change, beginning with these.
    Folded {
        before: u32,
        after: u32,
        lines: u32,
    },
}

/// Both versions in one column, the old lines of a change above the new ones. `context` is how many unchanged lines stay
/// around a change; None shows them all. `is_open` tells which folds, by the first line of the new version, are open.
pub fn rows(before: &Text, hunks: &[Hunk], context: Option<u32>, is_open: impl Fn(u32) -> bool) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut at = (0, 0);
    let ends = std::iter::once(None);
    for hunk in hunks.iter().map(Some).chain(ends) {
        let end = hunk.map_or(before.len(), |hunk| hunk.before.start);
        let same = end.saturating_sub(at.0);
        let same_row = |line: u32| Row::Same { before: at.0 + line, after: at.1 + line };
        // Nothing needs to stay before the first change and after the last one.
        let top = if at == (0, 0) { 0 } else { context.unwrap_or(same) };
        let bottom = if hunk.is_none() { 0 } else { context.unwrap_or(same) };
        let hidden = same.saturating_sub(top.saturating_add(bottom));
        // A fold that hides one line takes as much room as the line.
        if context.is_none() || hidden <= 1 || is_open(at.1 + top) {
            rows.extend((0..same).map(same_row));
        } else {
            rows.extend((0..top).map(same_row));
            rows.push(Row::Folded { before: at.0 + top, after: at.1 + top, lines: hidden });
            rows.extend((top + hidden..same).map(same_row));
        }
        let Some(hunk) = hunk else { break };
        rows.extend(hunk.before.clone().map(Row::Removed));
        rows.extend(hunk.after.clone().map(Row::Added));
        at = (hunk.before.end, hunk.after.end);
    }
    rows
}

/// A line of a view with a column for each version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pair {
    Same { before: u32, after: u32 },
    Changed { before: Option<u32>, after: Option<u32> },
    Folded { before: u32, after: u32, lines: u32 },
}

/// Puts the old lines of each change next to the new ones.
pub fn side_by_side(rows: &[Row]) -> Vec<Pair> {
    let mut pairs = Vec::with_capacity(rows.len());
    // The first pair of the current change that has no new line yet.
    let mut open = 0;
    for row in rows {
        match *row {
            Row::Same { before, after } => pairs.push(Pair::Same { before, after }),
            Row::Folded { before, after, lines } => pairs.push(Pair::Folded { before, after, lines }),
            Row::Removed(line) => {
                pairs.push(Pair::Changed { before: Some(line), after: None });
                continue;
            }
            Row::Added(line) => {
                if let Some(Pair::Changed { after: after @ None, .. }) = pairs.get_mut(open) {
                    *after = Some(line);
                } else {
                    pairs.push(Pair::Changed { before: None, after: Some(line) });
                }
                open += 1;
                continue;
            }
        }
        open = pairs.len();
    }
    pairs
}

/// Parts of the lines of a change that differ, as bytes within each line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marks {
    pub before: Vec<Vec<Range<usize>>>,
    pub after: Vec<Vec<Range<usize>>>,
}

/// A word, or one character of any other kind. `line` counts from the first line of the change.
struct Word<'a> {
    text: &'a str,
    line: usize,
    start: usize,
}

fn words<'a>(text: &'a Text, lines: &Range<u32>) -> Vec<Word<'a>> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut words: Vec<Word<'a>> = Vec::new();
    for (at, line) in lines.clone().enumerate() {
        let line = text.line(line);
        let mut in_word = false;
        for (start, c) in line.char_indices() {
            let end = start + c.len_utf8();
            match words.last_mut().filter(|_| in_word && is_word(c)) {
                Some(word) => word.text = &line[word.start..end],
                None => words.push(Word { text: &line[start..end], line: at, start }),
            }
            in_word = is_word(c);
        }
        if words.len() > MAX_WORDS {
            break;
        }
    }
    words
}

struct Words<'a, 'w>(&'w [Word<'a>]);

impl<'a, 'w> TokenSource for Words<'a, 'w> {
    type Token = &'a str;
    type Tokenizer = std::iter::Map<std::slice::Iter<'w, Word<'a>>, fn(&Word<'a>) -> &'a str>;

    fn tokenize(&self) -> Self::Tokenizer {
        self.0.iter().map(|word| word.text)
    }

    fn estimate_tokens(&self) -> u32 {
        u32::try_from(self.0.len()).unwrap_or(u32::MAX)
    }
}

/// What differs within the lines of a change. None when marks would not help: only one version has lines, there are too
/// many, or the lines have little in common.
pub fn marks(before: &Text, after: &Text, hunk: &Hunk) -> Option<Marks> {
    if hunk.before.is_empty() || hunk.after.is_empty() {
        return None;
    }
    let (old, new) = (words(before, &hunk.before), words(after, &hunk.after));
    if old.len() > MAX_WORDS || new.len() > MAX_WORDS {
        return None;
    }
    let input = InternedInput::new(Words(&old), Words(&new));
    let mut diff = Diff::compute(Algorithm::Myers, &input);
    diff.postprocess_no_heuristic(&input);
    let is_blank = |word: &Word<'_>| word.text.trim().is_empty();
    let common = (0..).zip(&old).filter(|(at, word)| !is_blank(word) && !diff.is_removed(*at)).count();
    let most = old.iter().filter(|word| !is_blank(word)).count().max(new.iter().filter(|word| !is_blank(word)).count());
    if common * 3 < most {
        return None;
    }
    Some(Marks {
        before: marked(&old, &hunk.before, |at| diff.is_removed(at)),
        after: marked(&new, &hunk.after, |at| diff.is_added(at)),
    })
}

fn marked(words: &[Word<'_>], lines: &Range<u32>, differs: impl Fn(u32) -> bool) -> Vec<Vec<Range<usize>>> {
    let mut marks: Vec<Vec<Range<usize>>> = vec![Vec::new(); lines.len()];
    for (_, word) in (0..).zip(words).filter(|(at, _)| differs(*at)) {
        let Some(line) = marks.get_mut(word.line) else { continue };
        let end = word.start + word.text.len();
        match line.last_mut().filter(|last| last.end == word.start) {
            Some(last) => last.end = end,
            None => line.push(word.start..end),
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    type Ranges = Vec<Vec<Range<usize>>>;

    fn text(content: &str) -> Text {
        Text::new(content.to_owned()).unwrap()
    }

    fn changes(before: &str, after: &str, whitespace: Whitespace) -> Vec<(Range<u32>, Range<u32>)> {
        let hunks = compare(&text(before), &text(after), whitespace);
        hunks.into_iter().map(|hunk| (hunk.before, hunk.after)).collect()
    }

    /// What the view shows, one character per line and `-`, `+`, or the number of folded lines.
    fn shown(before: &str, after: &str, context: Option<u32>, open: Option<u32>) -> String {
        let (before, after) = (text(before), text(after));
        let hunks = compare(&before, &after, Whitespace::Shown);
        let show = |row: Row| match row {
            Row::Same { before: old, after: new } => {
                assert_eq!(before.line(old), after.line(new));
                format!(" {}", after.line(new))
            }
            Row::Removed(line) => format!("-{}", before.line(line)),
            Row::Added(line) => format!("+{}", after.line(line)),
            Row::Folded { lines, .. } => format!("[{lines}]"),
        };
        rows(&before, &hunks, context, |at| Some(at) == open).into_iter().map(show).collect()
    }

    #[rstest]
    #[case::nothing("a\nb\n", "a\nb\n", vec![])]
    #[case::replaced("a\nb\nc\n", "a\nx\nc\n", vec![(1..2, 1..2)])]
    #[case::added("a\nc\n", "a\nb\nc\n", vec![(1..1, 1..2)])]
    #[case::removed("a\nb\nc\n", "a\nc\n", vec![(1..2, 1..1)])]
    #[case::new_file("", "a\nb", vec![(0..0, 0..2)])]
    #[case::deleted_file("a\n", "", vec![(0..1, 0..0)])]
    #[case::whole_function("f {\n}\n", "f {\n}\ng {\n}\n", vec![(2..2, 2..4)])]
    fn given_two_versions_when_comparing_then_the_changed_lines_are_found(
        #[case] before: &str,
        #[case] after: &str,
        #[case] expected: Vec<(Range<u32>, Range<u32>)>,
    ) {
        // Given / prepared by the cases
        let whitespace = Whitespace::Shown;

        // When
        let changes = changes(before, after, whitespace);

        // Then
        assert_eq!(changes, expected);
    }

    #[rstest]
    #[case::indentation("a\n", "    a\n")]
    #[case::end_of_the_line("a\n", "a  \n")]
    #[case::kind_of_line_end("a\n", "a\r\n")]
    #[case::no_line_end("a\n", "a")]
    fn given_only_other_space_when_comparing_then_it_counts_only_if_wanted(#[case] before: &str, #[case] after: &str) {
        // Given
        let kinds = [Whitespace::Ignored, Whitespace::Shown];

        // When
        let counts = kinds.map(|kind| changes(before, after, kind).len());

        // Then
        assert_eq!(counts, [0, 1]);
    }

    #[rstest]
    #[case::everything(None, None, " a b c d-e+E f g h i")]
    #[case::folded(Some(1), None, "[3] d-e+E f[3]")]
    #[case::opened(Some(1), Some(0), " a b c d-e+E f[3]")]
    #[case::fold_of_one_line(Some(3), None, " a b c d-e+E f g h i")]
    fn given_change_when_making_rows_then_what_is_far_from_it_is_folded(
        #[case] context: Option<u32>,
        #[case] open: Option<u32>,
        #[case] expected: &str,
    ) {
        // Given
        let (before, after) = ("a\nb\nc\nd\ne\nf\ng\nh\ni\n", "a\nb\nc\nd\nE\nf\ng\nh\ni\n");

        // When
        let rows = shown(before, after, context, open);

        // Then
        assert_eq!(rows, expected);
    }

    #[test]
    fn given_no_change_when_making_rows_then_all_is_one_fold() {
        // Given
        let same = "a\nb\nc\n";

        // When
        let rows = shown(same, same, Some(3), None);

        // Then
        assert_eq!(rows, "[3]");
    }

    #[test]
    fn given_changes_of_different_length_when_shown_side_by_side_then_lines_face_each_other() {
        // Given
        let rows = [
            Row::Removed(0),
            Row::Added(0),
            Row::Added(1),
            Row::Same { before: 1, after: 2 },
            Row::Removed(2),
            Row::Removed(3),
            Row::Added(3),
        ];

        // When
        let pairs = side_by_side(&rows);

        // Then
        let changed = |before, after| Pair::Changed { before, after };
        let expected = [
            changed(Some(0), Some(0)),
            changed(None, Some(1)),
            Pair::Same { before: 1, after: 2 },
            changed(Some(2), Some(3)),
            changed(Some(3), None),
        ];
        assert_eq!(pairs, expected);
    }

    #[rstest]
    #[case::one_word("let a = old_name(1);\n", "let a = new_name(1);\n", Some((vec![vec![8..16]], vec![vec![8..16]])))]
    #[case::wide_characters("\u{d55c}\u{ae00} a\n", "\u{d55c}\u{ae00} b\n", Some((vec![vec![7..8]], vec![vec![7..8]])))]
    #[case::next_to_each_other("f(a, b)\n", "f(a)\n", Some((vec![vec![3..6]], vec![vec![]])))]
    #[case::nothing_in_common("alpha beta gamma\n", "one two three\n", None)]
    #[case::little_of_the_longer_one("a b\n", "a b c d e f g h\n", None)]
    #[case::only_added("", "a\n", None)]
    fn given_changed_line_when_marking_then_the_words_that_differ_are_marked(
        #[case] before: &str,
        #[case] after: &str,
        #[case] expected: Option<(Ranges, Ranges)>,
    ) {
        // Given
        let (before, after) = (text(before), text(after));
        let hunk = compare(&before, &after, Whitespace::Shown).remove(0);

        // When
        let marks = marks(&before, &after, &hunk);

        // Then
        assert_eq!(marks, expected.map(|(before, after)| Marks { before, after }));
    }

    #[rstest]
    #[case::bytes("a".repeat(6_000_001), false)]
    #[case::lines("\n".repeat(120_001), false)]
    #[case::just_small_enough("\n".repeat(120_000), true)]
    fn given_large_text_when_reading_its_lines_then_there_is_a_limit(#[case] content: String, #[case] expected: bool) {
        // Given / prepared by the cases

        // When
        let is_read = Text::new(content).is_some();

        // Then
        assert_eq!(is_read, expected);
    }

    /// Small texts of few different lines, which leads through all the ways a change can be moved.
    fn invented(seed: u64) -> Text {
        // xorshift64
        let next = |state: &u64| {
            let state = state ^ (state << 13);
            let state = state ^ (state >> 7);
            Some(state ^ (state << 17))
        };
        let mut numbers = std::iter::successors(next(&(seed + 1)), next).skip(8).map(|n| n >> 20);
        let length = numbers.next().unwrap() % 12;
        let line = |n: u64| ["a\n", "  b\n", "\n", "    c\n"][(n % 4) as usize];
        text(&numbers.take(usize::try_from(length).unwrap()).map(line).collect::<String>())
    }

    /// Both versions, put together again from the rows.
    fn read_back(before: &Text, after: &Text) -> (String, String) {
        let (mut old, mut new) = (String::new(), String::new());
        for row in rows(before, &compare(before, after, Whitespace::Shown), None, |_| false) {
            if let Row::Same { before: line, .. } | Row::Removed(line) = row {
                old += before.whole_line(line);
            }
            if let Row::Same { after: line, .. } | Row::Added(line) = row {
                new += after.whole_line(line);
            }
        }
        (old, new)
    }

    #[test]
    fn given_any_two_texts_when_making_rows_then_each_version_can_be_read_from_them() {
        // Given
        let pairs: Vec<_> = (0..3_000).map(|seed| (invented(seed), invented(seed + 90_001))).collect();

        // When
        let read: Vec<_> = pairs.iter().map(|(before, after)| read_back(before, after)).collect();

        // Then
        let expected: Vec<_> = pairs.iter().map(|(old, new)| (old.content.clone(), new.content.clone())).collect();
        assert_eq!(read, expected);
    }
}
