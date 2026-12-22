#!/usr/bin/env python3
"""Stop 게이트 — "끝났다" 고 하기 전에 결정적 검사를 돌리고, 실패하면 종료를 막는다.

작업 트리에 변경이 있을 때만: 문서 동기화, 테스트 규칙, 크레이트 계층, 생성물 드리프트. Rust 코드가 바뀌었으면 추가로
cargo fmt --check, clippy -D warnings, 테스트.

같은 문제로 3번 연속 막히면 무한 루프를 피하려고 종료를 허용하고 사용자에게 경고한다. 커밋 훅과 CI 가 다시 막는다.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "agentic")]

import doc_sync  # noqa: E402
import lint_crates  # noqa: E402
import lint_tests  # noqa: E402
import sync_agent_assets  # noqa: E402
from _hookio import allow, block, hand_over, notice, read_payload  # noqa: E402

MAX_CONSECUTIVE_BLOCKS = 3
RUST_FILES = (".rs", "Cargo.toml", "Cargo.lock", "clippy.toml", "rust-toolchain.toml")


def run(cmd: list[str], root: Path, timeout: int = 280) -> str | None:
    """성공하면 None, 실패하면 출력 끝부분."""
    try:
        out = subprocess.run(cmd, cwd=root, capture_output=True, text=True, timeout=timeout, check=False)
    except subprocess.TimeoutExpired:
        return f"시간 초과({timeout}초): {' '.join(cmd)}"
    except FileNotFoundError:
        return f"실행 파일 없음: {cmd[0]}"
    return (out.stdout + out.stderr).strip()[-3000:] if out.returncode else None


def rust_problems(root: Path) -> list[str]:
    test = (
        ["cargo", "nextest", "run", "--workspace", "--no-tests=pass", "--status-level=fail"]
        if shutil.which("cargo-nextest")
        else ["cargo", "test", "--workspace", "--quiet"]
    )
    steps = (
        ("cargo fmt", ["cargo", "fmt", "--all", "--check"]),
        ("clippy", ["cargo", "clippy", "--workspace", "--all-targets", "--quiet", "--", "-D", "warnings"]),
        ("테스트", test),
    )
    return [f"[{name}] {' '.join(cmd)}\n{failure}" for name, cmd in steps if (failure := run(cmd, root))]


def collect_problems(root: Path, changed: list[str]) -> list[str]:
    report = doc_sync.working_report()
    checks = (
        ("문서 동기화", [] if report.ok else [report.render()]),
        ("테스트 규칙 · .claude/rules/testing.md", [v for f in lint_tests.collect() for v in lint_tests.lint_file(f)]),
        ("크레이트 계층 · docs/architecture.md#계층", lint_crates.check()),
        ("생성물 드리프트 · scripts/agentic/sync_agent_assets.py 실행", sync_agent_assets.drift()),
    )
    problems = [f"[{name}]\n" + "\n".join(found) for name, found in checks if found]
    if any(p.endswith(RUST_FILES) for p in changed) and any(root.glob("crates/*/Cargo.toml")):
        problems += rust_problems(root)
    return problems


def main() -> None:
    payload = read_payload()
    # 교차 리뷰어 세션(cross_review.sh)은 읽기 전용이다. Grok 은 세션이 닫힐 때도 Stop 을 부른다(reason ≠ end_turn).
    if os.environ.get("KILLERWHALE_REVIEW") == "1" or payload.get("reason", "end_turn") != "end_turn":
        allow()
    root = hand_over(payload)
    session = str(payload.get("session_id") or payload.get("sessionId") or "unknown")
    state_file = doc_sync.state_dir() / "stop-gate" / f"{hashlib.sha256(session.encode()).hexdigest()[:16]}.json"
    try:
        changed = doc_sync.working_changes()
        problems = collect_problems(root, changed) if changed else []
    except doc_sync.GitError as exc:
        problems = [f"[git] 변경을 확인할 수 없어 검사하지 못했다\n{exc}"]
    if not problems:
        state_file.unlink(missing_ok=True)
        allow()

    # 컴파일 시간 같은 숫자는 매번 달라지므로 빼고 같은 문제인지 본다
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
        notice("종료 게이트가 같은 문제로 반복 실패해 종료를 허용했다. 커밋 훅·CI 에서 다시 막힌다.\n" + body)
    block("작업을 끝내기 전에 아래를 해결하라 (docs/agentic-workflow.md#훅):\n\n" + body)


if __name__ == "__main__":
    main()
