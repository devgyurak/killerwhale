#!/usr/bin/env python3
"""SessionStart — 작업 규약과 남은 문서 부채를 컨텍스트에 넣는다."""

from __future__ import annotations

import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "agentic")]

import doc_sync  # noqa: E402
from _hookio import context, hand_over, read_payload  # noqa: E402

REMINDER = (
    "killerwhale 작업 규약: 기능·버그는 `feature`, Orca 기능 이식은 `port-orca` 스킬 순서를 따른다. "
    "종료할 때 Stop 게이트가 문서 동기화·테스트 규칙·크레이트 계층·clippy·테스트를 검사한다."
)


def main() -> None:
    hand_over(read_payload())
    try:
        report = doc_sync.working_report()
        debt = "" if report.ok else "\n\n이전 작업에서 남은 문제:\n" + report.render()[:4000]
    except doc_sync.GitError as exc:
        debt = f"\n\n문서 상태를 확인하지 못했다: {exc}"
    context("SessionStart", REMINDER + debt)


if __name__ == "__main__":
    main()
