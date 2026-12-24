#!/usr/bin/env python3
"""SessionStart — put the working conventions and remaining doc debt into the context."""

from __future__ import annotations

import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "agentic")]

import doc_sync  # noqa: E402
from _hookio import OWN_ROOT, context, emit, read_payload, repo_root, run_twin  # noqa: E402

REMINDER = (
    "killerwhale conventions: follow the `feature` skill for features and bugs, `port-orca` for porting Orca features. "
    "When you stop, the Stop gate checks doc sync, test rules, crate layers, language, clippy, and tests."
)


def main() -> None:
    payload = read_payload()
    if (root := repo_root(payload)) != OWN_ROOT:
        emit(run_twin(root, payload))
    try:
        report = doc_sync.working_report()
        debt = "" if report.ok else "\n\nProblems left from earlier work:\n" + report.render()[:4000]
    except doc_sync.GitError as exc:
        debt = f"\n\nCould not check doc status: {exc}"
    context("SessionStart", REMINDER + debt)


if __name__ == "__main__":
    main()
