#!/usr/bin/env python3
"""Rust 테스트 규칙 검사 (.claude/rules/testing.md).

- 이름: given_<상황>_when_<행동>_then_<결과>
- 본문 주석: // Given → // When → // Then (실패 검증은 // Given → // When / Then 도 된다)
- 테스트 함수 안의 if · for · while · loop · match 금지, sleep 금지, #[ignore] 금지

사용: lint_tests.py [파일 ...]   (인자가 없으면 crates/ 전체)
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rust_text import line_of, mask, matching_brace

ROOT = Path(__file__).resolve().parents[2]
TEST_ATTR_RE = re.compile(r"#\[\s*(?:\w+::)*(?:test|rstest|test_case)\b")
FN_RE = re.compile(r"\bfn\s+(\w+)")
NAME_RE = re.compile(r"^(?:test_)?given_\w+_when_\w+_then_\w+$")
STEP_RE = re.compile(r"^\s*//\s*(Given|When / Then|When|Then)\b", re.MULTILINE)
CONTROL_RE = re.compile(r"\b(if|for|while|loop|match)\b(?!\s*<)")
SLEEP_RE = re.compile(r"\bsleep(?:_ms|_until)?\s*\(")
IGNORE_RE = re.compile(r"#\[\s*(?:ignore\b|cfg_attr\([^\]]*\bignore\b)")
VALID_STEPS = (["Given", "When", "Then"], ["Given", "When / Then"])


def lint_source(source: str, label: str) -> list[str]:
    masked = mask(source)
    problems: list[str] = []
    seen: set[int] = set()
    for attr in TEST_ATTR_RE.finditer(masked):
        fn = FN_RE.search(masked, attr.end())
        if fn is None or fn.start() in seen:
            continue
        seen.add(fn.start())
        open_index = masked.find("{", fn.end())
        if open_index < 0:
            continue
        end = matching_brace(masked, open_index)
        name = fn.group(1)
        where = f"{label}:{line_of(source, fn.start())} {name}"
        if not NAME_RE.match(name):
            problems.append(f"{where}: 이름은 given_…_when_…_then_… 이어야 한다")
        steps = STEP_RE.findall(source[open_index:end])
        if steps not in VALID_STEPS:
            problems.append(f"{where}: // Given → // When → // Then 주석이 순서대로 한 번씩 있어야 한다 (지금: {steps})")
        problems += [
            f"{label}:{line_of(source, open_index + m.start())} {name}: 테스트 안의 `{m.group(1)}` 금지 — 테스트를 나누거나 헬퍼로"
            for m in CONTROL_RE.finditer(masked[open_index:end])
        ]
        if SLEEP_RE.search(masked, open_index, end):
            problems.append(f"{where}: sleep 금지 — 조건을 기다리는 헬퍼나 가짜 시계를 쓴다")
        # 속성은 테스트 속성 앞뒤 어디에나 올 수 있다: 직전 항목 끝(`}` 또는 `;`)부터 fn 까지 본다
        attrs_start = max(masked.rfind("}", 0, attr.start()), masked.rfind(";", 0, attr.start()), 0)
        if IGNORE_RE.search(masked, attrs_start, fn.start()):
            problems.append(f"{where}: #[ignore] 금지 — 실물이 필요한 테스트는 live-* cargo feature 로 나눈다")
    return problems


def lint_file(path: Path) -> list[str]:
    resolved = path.resolve()
    label = resolved.relative_to(ROOT).as_posix() if resolved.is_relative_to(ROOT) else str(path)
    return lint_source(path.read_text(encoding="utf-8"), label)


def collect() -> list[Path]:
    return sorted(p for p in (ROOT / "crates").rglob("*.rs") if "target" not in p.relative_to(ROOT).parts)


def main(argv: list[str]) -> int:
    problems = [v for p in ([Path(a) for a in argv] or collect()) for v in lint_file(p)]
    print("\n".join(problems) if problems else "테스트 규칙 이상 없음")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
