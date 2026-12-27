//! Looks for words in a text that somebody reads.

use std::ops::Range;

/// Where the words are, at most so many of them, and whether there are more. Large and small letters are the same, and
/// no two places overlap.
pub fn seek(text: &str, words: &str, most: usize) -> (Vec<Range<usize>>, bool) {
    let mut small = String::with_capacity(text.len());
    // Where each letter begins, in small letters and in the text. One letter may become several.
    let mut begins = Vec::with_capacity(text.len());
    for (at, letter) in text.char_indices() {
        begins.push((small.len(), at));
        small.extend(letter.to_lowercase());
    }
    begins.push((small.len(), text.len()));
    let words: String = words.chars().flat_map(char::to_lowercase).collect();
    if words.is_empty() {
        return (Vec::new(), false);
    }
    // None in the middle of a letter.
    let begin = |place: usize| {
        let found = begins.binary_search_by_key(&place, |(small, _)| *small).ok()?;
        Some(begins[found].1)
    };
    let mut places =
        small.match_indices(&words).filter_map(|(at, _)| Some(begin(at)?..begin(at + words.len())?)).fuse();
    let first = places.by_ref().take(most).collect();
    (first, places.next().is_some())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::other_letter_case("A Word, a word", "WORD", &["Word", "word"])]
    #[case::korean("\u{d55c}\u{ae00}\u{c744} \u{c4f4}\u{b2e4}", "\u{ae00}", &["\u{ae00}"])]
    #[case::letter_that_becomes_two("a \u{130}stanbul b", "stanbul", &["stanbul"])]
    #[case::overlapping("aaaa", "aa", &["aa", "aa"])]
    #[case::signs_of_patterns("a.b axb", "a.b", &["a.b"])]
    #[case::nothing("abc", "", &[])]
    #[case::not_there("abc", "d", &[])]
    fn given_text_when_looking_for_words_then_each_place_is_found(
        #[case] text: &str,
        #[case] words: &str,
        #[case] expected: &[&str],
    ) {
        // Given
        let most = 10;

        // When
        let (places, is_cut) = seek(text, words, most);

        // Then
        assert_eq!(places.into_iter().map(|place| &text[place]).collect::<Vec<_>>(), expected);
        assert!(!is_cut);
    }

    #[rstest]
    #[case::more("a a a", true)]
    #[case::just_as_many("a a", false)]
    fn given_word_that_is_there_very_often_when_looking_for_it_then_only_so_many_are_found(
        #[case] text: &str,
        #[case] expected: bool,
    ) {
        // Given
        let most = 2;

        // When
        let (places, is_cut) = seek(text, "a", most);

        // Then
        assert_eq!((places, is_cut), (vec![0..1, 2..3], expected));
    }
}
