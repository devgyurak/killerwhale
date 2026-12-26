#!/usr/bin/env python3
"""Stop gate — run deterministic checks before "done", and prevent stopping if they fail.

Only when the work tree has changes: doc sync, test rules, crate layers, language, generated-file drift. If the Rust code
is not what last passed here, committed or not, also cargo fmt --check, clippy -D warnings, and tests.

After blocking 3 times in a row for the same problem, stopping is allowed to avoid an infinite loop, and the user is
warned. The commit hooks and CI block it again. After blocking MAX_BLOCKS times in a row for whatever reason, it is allowed too.
"""

from __future__ import annotations

import contextlib
import hashlib
import json
import os
import re
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable
from pathlib import Path
from typing import NoReturn

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "agentic")]

from _hookio import OWN_ROOT, agent_is_gone, allow, block, block_a_few_times, emit, notice, read_payload, repo_root, run_twin  # noqa: E402

try:
    import doc_sync
    import lint_crates
    import lint_language
    import lint_tests
    import sync_agent_assets
except Exception as exc:  # the agent may have broken one of them. Exiting with an error would let it stop
    failure = f"The stop gate cannot start, so nothing was checked: {type(exc).__name__}: {exc}"
    emit(block_a_few_times(read_payload(), failure))

# seconds. Together they stay below the 900 the tools give this hook, or its result would be lost
LIMITS = {"cargo metadata": 60, "cargo fmt": 30, "clippy": 320, "tests": 360, "doc tests": 35}
ENDING = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)
TAIL = 3000  # characters of a failure that are shown
MAX_CONSECUTIVE_BLOCKS = 3
MAX_BLOCKS = 12
# everything else could point a test at a personal profile (CODEX_HOME, XDG_CONFIG_HOME) or hold a token
INHERITED = re.compile(
    r"PATH|TMPDIR|TERM|LANG|LC_\w+|USER|LOGNAME|SHELL|DEVELOPER_DIR|SDKROOT|MACOSX_DEPLOYMENT_TARGET|CC|CXX|LIBRARY_PATH|"
    r"PKG_CONFIG_PATH|(?i:https?_proxy|all_proxy|no_proxy)|SSL_CERT_\w+|CARGO_(?:HOME|TARGET_DIR|BUILD_\w+|NET_\w+)|RUST\w*|ZIG|LIBGHOSTTY\w*"
)
CHANGED = "[Rust] The code was changed while it was being checked, so the result says nothing about it now. Stop again to check it. Changed: "
STILL_FAILING = "[Rust] The checks still fail on the same code this session was allowed to stop with, so they did not run again"
# Everything else may be read by a build script or a test
NOT_RUST = ("docs/", "scripts/agentic/", "scripts/agent-hooks/", ".claude/", ".agents/", ".codex/", ".grok/", ".pi/", ".github/")
_NAMED_RE = re.compile(r'"(?:[^"\n]*?/)??((?:' + "|".join(map(re.escape, NOT_RUST)) + r')[^"\n]*|[^"\n/]+\.md)"')


def isolated_env(home: str) -> dict[str, str]:
    """A test that forgot to use a temporary HOME must not reach the user's settings: this gate runs it unattended."""
    real = Path.home()
    env = {k: v for k, v in os.environ.items() if INHERITED.fullmatch(k)}
    env.setdefault("CARGO_HOME", str(real / ".cargo"))
    env.setdefault("RUSTUP_HOME", str(real / ".rustup"))
    return env | {"HOME": home, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}


def has_exited(process: subprocess.Popen[bytes], timeout: float) -> bool:
    """Waits without collecting the exit code: until then nobody else can get this number, and it is safe to signal."""
    if hasattr(select, "kqueue"):  # macOS has no os.waitid before Python 3.13
        with contextlib.closing(select.kqueue()) as queue:
            exit_of = select.kevent(process.pid, select.KQ_FILTER_PROC, select.KQ_EV_ADD, select.KQ_NOTE_EXIT)
            try:
                return bool(queue.control([exit_of], 1, timeout))
            except ProcessLookupError:  # it exited before we asked
                return True
    until = time.monotonic() + timeout
    while os.waitid(os.P_PID, process.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT) is None:
        if time.monotonic() >= until:
            return False
        time.sleep(0.02)
    return True


def end_rest(process: subprocess.Popen[bytes]) -> int:
    """Ends whatever is left of the group, such as helpers a test left running."""
    with contextlib.suppress(OSError):
        os.killpg(process.pid, signal.SIGKILL)
    return process.wait()


def end_group(process: subprocess.Popen[bytes]) -> None:
    """Asks first: nextest runs every test in a group of its own, which only nextest can end."""
    with contextlib.suppress(OSError):
        os.killpg(process.pid, signal.SIGTERM)
    has_exited(process, 5)
    end_rest(process)


def ends_in_time(process: subprocess.Popen[bytes], timeout: float) -> bool:
    """Also ends this hook when the agent that waits for it is gone, however that happened."""
    until = time.monotonic() + timeout
    while not has_exited(process, max(0.0, min(2.0, until - time.monotonic()))):
        if agent_is_gone():
            sys.exit("the agent is gone")
        if time.monotonic() >= until:
            return False
    return True


def run(cmd: list[str], root: Path, timeout: int) -> str | None:
    """None on success, the tail of the output on failure."""
    with tempfile.TemporaryDirectory(prefix="killerwhale-gate-", ignore_cleanup_errors=True) as home, tempfile.TemporaryFile() as log:
        # an order to end that comes while the process starts waits until we know which one to end
        held = signal.pthread_sigmask(signal.SIG_BLOCK, ENDING)
        try:
            # its own group, so a timeout also ends the test processes. A file, so a leftover child cannot hold a pipe open
            process = subprocess.Popen(
                cmd, cwd=root, stdout=log, stderr=log, env=isolated_env(home), start_new_session=True,
                preexec_fn=lambda: signal.pthread_sigmask(signal.SIG_SETMASK, held),
            )  # fmt: skip
        except BaseException as error:
            signal.pthread_sigmask(signal.SIG_SETMASK, held)
            if isinstance(error, FileNotFoundError):
                return f"Executable not found: {cmd[0]}"
            raise
        try:
            signal.pthread_sigmask(signal.SIG_SETMASK, held)
            in_time = ends_in_time(process, timeout)
            signal.pthread_sigmask(signal.SIG_BLOCK, ENDING)  # an order to end waits until nothing is left running
        except BaseException:  # the user interrupted the agent, or its own time limit ended this hook
            signal.pthread_sigmask(signal.SIG_BLOCK, ENDING)
            end_group(process)
            signal.pthread_sigmask(signal.SIG_SETMASK, held)
            raise
        if in_time:
            code = end_rest(process)
        else:
            end_group(process)
        signal.pthread_sigmask(signal.SIG_SETMASK, held)
        if not in_time:
            return f"Timed out ({timeout}s): {' '.join(cmd)}"
        # a failing test can print more than fits in memory
        log.seek(max(0, log.seek(0, os.SEEK_END) - 4 * TAIL))
        return (log.read(4 * TAIL).decode(errors="replace").strip()[-TAIL:] or f"Exit code {code} without output") if code else None


def rust_problems(root: Path) -> list[str]:
    test = (
        ["cargo", "nextest", "run", "--workspace", "--locked", "--no-tests=pass", "--status-level=fail"]
        if shutil.which("cargo-nextest")
        else ["cargo", "test", "--workspace", "--locked", "--quiet"]
    )
    steps = (
        ("cargo fmt", ["cargo", "fmt", "--all", "--check"]),
        ("clippy", ["cargo", "clippy", "--workspace", "--locked", "--all-targets", "--quiet", "--", "-D", "warnings"]),
        ("tests", test),
        *([("doc tests", ["cargo", "test", "--doc", "--workspace", "--locked", "--quiet"])] if "nextest" in test else []),
    )
    return [f"[{name}] {' '.join(cmd)}\n{failure}" for name, cmd in steps if (failure := run(cmd, root, LIMITS[name]))]


def resolve(root: Path) -> list[str]:
    """Lets cargo update the lock file before the checks, so that a change during them is somebody else's."""
    cmd = ["cargo", "metadata", "--quiet", "--format-version=1"]
    failure = run(cmd, root, LIMITS["cargo metadata"]) if (root / "Cargo.toml").is_file() else None
    return [f"[cargo metadata] {' '.join(cmd)}\n{failure}"] if failure else []


def build_inputs(root: Path) -> Callable[[str], bool]:
    """Tells which files can change the result of the Rust checks. Code may also name one that usually cannot, as
    `include_str!("../../docs/a.md")` does."""
    sources = [*root.glob("*.rs"), *root.glob("Cargo.toml"), *root.glob("crates/*/Cargo.toml"), *root.glob("crates/**/*.rs")]
    texts = (file.read_text(encoding="utf-8", errors="replace") for file in sources if file.is_file())
    named = tuple({name for text in texts for name in _NAMED_RE.findall(text)})

    def is_input(path: str) -> bool:
        is_other = path.startswith(NOT_RUST) or (path.endswith(".md") and "/" not in path)
        return bool(path) and (not is_other or path.startswith(named))

    return is_input


def rust_fingerprint(root: Path) -> str:
    """Identifies the Rust code as it is on disk."""
    listed = subprocess.run(["git", "ls-files", "-coz", "--exclude-standard"], cwd=root, capture_output=True, check=True).stdout
    digest, is_input = hashlib.sha256(), build_inputs(root)
    for name in sorted({n for n in listed.split(b"\0") if is_input(os.fsdecode(n))}):
        file = root / os.fsdecode(name)
        # a test may run a script, which works only when it may be executed
        content = hashlib.sha256(file.read_bytes()).digest() + bytes([bool(file.stat().st_mode & 0o100)]) if file.is_file() else b"-"
        digest.update(name + b"\0" + content)
    return digest.hexdigest()


def last_change(root: Path) -> list[tuple[str, int]]:
    """Differs after any write, also one that was undone."""
    listed = subprocess.run(["git", "ls-files", "-coz", "--exclude-standard"], cwd=root, capture_output=True, check=True).stdout
    is_input = build_inputs(root)
    files = {n for n in map(os.fsdecode, listed.split(b"\0")) if is_input(n) and (root / n).is_file()}
    return sorted((name, (root / name).stat().st_ctime_ns) for name in files)


def develop_ref(root: Path) -> str | None:
    """The branch the work starts from. A fresh clone has it only as a branch of the remote.

    Pull requests are merged there, so the local one is behind until somebody updates it.
    """

    def works(*args: str) -> bool:
        return subprocess.run(["git", *args], cwd=root, capture_output=True, check=False).returncode == 0

    refs = ("refs/heads/develop", "refs/remotes/origin/develop")
    there = [ref for ref in refs if works("rev-parse", "-q", "--verify", f"{ref}^{{commit}}")]
    if len(there) == 2 and works("merge-base", "--is-ancestor", *there):
        return there[1]
    return there[0] if there else None


def _words_of_git(root: Path, *args: str) -> list[str]:
    return subprocess.run(["git", *args], cwd=root, capture_output=True, text=True, check=False).stdout.split()


def base_of_direct(root: Path) -> str | None:
    """The last merge, or the first commit, when something was committed right on develop after it and not merged."""
    develop = develop_ref(root)
    # on another branch at the same commit, or without one, it is still what was committed on develop
    is_there = develop and _words_of_git(root, "rev-parse", "HEAD") == _words_of_git(root, "rev-parse", f"{develop}^{{commit}}")
    if not is_there or len(_words_of_git(root, "rev-list", "--parents", "-1", "HEAD")) != 2:
        return None
    line = ("rev-list", "--first-parent", "HEAD")
    return [*_words_of_git(root, *line, "--merges", "-1"), *_words_of_git(root, *line, "--max-parents=0")][0]


def is_merged(root: Path) -> bool:
    """Is everything committed here already in develop, where both reviews have passed?"""
    if not (develop := develop_ref(root)) or base_of_direct(root):
        return False
    cmd = ["git", "merge-base", "--is-ancestor", "HEAD", develop]
    return subprocess.run(cmd, cwd=root, capture_output=True, check=False).returncode == 0


def rust_checks(root: Path, changed: list[str], released: str | None = None, failed: list[str] | None = None) -> list[str]:
    """Looks at the code and not only at uncommitted changes, or committing first would skip the tests.

    Adds the fingerprint of the code that failed to `failed`.
    """
    if not any(root.glob("crates/*/Cargo.toml")):
        return []
    if not any(map(build_inputs(root), changed)) and is_merged(root):
        return []
    passed = doc_sync.state_dir() / "stop-gate" / "rust-passed"
    current = rust_fingerprint(root)
    if passed.is_file() and passed.read_text(encoding="utf-8") == current:
        return []
    if current == released:
        return [STILL_FAILING]
    if unresolved := resolve(root):  # says nothing about the code, and may work the next time
        return unresolved
    before = last_change(root)
    current = rust_fingerprint(root)
    problems = rust_problems(root)
    if touched := sorted({name for name, _ in set(before) ^ set(last_change(root))}):
        return [*problems, CHANGED + ", ".join(touched[:5])]
    if problems:
        if failed is not None:
            failed.append(current)
        return problems
    with contextlib.suppress(OSError):  # the same checks then run again the next time
        passed.parent.mkdir(exist_ok=True)
        passed.write_text(current, encoding="utf-8")
    return []


_FAILED_TEST_RE = re.compile(r"^\s*(?:(?:FAIL|TIMEOUT|LEAK|SIG\w+)\s+\[[^\]]*\]\s+(?:\([^)]*\)\s+)?(.+)|test (\S+) \.\.\. FAILED)$", re.MULTILINE)


def identity(problem: str) -> str:
    """The same for the same problem in two runs. Test output holds run ids and comes in any order, so its failed tests count."""
    if failed := {a or b for a, b in _FAILED_TEST_RE.findall(problem)}:
        return "\n".join(sorted(failed))
    if problem.startswith(CHANGED):
        return CHANGED
    return "".join(c for c in problem if not c.isdigit())  # numbers such as compile times differ every run


def doc_problems(root: Path) -> list[str]:
    reports = [doc_sync.working_report()]
    if develop := develop_ref(root):
        reports.append(doc_sync.branch_report(base_of_direct(root) or develop))
    return list(dict.fromkeys(report.render() for report in reports if not report.ok))


def attempt(check: Callable[[], list[str]]) -> list[str]:
    """A checker that crashes on a file it cannot parse has not passed."""
    try:
        return check()
    except doc_sync.GitError:
        raise
    except Exception as exc:
        return [f"The check itself failed, so this was not checked: {type(exc).__name__}: {exc}"]


def collect_problems(root: Path, changed: list[str], released: str | None = None, failed: list[str] | None = None) -> list[str]:
    checks: tuple[tuple[str, Callable[[], list[str]]], ...] = (
        ("Doc sync", lambda: doc_problems(root)),
        ("Test rules · .claude/rules/testing.md", lambda: [v for f in lint_tests.collect() for v in lint_tests.lint_file(f)]),
        ("Crate layers · docs/architecture.md#layers", lint_crates.check),
        ("Language · .claude/rules/docs.md", lint_language.check),
        ("Generated-file drift · run scripts/agentic/sync_agent_assets.py", sync_agent_assets.drift),
    )
    due = changed or not is_merged(root)  # committing first must not skip them
    problems = [f"[{name}]\n" + "\n".join(found) for name, check in checks if (found := attempt(check))] if due else []
    return problems + attempt(lambda: rust_checks(root, changed, released, failed))


def end(number: int, _: object) -> NoReturn:
    """An exception, so that `run` ends cargo first. A second order must not interrupt that."""
    for ending in ENDING:
        signal.signal(ending, signal.SIG_IGN)
    sys.exit(128 + number)


def main() -> None:
    payload = read_payload()
    # Cross reviewer sessions (cross_review.sh) are read-only. Grok also calls Stop when the session closes (reason ≠ end_turn).
    if os.environ.get("KILLERWHALE_REVIEW") == "1" or payload.get("reason", "end_turn") != "end_turn":
        allow()
    root = repo_root(payload)
    if root != OWN_ROOT:
        emit(run_twin(root, payload))
    session = str(payload.get("session_id") or payload.get("sessionId") or "unknown")
    try:
        folder = doc_sync.state_dir()
    except (doc_sync.GitError, OSError) as exc:
        emit(block_a_few_times(payload, f"The stop gate cannot keep its state, so nothing was checked: {exc}"))
    state_file = folder / "stop-gate" / f"{hashlib.sha256(session.encode()).hexdigest()[:16]}.json"
    try:
        state = json.loads(state_file.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        state = {}
    failed: list[str] = []
    try:
        changed = doc_sync.working_changes()
        problems = collect_problems(root, changed, state.get("released"), failed)
    except doc_sync.GitError as exc:
        problems = [f"[git] Could not determine the changes, so nothing was checked\n{exc}"]
    if not problems:
        try:
            state_file.unlink(missing_ok=True)
        except OSError as exc:
            notice(f"All checks passed. The count of earlier failures could not be removed: {exc}")
        if not develop_ref(root):
            notice("All checks passed, but docs of committed changes were not checked: there is neither develop nor origin/develop")
        allow()
    if problems == [STILL_FAILING]:
        notice(STILL_FAILING)

    digest = hashlib.sha256("\n".join(map(identity, problems)).encode("utf-8", "surrogateescape")).hexdigest()
    count = state.get("count", 0) + 1 if state.get("digest") == digest else 1
    total = state.get("total", 0) + 1
    release = count > MAX_CONSECUTIVE_BLOCKS or total > MAX_BLOCKS
    released = failed[0] if release and failed else state.get("released")
    record = {"digest": digest, "count": count, "total": total, "released": released}
    body = "\n\n".join(problems)[:8000]
    try:
        state_file.parent.mkdir(exist_ok=True)
        state_file.write_text(json.dumps(record), encoding="utf-8")
    except OSError as exc:  # it cannot count here
        emit(block_a_few_times(payload, f"The stop gate cannot keep its state ({exc}), and it found problems:\n\n{body}"))
    if release:
        notice("The stop gate failed repeatedly on the same problem and allowed stopping. Commit hooks and CI will block it again.\n" + body)
    block("Resolve the following before finishing (docs/agentic-workflow.md#hooks):\n\n" + body)


if __name__ == "__main__":
    for ending in ENDING:
        signal.signal(ending, end)
    main()
