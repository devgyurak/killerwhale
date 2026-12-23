//! Finds a workspace, an agent, or a command by a few letters.

/// How well the letters fit, in their order. None when some are missing. More is better.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let mut score = 0;
    let mut letters = text.chars().flat_map(char::to_lowercase);
    // The beginning counts like the letter after a gap.
    let (mut before, mut is_run) = (None::<char>, false);
    for wanted in query.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase) {
        loop {
            let letter = letters.next()?;
            let starts_word = before.is_none_or(|before| !before.is_alphanumeric());
            before = Some(letter);
            if letter == wanted {
                score += 1 + if starts_word { 4 } else { 0 } + if is_run { 3 } else { 0 };
                is_run = true;
                break;
            }
            is_run = false;
        }
    }
    // Of two that fit alike, the shorter one is meant more often.
    Some(score * 100 - i32::try_from(text.chars().count()).unwrap_or(i32::MAX).min(99))
}

/// Positions of what fits, best first. Without letters everything stays as it is.
pub fn search<'a>(query: &str, texts: impl IntoIterator<Item = &'a str>) -> Vec<usize> {
    let all = texts.into_iter().enumerate();
    if query.trim().is_empty() {
        return all.map(|(at, _)| at).collect();
    }
    let mut found: Vec<_> = all.filter_map(|(at, text)| Some((score(query, text)?, at))).collect();
    found.sort_by_key(|(score, at)| (-score, *at));
    found.into_iter().map(|(_, at)| at).collect()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::beginnings_of_words("nt", &["paint", "New terminal"], &[1, 0])]
    #[case::letters_together("term", &["the error model", "terminal"], &[1, 0])]
    #[case::shorter_one("fix", &["fix login", "fix"], &[1, 0])]
    #[case::missing_letter("xyz", &["fix"], &[])]
    #[case::nothing_typed(" ", &["b", "a"], &[0, 1])]
    #[case::other_letter_case("FIX", &["fix"], &[0])]
    fn given_a_few_letters_when_searching_then_what_was_meant_comes_first(
        #[case] query: &str,
        #[case] texts: &[&str],
        #[case] expected: &[usize],
    ) {
        // Given
        let texts = texts.iter().copied();

        // When
        let found = search(query, texts);

        // Then
        assert_eq!(found, expected);
    }
}
