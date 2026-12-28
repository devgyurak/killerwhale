#!/usr/bin/env python3
"""English-by-default check for comments and docs (.claude/rules/docs.md).

Fails on Hangul in tracked or untracked (not ignored) files:
- .md, .toml, .yml, .yaml, .sh, .py, .ts, .mjs, .json: anywhere in the file
- .rs: comments only (string literals are allowed because tests use Korean input)

The texts of the window in other languages are not checked: `crates/kw-core/locales/`, except `en.json`.

A line containing `lang-ok` is allowed (unicode test data, trigger phrases), as are `description:` lines in
Markdown frontmatter. The Korean translations in KOREAN_DOCUMENTS are not checked.

Usage: lint_language.py
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from doc_sync import GitError  # noqa: E402
from rust_text import comments  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
SUFFIXES = {".md", ".toml", ".yml", ".yaml", ".sh", ".py", ".ts", ".mjs", ".json", ".rs"}
SKIPPED_PREFIXES = (".upstream/", ".claude/worktrees/")
TRANSLATION_RE = re.compile(r"crates/kw-core/locales/(?!en\.json$)[^/]+\.json")
HANGUL_RE = re.compile(r"[\u1100-\u11ff\u3130-\u318f\u3200-\u321e\u3260-\u327e\ua960-\ua97f\uac00-\ud7ff\uffa0-\uffdc]")
MARKER = "lang-ok"
KOREAN_DOCUMENTS = {"README.ko.md", "CONTRIBUTING.ko.md"}


def _frontmatter_end(lines: list[str]) -> int:
    """Index of the line that closes the frontmatter, 0 if there is none."""
    if not lines or lines[0] != "---":
        return 0
    return next((i for i in range(1, len(lines)) if lines[i] == "---"), 0)


def lint_source(source: str, label: str) -> list[str]:
    lines = source.split("\n")
    checked = comments(source).split("\n") if label.endswith(".rs") else lines
    frontmatter_end = _frontmatter_end(lines) if label.endswith(".md") else 0
    return [
        f"{label}:{number + 1}: Hangul found — write it in English, or mark the line `{MARKER}`"
        for number, (line, text) in enumerate(zip(lines, checked, strict=True))
        if HANGUL_RE.search(text)
        and MARKER not in line
        and not (0 < number < frontmatter_end and line.startswith("description:"))
    ]


def collect(root: Path = ROOT) -> list[Path]:
    out = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        cwd=root,
        capture_output=True,
        encoding="utf-8",
        errors="surrogateescape",
        check=False,
    )
    if out.returncode:  # "cannot list files" must not pass as "no files"
        raise GitError(f"git ls-files failed ({out.returncode}): {out.stderr.strip()[-500:]}")
    return [
        root / name
        for name in sorted(set(out.stdout.split("\0")))
        if Path(name).suffix in SUFFIXES
        and not name.startswith(SKIPPED_PREFIXES)
        and not TRANSLATION_RE.fullmatch(name)
        and "target" not in Path(name).parts
        and (root / name).is_file()
        and (root / name).resolve() == root.resolve() / name  # a link may lead to private files elsewhere
        and name not in KOREAN_DOCUMENTS
    ]


def check(root: Path = ROOT) -> list[str]:
    return [
        problem
        for path in collect(root)
        for problem in lint_source(path.read_text(encoding="utf-8", errors="replace"), path.relative_to(root).as_posix())
    ]


def main() -> int:
    try:
        problems = check()
    except GitError as exc:
        print(exc, file=sys.stderr)
        return 2
    print("\n".join(problems) if problems else "Language OK")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(errors="backslashreplace")  # the name of a file can be any bytes
    sys.exit(main())
