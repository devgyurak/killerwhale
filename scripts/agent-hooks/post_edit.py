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

from _hookio import OWN_ROOT, allow, block, context, handed_over, notice, read_payload, run_twin, targets  # noqa: E402

ASSET_SOURCES = (".claude/agents/", ".claude/skills/", ".claude/rules/", "scripts/agentic/sync_agent_assets.py")


def main() -> None:
    # here and not at the top: the edited file may be one of these, and a syntax error in it has to be reported
    import doc_sync
    import lint_crates
    import lint_tests
    import sync_agent_assets

    payload = read_payload()
    root = OWN_ROOT
    edited = targets(payload)
    own = [p for tree, p in edited if tree == root]
    paths = [p for p in own if (root / p).is_file()]
    blockers: list[str] = []
    notes: list[str] = []
    warnings: list[str] = []
    # one patch can touch several worktrees; each is checked by its own hook, which does not pass it on again
    others = {tree for tree, _ in edited if tree and tree != root} if not handed_over() else set()
    for tree in sorted(others):
        output = run_twin(tree, payload)
        if output.get("decision") == "block":
            blockers.append(f"In {tree}:\n{output.get('reason', '')}")
        elif note := output.get("hookSpecificOutput", {}).get("additionalContext"):
            notes.append(f"In {tree}:\n{note}")
        elif warning := output.get("systemMessage"):
            warnings.append(warning)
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
    if any(p.as_posix().startswith(ASSET_SOURCES) for p in own):  # a deleted source also takes its copies along
        result = sync_agent_assets.sync()
        notes.append(f"Regenerated Codex and Pi assets from the sources ({len(result.written)} files).")
        if left := result.render_left():
            notes.append(left)

    if blockers:
        block("\n\n".join(blockers + notes))
    if notes:
        context("PostToolUse", "\n\n".join(notes + warnings))
    if warnings:
        notice("\n".join(warnings))
    allow()


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:  # a crash would look like "nothing to report"
        block(f"The edit check itself failed, probably because the edited file cannot be parsed: {type(exc).__name__}: {exc}")
