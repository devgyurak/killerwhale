//! Workspace and branch names.

use unicode_normalization::UnicodeNormalization;

/// The 255-byte file name limit minus the collision suffix (`-100`) and some room.
pub const MAX_NAME_BYTES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("the name has no letters or digits")]
    Empty,
    #[error("git does not accept this branch name: {0}")]
    BadBranch(String),
}

/// Makes a name usable for both the folder and the branch. Keeps Unicode letters and digits.
pub fn sanitize(raw: &str) -> Result<String, NameError> {
    let mut out = String::new();
    for c in raw.nfc() {
        let keep = c.is_alphanumeric() || matches!(c, '_' | '.') || is_mark(c);
        if keep {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    while out.contains("..") {
        out = out.replace("..", ".");
    }
    let mut cut = out.len().min(MAX_NAME_BYTES);
    while !out.is_char_boundary(cut) {
        cut -= 1;
    }
    out.truncate(cut);
    // Dropping `.lock` can expose another `.` or `-`, so repeat until nothing changes.
    let mut name = out.as_str();
    loop {
        let next = name.trim_matches(['-', '.']);
        let next = next.strip_suffix(".lock").unwrap_or(next);
        if next == name {
            break;
        }
        name = next;
    }
    if name.chars().any(char::is_alphanumeric) { Ok(name.to_owned()) } else { Err(NameError::Empty) }
}

/// Combining marks (accents, Indic vowels) are part of a letter. Replacing them with `-` breaks the name.
fn is_mark(c: char) -> bool {
    unicode_normalization::char::is_combining_mark(c)
}

/// Rules of `git check-ref-format --branch`, plus no leading `-`, which would read as an option.
pub fn check_branch(name: &str) -> Result<(), NameError> {
    let bad_part = |part: &str| part.is_empty() || part.starts_with('.') || part.ends_with(".lock");
    let bad = name.starts_with('-')
        || name.ends_with('.')
        || name == "@"
        || name == "HEAD"
        || name.contains("..")
        || name.contains("@{")
        || name.split('/').any(bad_part)
        || name.chars().any(|c| c.is_control() || " ~^:?*[\\".contains(c));
    if bad { Err(NameError::BadBranch(name.to_owned())) } else { Ok(()) }
}

/// Names to try on a collision: `name`, `name-2`, `name-3` …
pub fn candidates(name: &str, limit: u32) -> impl Iterator<Item = String> {
    (1..=limit).map(move |n| if n == 1 { name.to_owned() } else { format!("{name}-{n}") })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    // Boundaries ported from Orca src/main/ipc/worktrees/paths/worktree-logic.test.ts
    #[rstest]
    #[case::spaces("fix login bug", "fix-login-bug")]
    #[case::korean_decomposed("\u{1112}\u{1161}\u{11ab}글", "한글")]
    #[case::traversal("../../etc", "etc")]
    #[case::leading_dash("-rf", "rf")]
    #[case::lock_suffix("topic.lock", "topic")]
    #[case::repeated_lock("topic.lock.lock", "topic")]
    #[case::slashes("feat/login", "feat-login")]
    #[case::inner_dots("v1..2", "v1.2")]
    #[case::combining_mark("हिन्दी", "हिन्दी")]
    fn given_raw_name_when_sanitizing_then_it_is_safe(#[case] raw: &str, #[case] expected: &str) {
        // Given
        let input = raw;

        // When
        let name = sanitize(input);

        // Then
        assert_eq!(name.as_deref(), Ok(expected));
    }

    #[rstest]
    #[case::empty("")]
    #[case::symbols("///***")]
    #[case::dots("...")]
    fn given_name_without_letters_when_sanitizing_then_it_is_rejected(#[case] raw: &str) {
        // Given
        let input = raw;

        // When / Then
        assert_eq!(sanitize(input), Err(NameError::Empty));
    }

    #[test]
    fn given_long_multibyte_name_when_sanitizing_then_it_is_cut_on_a_character() {
        // Given
        let input = "가".repeat(300);

        // When
        let name = sanitize(&input).unwrap();

        // Then
        assert_eq!(name, "가".repeat(66));
    }

    #[rstest]
    #[case::option("-f")]
    #[case::range("a..b")]
    #[case::reflog("a@{1}")]
    #[case::hidden("feat/.x")]
    #[case::lock("a.lock/b")]
    #[case::space("a b")]
    #[case::empty_part("a//b")]
    #[case::newline("a\nb")]
    fn given_invalid_branch_when_checking_then_it_is_rejected(#[case] name: &str) {
        // Given
        let input = name;

        // When / Then
        assert_eq!(check_branch(input), Err(NameError::BadBranch(input.to_owned())));
    }

    #[test]
    fn given_taken_names_when_listing_candidates_then_numbers_start_at_two() {
        // Given
        let name = "fix";

        // When
        let found: Vec<_> = candidates(name, 3).collect();

        // Then
        assert_eq!(found, ["fix", "fix-2", "fix-3"]);
    }
}
