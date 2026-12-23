#!/usr/bin/env python3
"""Rust test rule check (.claude/rules/testing.md).

- Name: given_<situation>_when_<action>_then_<result>
- Body comments: // Given → // When → // Then (failure assertions may use // Given → // When / Then)
- No if, for, while, loop, or match inside test functions, no sleep, no #[ignore]

Usage: lint_tests.py [file ...]   (all of crates/ without arguments)
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rust_text import comments, line_of, mask, matching_brace

ROOT = Path(__file__).resolve().parents[2]
ATTR_RE = re.compile(r"#\[")
TEST_RE = re.compile(r"\s*(?:\w+::)*(?:test|rstest|test_case)\b")
CFG_ATTR_RE = re.compile(r"\s*cfg_attr\s*\(")
FN_RE = re.compile(r"\bfn\s+(\w+)")
NAME_RE = re.compile(r"^(?:test_)?given_\w+_when_\w+_then_\w+$")
STEP_RE = re.compile(r"^\s*//\s*(Given|When / Then|When|Then)\b", re.MULTILINE)
CONTROL_RE = re.compile(r"\b(if|while|loop|match|for(?!\s*<))\b")  # `for<'a>` is a type
SLEEP_RE = re.compile(r"\bsleep(?:_ms|_until)?\s*\(")
IGNORE_RE = re.compile(r"#\[\s*(?:ignore\b|cfg_attr\([^\]]*\bignore\b|cfg\(\s*(?:false|any\(\s*\))\s*\))")
VALID_STEPS = (["Given", "When", "Then"], ["Given", "When / Then"])


def makes_a_test(masked: str, start: int) -> bool:
    """Does the attribute whose content starts here make its function a test? Looks into `cfg_attr`, also a nested one."""
    if TEST_RE.match(masked, start):
        return True
    inner = CFG_ATTR_RE.match(masked, start)
    if not inner:
        return False
    depth, applied = 0, []
    for at in range(inner.end(), len(masked)):
        if masked[at] in ")]" and depth == 0:
            break
        depth += {"(": 1, "[": 1, ")": -1, "]": -1}.get(masked[at], 0)
        if masked[at] == "," and depth == 0:  # the first part is the condition
            applied.append(at + 1)
    return any(makes_a_test(masked, at) for at in applied)


def attribute_block(masked: str, position: int) -> str:
    """All attributes of the item that the attribute at `position` belongs to, before and after it."""
    block: list[tuple[int, int]] = []
    start = 0
    while (start := masked.find("#[", start)) >= 0:
        depth, end = 0, start + 1
        while end < len(masked):
            depth += {"[": 1, "]": -1}.get(masked[end], 0)
            end += 1
            if depth == 0:
                break
        if block and masked[block[-1][1] : start].strip():
            if block[-1][1] > position:
                break
            block = []
        block.append((start, end))
        start = end
    return masked[block[0][0] : block[-1][1]] if block else ""


def lint_source(source: str, label: str) -> list[str]:
    masked, notes = mask(source), comments(source)
    problems: list[str] = []
    seen: set[int] = set()
    for attr in (found for found in ATTR_RE.finditer(masked) if makes_a_test(masked, found.end())):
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
            problems.append(f"{where}: name must be given_…_when_…_then_…")
        steps = STEP_RE.findall(notes[open_index:end])
        if steps not in VALID_STEPS:
            problems.append(f"{where}: // Given → // When → // Then comments must appear once each, in order (found: {steps})")
        problems += [
            f"{label}:{line_of(source, open_index + m.start())} {name}: no `{m.group(1)}` inside a test — split it or use a helper"
            for m in CONTROL_RE.finditer(masked[open_index:end])
        ]
        if SLEEP_RE.search(masked, open_index, end):
            problems.append(f"{where}: no sleep — use a helper that waits for the condition or a fake clock")
        if IGNORE_RE.search(attribute_block(masked, attr.start())):
            problems.append(f"{where}: no #[ignore] — put tests that need the real thing behind a live-* cargo feature")
    return problems


def lint_file(path: Path) -> list[str]:
    resolved = path.resolve()
    label = resolved.relative_to(ROOT).as_posix() if resolved.is_relative_to(ROOT) else str(path)
    return lint_source(path.read_text(encoding="utf-8"), label)


def collect() -> list[Path]:
    return sorted(p for p in (ROOT / "crates").rglob("*.rs") if p.relative_to(ROOT).parts[2] != "target")


def main(argv: list[str]) -> int:
    problems = [v for p in ([Path(a) for a in argv] or collect()) for v in lint_file(p)]
    print("\n".join(problems) if problems else "Test rules OK")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(errors="backslashreplace")  # the name of a file can be any bytes
    sys.exit(main(sys.argv[1:]))
