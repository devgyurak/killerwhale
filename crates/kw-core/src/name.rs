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

/// Longer runs of accents are not text, and normalizing them takes quadratic time.
const MAX_MARKS: usize = 30;

/// Makes a folder name out of what the user typed. Keeps Unicode letters and digits.
pub fn sanitize(raw: &str) -> Result<String, NameError> {
    let name = segment(raw);
    if name.chars().any(char::is_alphanumeric) {
        Ok(name)
    } else if raw.chars().any(|c| c > '\u{2000}') {
        // Emoji only. Orca does the same.
        Ok("workspace".into())
    } else {
        Err(NameError::Empty)
    }
}

/// Makes a branch name. Unlike a folder name it keeps `/`.
pub fn sanitize_branch(raw: &str) -> Result<String, NameError> {
    let part = |part: &str| {
        let part = segment(part);
        // git refuses `.lock` at the end.
        part.strip_suffix(".lock").map(|rest| format!("{}-lock", rest.trim_end_matches('-'))).unwrap_or(part)
    };
    let parts: Vec<_> = raw.split('/').map(part).filter(|part| !part.is_empty()).collect();
    let name = cut(&parts.join("/")).trim_end_matches(['/', '-', '.']).to_owned();
    if name.chars().any(char::is_alphanumeric) { Ok(name) } else { sanitize(raw) }
}

fn cut(text: &str) -> &str {
    let mut end = text.len().min(MAX_NAME_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn segment(raw: &str) -> String {
    let mut marks = 0;
    let bounded = raw.chars().filter(|c| {
        marks = if is_mark(*c) { marks + 1 } else { 0 };
        marks <= MAX_MARKS
    });
    let mut out = String::new();
    for c in bounded.nfc() {
        if is_mark(c) && out.chars().next_back().is_none_or(|before| matches!(before, '.' | '_' | '-')) {
            continue; // belongs to no letter
        }
        if c.is_alphanumeric() || matches!(c, '_' | '.') || is_mark(c) {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    while out.contains("..") {
        out = out.replace("..", ".");
    }
    cut(&out).trim_matches(['-', '.']).to_owned()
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
    #[case::lone_mark("\u{301}a", "a")]
    #[case::emoji("🚀", "workspace")]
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
    #[case::slashes("feat/log in", "feat/log-in")]
    #[case::lock_suffix("topic.lock", "topic-lock")]
    #[case::inner_lock("a.lock/b", "a-lock/b")]
    #[case::empty_parts("/a//b/", "a/b")]
    #[case::traversal("../../etc", "etc")]
    #[case::option("--force", "force")]
    fn given_raw_name_when_making_a_branch_then_git_accepts_it(#[case] raw: &str, #[case] expected: &str) {
        // Given
        let input = raw;

        // When
        let name = sanitize_branch(input).unwrap();

        // Then
        assert_eq!(name, expected);
        assert_eq!(check_branch(&name), Ok(()));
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
