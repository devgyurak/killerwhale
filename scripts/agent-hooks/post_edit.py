#!/usr/bin/env python3
"""PostToolUse — 고친 직후 바로 되먹임한다. 1초 안에 끝나는 것만 한다 (clippy·테스트는 Stop 게이트).

- crates/**/*.rs : 테스트 규칙
- Cargo.toml     : 크레이트 계층
- *.md           : sync 마커·링크
- .claude/{agents,skills,rules}, 생성기 : Codex·Pi 자산 재생성
- 그 밖          : 연결된 문서 안내

사용자나 다른 에이전트가 같은 파일을 저장하는 중일 수 있으므로 편집한 파일을 여기서 고쳐 쓰지 않는다. 포맷은 Stop 게이트가 검사한다.
"""

from __future__ import annotations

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
        result = sync_agent_assets.sync()
        notes.append(f"Codex·Pi 자산을 정본에서 다시 생성했다 ({len(result.written)}개).")
        if left := result.render_left():
            notes.append(left)

    if blockers:
        block("\n\n".join(blockers + notes))
    if notes:
        context("PostToolUse", "\n\n".join(notes))
    allow()


if __name__ == "__main__":
    main()
