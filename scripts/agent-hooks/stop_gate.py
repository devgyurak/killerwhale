#!/usr/bin/env python3
"""Stop gate — run deterministic checks before "done", and prevent stopping if they fail.

Only when the work tree has changes: doc sync, test rules, crate layers, language, generated-file drift. If Rust code
changed, also cargo fmt --check, clippy -D warnings, and tests.

After blocking 3 times in a row for the same problem, stopping is allowed to avoid an infinite loop, and the user is
warned. The commit hooks and CI block it again.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
from collections.abc import Callable
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "agentic")]

import doc_sync  # noqa: E402
import lint_crates  # noqa: E402
import lint_language  # noqa: E402
import lint_tests  # noqa: E402
import sync_agent_assets  # noqa: E402
from _hookio import allow, block, hand_over, notice, read_payload  # noqa: E402

MAX_CONSECUTIVE_BLOCKS = 3
RUST_PATHS = ("crates/", ".cargo/", ".config/", "Cargo.", "clippy.toml", "rustfmt.toml", "rust-toolchain.toml")


def isolated_env(home: str) -> dict[str, str]:
    """A test that forgot to use a temporary HOME must not reach the user's settings: this gate runs it unattended."""
    real = Path.home()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "XDG_", "ORCA_", "KILLERWHALE_"))}
    env.setdefault("CARGO_HOME", str(real / ".cargo"))
    env.setdefault("RUSTUP_HOME", str(real / ".rustup"))
    return env | {"HOME": home, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}


def run(cmd: list[str], root: Path, timeout: int = 280) -> str | None:
    """None on success, the tail of the output on failure."""
    with tempfile.TemporaryDirectory(prefix="killerwhale-gate-", ignore_cleanup_errors=True) as home, tempfile.TemporaryFile() as log:
        try:
            # its own group, so a timeout also ends the test processes. A file, so a leftover child cannot hold a pipe open
            process = subprocess.Popen(cmd, cwd=root, stdout=log, stderr=log, env=isolated_env(home), start_new_session=True)
        except FileNotFoundError:
            return f"Executable not found: {cmd[0]}"
        try:
            code = process.wait(timeout)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            return f"Timed out ({timeout}s): {' '.join(cmd)}"
        log.seek(0)
        return log.read().decode(errors="replace").strip()[-3000:] if code else None


def rust_problems(root: Path) -> list[str]:
    test = (
        ["cargo", "nextest", "run", "--workspace", "--no-tests=pass", "--status-level=fail"]
        if shutil.which("cargo-nextest")
        else ["cargo", "test", "--workspace", "--quiet"]
    )
    steps = (
        ("cargo fmt", ["cargo", "fmt", "--all", "--check"]),
        ("clippy", ["cargo", "clippy", "--workspace", "--all-targets", "--quiet", "--", "-D", "warnings"]),
        ("tests", test),
    )
    return [f"[{name}] {' '.join(cmd)}\n{failure}" for name, cmd in steps if (failure := run(cmd, root))]


def doc_problems() -> list[str]:
    report = doc_sync.working_report()
    return [] if report.ok else [report.render()]


def attempt(check: Callable[[], list[str]]) -> list[str]:
    """A checker that crashes on a file it cannot parse has not passed."""
    try:
        return check()
    except doc_sync.GitError:
        raise
    except Exception as exc:
        return [f"The check itself failed, so this was not checked: {type(exc).__name__}: {exc}"]


def collect_problems(root: Path, changed: list[str]) -> list[str]:
    checks: tuple[tuple[str, Callable[[], list[str]]], ...] = (
        ("Doc sync", doc_problems),
        ("Test rules · .claude/rules/testing.md", lambda: [v for f in lint_tests.collect() for v in lint_tests.lint_file(f)]),
        ("Crate layers · docs/architecture.md#layers", lint_crates.check),
        ("Language · .claude/rules/docs.md", lint_language.check),
        ("Generated-file drift · run scripts/agentic/sync_agent_assets.py", sync_agent_assets.drift),
    )
    problems = [f"[{name}]\n" + "\n".join(found) for name, check in checks if (found := attempt(check))]
    if any(p.startswith(RUST_PATHS) for p in changed) and any(root.glob("crates/*/Cargo.toml")):
        problems += rust_problems(root)
    return problems


def main() -> None:
    payload = read_payload()
    # Cross reviewer sessions (cross_review.sh) are read-only. Grok also calls Stop when the session closes (reason ≠ end_turn).
    if os.environ.get("KILLERWHALE_REVIEW") == "1" or payload.get("reason", "end_turn") != "end_turn":
        allow()
    root = hand_over(payload)
    session = str(payload.get("session_id") or payload.get("sessionId") or "unknown")
    state_file = doc_sync.state_dir() / "stop-gate" / f"{hashlib.sha256(session.encode()).hexdigest()[:16]}.json"
    try:
        changed = doc_sync.working_changes()
        problems = collect_problems(root, changed) if changed else []
    except doc_sync.GitError as exc:
        problems = [f"[git] Could not determine the changes, so nothing was checked\n{exc}"]
    if not problems:
        state_file.unlink(missing_ok=True)
        allow()

    # numbers such as compile times differ every run, so drop them when comparing problems
    digest = hashlib.sha256("".join(c for c in "\n".join(problems) if not c.isdigit()).encode()).hexdigest()
    try:
        state = json.loads(state_file.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        state = {}
    count = state.get("count", 0) + 1 if state.get("digest") == digest else 1
    state_file.parent.mkdir(exist_ok=True)
    state_file.write_text(json.dumps({"digest": digest, "count": count}), encoding="utf-8")
    body = "\n\n".join(problems)[:8000]
    if count > MAX_CONSECUTIVE_BLOCKS:
        notice("The stop gate failed repeatedly on the same problem and allowed stopping. Commit hooks and CI will block it again.\n" + body)
    block("Resolve the following before finishing (docs/agentic-workflow.md#hooks):\n\n" + body)


if __name__ == "__main__":
    main()
