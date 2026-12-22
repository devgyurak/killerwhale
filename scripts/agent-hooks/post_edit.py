#!/usr/bin/env python3
"""PostToolUse — feed back right after an edit. Only work that finishes within a second (clippy and tests: Stop gate).

- crates/**/*.rs : test rules
- Cargo.toml     : crate layers
- *.md           : sync markers and links
- .claude/{agents,skills,rules}, generator : regenerate Codex and Pi assets
- anything else  : point to linked docs

The user or another agent may be saving the same file, so the edited file is never rewritten here. The Stop gate checks formatting.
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
from _hookio import allow, block, context, hand_over, read_payload, targets  # noqa: E402

ASSET_SOURCES = (".claude/agents/", ".claude/skills/", ".claude/rules/", "scripts/agentic/sync_agent_assets.py")


def main() -> None:
    payload = read_payload()
    root = hand_over(payload)
    paths = [p for tree, p in targets(payload) if tree == root and (root / p).is_file()]
    if not paths:
        allow()
    blockers: list[str] = []
    notes: list[str] = []
    doc_map = doc_sync.load_map()

    for path in paths:
        posix = path.as_posix()
        if path.suffix == ".rs" and posix.startswith("crates/"):
            if violations := lint_tests.lint_file(root / path):
                blockers.append("Test rule violations (.claude/rules/testing.md):\n" + "\n".join(violations))
        if path.name == "Cargo.toml" and (violations := lint_crates.check()):
            blockers.append("Crate layer violations (docs/architecture.md#layers):\n" + "\n".join(violations))
        if path.suffix == ".md" and (
            stale := doc_sync.verify_markers([root / path]) + doc_sync.verify_links([root / path])
        ):
            blockers.append("Doc-code mismatch:\n" + "\n".join(stale))
        if doc_map.is_watched(posix):
            docs = sorted(doc_map.docs_for(posix) - {posix})
            notes.append(
                f"Docs linked to {posix}: {', '.join(docs)}. If behavior, values, or names changed, fix them in the same task."
                if docs
                else f"{posix} has no mapping in docs/doc-map.toml. Map the doc that describes it."
            )
    if any(p.as_posix().startswith(ASSET_SOURCES) for p in paths):
        result = sync_agent_assets.sync()
        notes.append(f"Regenerated Codex and Pi assets from the sources ({len(result.written)} files).")
        if left := result.render_left():
            notes.append(left)

    if blockers:
        block("\n\n".join(blockers + notes))
    if notes:
        context("PostToolUse", "\n\n".join(notes))
    allow()


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:  # a crash would look like "nothing to report"
        block(f"The edit check itself failed, probably because the edited file cannot be parsed: {type(exc).__name__}: {exc}")
