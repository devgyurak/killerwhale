#!/usr/bin/env python3
"""PostToolUse — 고친 직후 바로 되먹임한다. 1초 안에 끝나는 것만 한다 (clippy·테스트는 Stop 게이트).

- crates/**/*.rs : rustfmt, 테스트 규칙
- Cargo.toml     : 크레이트 계층
- *.md           : sync 마커·링크
- .claude/{agents,skills,rules}, 생성기 : Codex·Pi 자산 재생성
- 그 밖          : 연결된 문서 안내
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "agentic")]

import doc_sync  # noqa: E402
import lint_crates  # noqa: E402
import lint_tests  # noqa: E402
import sync_agent_assets  # noqa: E402
from _hookio import allow, block, context, extract_paths, hand_over, read_payload  # noqa: E402

ASSET_SOURCES = (".claude/agents/", ".claude/skills/", ".claude/rules/", "scripts/agentic/sync_agent_assets.py")


def rustfmt(root: Path, path: Path) -> str | None:
    """표준 입출력으로 한 파일만 고친다 (파일 인자로 주면 rustfmt 가 하위 모듈까지 고친다). 실패하면 사유."""
    source = path.read_bytes()
    try:
        out = subprocess.run(
            ["rustfmt", "--edition", "2024"], input=source, cwd=root, capture_output=True, timeout=20, check=False
        )
    except (FileNotFoundError, subprocess.TimeoutExpired) as exc:
        return f"rustfmt 실행 실패: {exc}"
    if out.returncode:
        return "rustfmt: " + out.stderr.decode(errors="replace").strip()[-1500:]
    if out.stdout != source:
        if path.read_bytes() != source:  # 포맷하는 동안 다른 에이전트가 저장했다. 그 편집을 덮어쓰지 않는다
            return f"{path.name}: 포맷하는 동안 파일이 바뀌어 rustfmt 결과를 버렸다. cargo fmt 를 실행하라."
        path.write_bytes(out.stdout)
    return None


def main() -> None:
    payload = read_payload()
    root = hand_over(payload)
    paths = [p for p in extract_paths(payload) if not p.is_absolute() and (root / p).is_file()]
    if not paths:
        allow()
    blockers: list[str] = []
    notes: list[str] = []
    doc_map = doc_sync.load_map()

    for path in paths:
        posix = path.as_posix()
        if path.suffix == ".rs" and posix.startswith("crates/"):
            if failure := rustfmt(root, root / path):
                notes.append(failure)
            if violations := lint_tests.lint_file(root / path):
                blockers.append("테스트 규칙 위반 (.claude/rules/testing.md):\n" + "\n".join(violations))
        if path.name == "Cargo.toml" and (violations := lint_crates.check()):
            blockers.append("크레이트 계층 위반 (docs/architecture.md#계층):\n" + "\n".join(violations))
        if path.suffix == ".md" and (
            stale := doc_sync.verify_markers([root / path]) + doc_sync.verify_links([root / path])
        ):
            blockers.append("문서-코드 불일치:\n" + "\n".join(stale))
        if doc_map.is_watched(posix):
            docs = sorted(doc_map.docs_for(posix) - {posix})
            notes.append(
                f"{posix} 와 연결된 문서: {', '.join(docs)}. 동작·값·이름이 바뀌었으면 같은 작업에서 고친다."
                if docs
                else f"{posix} 는 docs/doc-map.toml 에 매핑이 없다. 설명하는 문서를 매핑하라."
            )
    if any(p.as_posix().startswith(ASSET_SOURCES) for p in paths):
        changed = sync_agent_assets.sync()
        notes.append(f"Codex·Pi 자산을 정본에서 다시 생성했다 ({len(changed)}개).")
        notes += [f"정본이 없는 파일: {p}. 필요 없으면 지우고, 필요하면 .claude/ 로 옮겨라." for p in sync_agent_assets.drift()]

    if blockers:
        block("\n\n".join(blockers + notes))
    if notes:
        context("PostToolUse", "\n\n".join(notes))
    allow()


if __name__ == "__main__":
    main()
