#!/usr/bin/env python3
"""Generate Codex and Pi assets from the .claude/ sources, so the rules do not diverge between tools.

  Source (edit these)            Generated (never edit)
  .claude/agents/<name>.md   →   .codex/agents/<name>.toml, .pi/prompts/<name>.md
  .claude/skills/**          →   .agents/skills/**        (Codex · Pi)
  .claude/rules/*.md         →   .agents/rules/*.md       (Codex · Pi)
  this script                →   .pi/settings.json, .pi/extensions/workflow.ts

Grok reads the hooks, skills, agents, and rules in .claude/ directly, so nothing is generated for it
(docs/agentic-workflow.md#per-tool-wiring).

Usage: sync_agent_assets.py [--check]    --check changes nothing and exits 1 if anything differs
"""

from __future__ import annotations
import os
import tempfile

import hashlib
import json
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CLAUDE = ROOT / ".claude"
WRITE_TOOLS = {"Edit", "Write", "NotebookEdit"}
EFFORT_BY_MODEL = {"fable": "high", "opus": "high", "sonnet": "medium", "haiku": "low"}
GENERATED_MARK = "Generated file. Source: .claude/agents/"
PI_FILES = {
    ROOT / ".pi/settings.json": '{"enableSkillCommands": true}\n',
    ROOT / ".pi/extensions/workflow.ts": (
        "// Generated file. Source: scripts/agentic/pi-workflow.ts\n"
        'export { default } from "../../scripts/agentic/pi-workflow.ts";\n'
    ),
}


def frontmatter(text: str) -> tuple[dict[str, str], str]:
    head, _, body = text.removeprefix("---\n").partition("\n---\n")
    pairs = (line.partition(":") for line in head.splitlines())
    return {k.strip(): v.strip() for k, sep, v in pairs if sep}, body.strip()


def _codex_agent(source: str, meta: dict[str, str], body: str) -> str:
    tools = {t.strip() for t in meta["tools"].split(",")}
    escaped = body.replace("\\", "\\\\").replace('"""', '\\"\\"\\"')
    return (
        f"# Generated file. Source: {source}\n"
        f"name = {json.dumps(meta['name'].replace('-', '_'))}\n"
        f"description = {json.dumps(meta['description'], ensure_ascii=False)}\n"
        f"model_reasoning_effort = {json.dumps(EFFORT_BY_MODEL.get(meta.get('model', ''), 'medium'))}\n"
        f"sandbox_mode = {json.dumps('workspace-write' if tools & WRITE_TOOLS else 'read-only')}\n\n"
        f'developer_instructions = """\n{escaped}\n"""\n'
    )


def _pi_prompt(source: str, meta: dict[str, str], body: str) -> str:
    description = json.dumps(meta["description"], ensure_ascii=False)
    return f"---\ndescription: {description}\n---\n\n<!-- Generated file. Source: {source} -->\n\n{body}\n\nRequested scope: $ARGUMENTS\n"


def expected_files() -> dict[Path, bytes]:
    out = {path: text.encode() for path, text in PI_FILES.items()}
    for src in sorted((CLAUDE / "agents").glob("*.md")):
        meta, body = frontmatter(src.read_text(encoding="utf-8"))
        rel = src.relative_to(ROOT).as_posix()
        out[ROOT / ".codex/agents" / f"{meta['name'].replace('-', '_')}.toml"] = _codex_agent(rel, meta, body).encode()
        out[ROOT / ".pi/prompts" / src.name] = _pi_prompt(rel, meta, body).encode()
    for kind in ("skills", "rules"):
        for src in sorted((CLAUDE / kind).rglob("*")):
            if src.is_file() and src.name != ".DS_Store":
                out[ROOT / ".agents" / kind / src.relative_to(CLAUDE / kind)] = src.read_bytes()
    return out


def _stale_marked(expected: dict[Path, bytes]) -> list[Path]:
    """Generated files whose source is gone. Only marked files; personal prompts and agents are not touched."""
    found = [*(ROOT / ".codex/agents").glob("*.toml"), *(ROOT / ".pi/prompts").glob("*.md")]
    return sorted(p for p in found if p not in expected and GENERATED_MARK in p.read_text(encoding="utf-8")[:1000])


def _orphan_copies(expected: dict[Path, bytes]) -> list[Path]:
    """.agents/ holds unmarked copies, so who made a file is unknown. Report only, never delete."""
    found = [*(ROOT / ".agents/skills").rglob("*"), *(ROOT / ".agents/rules").rglob("*")]
    return sorted(p for p in found if p.is_file() and p not in expected and p.name != ".DS_Store")


def drift() -> list[str]:
    expected = expected_files()
    changed = [p for p, content in expected.items() if _linked(p) or not p.is_file() or p.read_bytes() != content]
    return [_rel(p) for p in [*changed, *_stale_marked(expected), *_orphan_copies(expected)]]


def _rel(path: Path) -> str:
    return path.relative_to(ROOT).as_posix()


def _digest(content: bytes) -> str:
    return hashlib.sha256(content).hexdigest()


def _git(*args: str) -> str | None:
    out = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, check=False)
    return out.stdout if out.returncode == 0 else None


def _record_file() -> Path | None:
    """Hashes of the last generated content, kept per work tree."""
    out = _git("rev-parse", "--path-format=absolute", "--git-path", "agentic/generated.json")
    return Path(out.strip()) if out else None


def _linked(path: Path) -> bool:
    """Is the file or a folder above it a symlink? Writing would then change something outside this repository."""
    return any(p.is_symlink() for p in [path, *path.parents] if p.is_relative_to(ROOT) and p != ROOT)


def _write(path: Path, content: bytes) -> None:
    """Replaces the file in one step, so a reader never sees half of it and a link put there meanwhile is not followed."""
    path.parent.mkdir(parents=True, exist_ok=True)
    handle, name = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.")
    try:
        with os.fdopen(handle, "wb") as f:
            f.write(content)
        os.chmod(name, 0o644)
        os.replace(name, path)
    except OSError:
        os.unlink(name)
        raise


def _ours(path: Path, recorded: dict[str, str]) -> bool:
    """Is nothing lost by overwriting or deleting? The content is what we last wrote, or what was committed."""
    if recorded.get(_rel(path)) == _digest(path.read_bytes()):
        return True
    tracked = _git("ls-files", "--error-unmatch", "--", _rel(path)) is not None
    return tracked and _git("status", "--porcelain", "--", _rel(path)) == ""


@dataclass
class SyncResult:
    written: list[str]
    conflicts: list[str]
    orphans: list[str]

    def render_left(self) -> str:
        parts = []
        if self.conflicts:
            parts.append("Generated files not overwritten because of hand edits or symlinks (move the edits to the source, delete the file, rerun):")
            parts += self.conflicts
        if self.orphans:
            parts += ["Files with no source (delete if unneeded, otherwise move to .claude/):", *self.orphans]
        return "\n".join(parts)


def sync() -> SyncResult:
    expected = expected_files()
    record_file = _record_file()
    try:
        recorded = json.loads(record_file.read_text(encoding="utf-8")) if record_file else {}
    except (OSError, json.JSONDecodeError):
        recorded = {}
    result = SyncResult([], [], [_rel(p) for p in _orphan_copies(expected)])
    for path, content in expected.items():
        if _linked(path):
            result.conflicts.append(_rel(path))
            continue
        if path.is_file() and path.read_bytes() == content:
            continue
        if path.exists() and not (path.is_file() and _ours(path, recorded)):
            result.conflicts.append(_rel(path))
            continue
        _write(path, content)
        result.written.append(_rel(path))
    for path in _stale_marked(expected):
        if not _linked(path) and _ours(path, recorded):
            path.unlink()
            result.written.append(_rel(path))
        else:
            result.conflicts.append(_rel(path))
    if record_file:
        kept = {_rel(p): _digest(c) for p, c in expected.items() if _rel(p) not in result.conflicts}
        record_file.parent.mkdir(parents=True, exist_ok=True)
        record_file.write_text(json.dumps(kept, indent=1), encoding="utf-8")
    return result


def main(argv: list[str]) -> int:
    if "--check" in argv:
        found = drift()
        print("\n".join(["Generated files that differ from the sources (run sync_agent_assets.py):", *found]) if found else "Generated files are up to date")
        return 1 if found else 0
    result = sync()
    print(f"Updated {len(result.written)} generated files")
    if left := result.render_left():
        print(left)
    return 1 if left else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
