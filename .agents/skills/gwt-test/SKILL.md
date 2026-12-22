---
name: gwt-test
description: How to write killerwhale's Rust tests in Given-When-Then form, with examples. Covers pure logic, temporary git repositories, PTYs, and async tests. Use when writing or fixing tests, or when lint_tests.py reports a violation.
---

# GWT tests

The rules are in `testing.md` (`.claude/rules/` or `.agents/rules/`). These are patterns. The types in the examples are illustrative.

## Pure logic

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_running_agent_when_permission_requested_then_it_needs_input() {
        // Given
        let state = AgentState::Running;

        // When
        let next = state.apply(AgentEvent::PermissionRequested);

        // Then
        assert_eq!(next, AgentState::NeedsInput);
    }
}
```

## Multiple inputs

Use `rstest` cases instead of loops. If the behaviors differ, split the tests.

```rust
#[rstest]
#[case::leading_dash("-rf")]
#[case::parent_escape("../x")]
fn given_unsafe_name_when_parsing_branch_then_it_is_rejected(#[case] name: &str) {
    // Given
    let input = name;

    // When / Then
    assert_eq!(BranchName::parse(input), Err(BranchNameError::Unsafe));
}
```

## Temporary git repository

Put setup code in `crates/<name>/tests/support/`. Pass the environment so global config does not leak in.

```rust
pub fn git(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null");
    cmd
}
```

## When you have to wait

Instead of `sleep`, receive an event or wait for the condition with a time-limited helper. Keep the loop inside the helper.

```rust
// Then
let output = session.read_until(b"ready", Duration::from_secs(5))?;
assert!(output.ends_with(b"ready"));
```

If time is part of the rule (expiry, retry), inject a clock as a port and advance the value.

## Easily missed edges

- Byte streams: is the result the same feeding one byte at a time as all at once?
- Paths: spaces, Hangul (NFC/NFD), symbolic links, already existing directories
- Workspaces: repository subfolders, worktree subfolders, nested repositories, names that share only a prefix (`app` and `app-old`)
- git: a repository with no commits, detached HEAD, a branch used by another worktree
- Processes: a child that exits immediately, a child that ignores signals, grandchild processes
- Saving: interruption mid-write, empty file, newer version format

Check: `python3 scripts/agentic/lint_tests.py <file>`
