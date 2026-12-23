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

import fcntl
import hashlib
import itertools
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import unicodedata
from collections.abc import Iterable, Iterator
from contextlib import contextmanager, suppress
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


def _source(path: Path) -> Path:
    """A link out of .claude/ could copy a private file into the repository."""
    if not path.resolve().is_relative_to(ROOT.resolve() / ".claude"):
        raise ValueError(f"{path.relative_to(ROOT)} points out of .claude/")
    if path.name.startswith(MARK):
        raise ValueError(f"{path.relative_to(ROOT)} has a name this program uses for its own files")
    return path


KEPT_BESIDE = ".replaced-"
UNJUDGED = ".replacing-"  # what is in it may be the only copy of an edit, so age never deletes it
MARK = ".by-sync-agent-assets"  # in every folder we make. Others may have folders of the same name
BEGUN = f"{MARK}.copying"  # which file a copy goes to, while it is being made
STAGED = f"{MARK}.new"  # what we are about to put in place. A name no source has, so it is never taken for an edit


def expected_files() -> dict[Path, bytes]:
    out = {path: text.encode() for path, text in PI_FILES.items()}
    names: dict[str, str] = {}  # as a file system that ignores letter case sees them
    for src in sorted((CLAUDE / "agents").glob("*.md")):
        meta, body = frontmatter(_source(src).read_text(encoding="utf-8"))
        rel = src.relative_to(ROOT).as_posix()
        if not re.fullmatch(r"[A-Za-z0-9_-]+", meta["name"]):  # it becomes the name of a file
            raise ValueError(f"{rel}: the name of an agent has only letters, digits, - and _")
        codex = ROOT / ".codex/agents" / f"{meta['name'].replace('-', '_')}.toml"
        if (taken := names.setdefault(codex.name.lower(), rel)) != rel:
            raise ValueError(f"{rel}: has the same name for Codex as {taken}")
        out[codex] = _codex_agent(rel, meta, body).encode()
        out[ROOT / ".pi/prompts" / src.name] = _pi_prompt(rel, meta, body).encode()
    for kind in ("skills", "rules"):
        for src in sorted((CLAUDE / kind).rglob("*")):
            if src.is_file() and src.name != ".DS_Store":
                out[ROOT / ".agents" / kind / src.relative_to(CLAUDE / kind)] = _source(src).read_bytes()
    return out


def _stale_marked(expected: dict[Path, bytes]) -> list[Path]:
    """Generated files whose source is gone. Only marked files; personal prompts and agents are not touched."""
    found = [*(ROOT / ".codex/agents").glob("*.toml"), *(ROOT / ".pi/prompts").glob("*.md")]
    # we never make links, and one could lead to a private file
    return sorted(p for p in found if p not in expected and not _linked(p) and GENERATED_MARK in p.read_text(encoding="utf-8")[:1000])


def _orphan_copies(expected: dict[Path, bytes]) -> list[Path]:
    """.agents/ holds unmarked copies, so who made a file is unknown. Report only, never delete."""
    found = [*(ROOT / ".agents/skills").rglob("*"), *(ROOT / ".agents/rules").rglob("*")]
    return sorted(p for p in found if p.is_file() and p not in expected and p.name != ".DS_Store" and not p.parent.name.startswith((KEPT_BESIDE, UNJUDGED)))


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


def _place(file: Path, place: Path) -> bool:
    """Puts the file at a place that must be free. Unlike a rename this never replaces what appeared there meanwhile.

    False when only a copy is there: a program that has the file open still writes to the original.
    """
    try:
        os.link(file, place)
        return True
    except FileExistsError:
        raise
    except OSError:  # no hard links on this file system
        begun = file.with_name(BEGUN)
        with place.open("xb") as copy:
            try:
                begun.write_text(str(os.fstat(copy.fileno()).st_ino), encoding="utf-8")  # before any content
                copy.write(file.read_bytes())
                copy.flush()
            except BaseException:  # a part of the file would look like all of it
                if place.exists() and os.path.samestat(place.lstat(), os.fstat(copy.fileno())):  # not what an editor saved there
                    place.unlink()
                raise
            finally:
                begun.unlink(missing_ok=True)
        return False


def _put_back(old: Path, path: Path) -> bool:
    """False when only a copy went back."""
    # when an editor saved again in the meantime, every version stays
    beside = (path.with_name(f"{path.name}.edited{number or ''}") for number in itertools.count())
    for place in itertools.chain([path], beside):
        try:
            return _place(old, place)
        except FileExistsError:
            continue
    return False


def _keep(old: Path, path: Path) -> bool:
    """A program that has the old file open may still be writing to it. That must end up somewhere it can be found.

    False when it cannot be moved out of the work tree.
    """
    record = _record_file()
    if not record:
        return False
    try:  # a folder of its own each time, or the next regeneration would delete a file that is still being written to
        folder = record.parent / "replaced"
        folder.mkdir(parents=True, exist_ok=True)
        _forget_old(folder.iterdir())
        os.rename(old, Path(tempfile.mkdtemp(dir=folder, prefix="")) / _rel(path).replace("/", "__"))
    except OSError:  # read-only, or another file system, where the open file cannot be moved to
        return False
    return True


def _forget_old(entries: Iterable[Path]) -> None:
    """Deletes what nobody has written to for a month."""
    limit = time.time() - 30 * 24 * 60 * 60
    for entry in entries:
        files = list(entry.iterdir()) if entry.is_dir() else [entry]
        if all(file.stat().st_mtime < limit for file in [entry, *files]):
            shutil.rmtree(entry, ignore_errors=True) if entry.is_dir() else entry.unlink(missing_ok=True)


def _replace(path: Path, content: bytes | None, recorded: dict[str, list[str]]) -> bool:
    """Writes the file, or deletes it for None. False, with the file as it was, if somebody else's work would be lost.

    The old file is moved aside before it is judged, so an edit saved in between is judged too and not overwritten.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    folder = Path(tempfile.mkdtemp(dir=path.parent, prefix=UNJUDGED))
    (folder / MARK).write_text(path.name, encoding="utf-8")
    old, new = folder / path.name, folder / STAGED
    disposable = True  # the folder, once nothing in it is the only copy
    needed = True  # the old file
    try:
        if content is not None:
            new.write_bytes(content)
            new.chmod(0o644)
        if path.exists():
            disposable = False
            keep = True
            os.rename(path, old)
            try:
                keep = not _ours(path, old.read_bytes(), recorded)
            finally:
                if keep:
                    disposable = _put_back(old, path)
            if keep:
                return False
            needed = False
            disposable = _keep(old, path)
        if content is None:
            return True
        try:
            _place(new, path)
        except FileExistsError:
            return False
        return True
    finally:
        new.unlink(missing_ok=True)
        if disposable:
            shutil.rmtree(folder, ignore_errors=True)
        else:
            if path.exists() or not needed:  # its content is there, or was not needed: only a program that has the old file open matters
                folder = _let_age(folder)
            print(f"The previous content of {path} is in {folder / path.name}", file=sys.stderr)


def _let_age(folder: Path) -> Path:
    return folder.rename(folder.with_name(folder.name.replace(UNJUDGED, KEPT_BESIDE, 1)))


def _drop(folder: Path, *files: Path) -> None:
    """Deletes these files and the folder, unless somebody has put something else into it."""
    for file in (*files, folder / BEGUN, folder / MARK):
        file.unlink(missing_ok=True)
    with suppress(OSError):
        folder.rmdir()


def _is_begun_copy(path: Path, whole: Path) -> bool:
    """Is this what a killed run had copied of the file? Nothing is lost with it: the other file has all of it.

    The note tells it from a file that somebody has shortened.
    """
    begun = whole.with_name(BEGUN)
    if not path.is_file() or not whole.is_file() or not begun.is_file():
        return False
    if begun.read_text(encoding="utf-8") != str(path.stat().st_ino):
        return False
    content, everything = path.read_bytes(), whole.read_bytes()
    return len(content) < len(everything) and everything.startswith(content)


def _recover(recorded: dict[str, list[str]]) -> None:
    """Puts back what a run that was killed had moved aside. Only while no other run is going on."""
    for top in (".agents", ".codex", ".pi"):
        for folder in sorted((ROOT / top).rglob(f"{UNJUDGED}*")):
            if _linked(folder) or not (folder / MARK).is_file():
                continue
            staged = folder / STAGED
            name = (folder / MARK).read_text(encoding="utf-8")
            place = folder.parent / (name or MARK)
            if any(_is_begun_copy(place, whole) for whole in (staged, folder / place.name)):
                place.unlink()
            staged.unlink(missing_ok=True)  # maybe only half of it
            files = sorted(f for f in folder.iterdir() if f.name not in (MARK, BEGUN))
            if not files:
                _drop(folder)
                continue
            old, path = files[0], folder.parent / files[0].name
            if path.exists() and path.samefile(old):  # it was back already
                _drop(folder, old)
            elif (path.exists() and _ours(path, old.read_bytes(), recorded)) or not _put_back(old, path):
                _let_age(folder)
            else:
                _drop(folder, old)


@contextmanager
def _alone() -> Iterator[bool]:
    """One run at a time. The lock ends with the process, however it ends. False when there is no place for it."""
    try:
        record = _record_file()
        if record:
            record.parent.mkdir(parents=True, exist_ok=True)
        lock_file = record.with_name("generate.lock").open("w") if record else None
    except OSError:  # read-only
        lock_file = None
    if not lock_file:
        yield False
        return
    with lock_file as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield True


def _ours(path: Path, content: bytes, recorded: dict[str, list[str]]) -> bool:
    """Is nothing lost without this content? It is what we last wrote, or what was committed."""
    if _digest(content) in recorded.get(_rel(path), []):
        return True
    out = subprocess.run(["git", "cat-file", "blob", f"HEAD:{_rel(path)}"], cwd=ROOT, capture_output=True, check=False)
    return out.returncode == 0 and out.stdout == content


def _folded(name: str) -> str:
    return unicodedata.normalize("NFC", name).casefold()


def _respell(path: Path) -> str | None:
    """Gives the file and its folders the letter case the source has. Returns how it was called when that was different.

    A file system that ignores letter case finds the old file under the new name.
    """
    if not path.exists():
        return None
    place, before = ROOT, ROOT
    for name in path.relative_to(ROOT).parts:
        names = os.listdir(place)
        # by its name: a link beside it can lead to the same file
        found = name if name in names else next((n for n in names if _folded(n) == _folded(name)), name)
        if found != name:
            os.rename(place / found, place / name)
        place, before = place / name, before / found
    return None if before == path else _rel(before)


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


def _write_record(file: Path, hashes: dict[str, list[str]]) -> None:
    half = file.with_name(f"{file.name}.half")
    half.write_text(json.dumps(hashes, indent=1), encoding="utf-8")
    half.replace(file)


def sync() -> SyncResult:
    with _alone() as is_alone:
        return _sync(is_alone)


def _sync(is_alone: bool) -> SyncResult:
    expected = expected_files()
    record_file = _record_file()
    try:
        recorded = json.loads(record_file.read_text(encoding="utf-8")) if record_file else {}
    except (OSError, json.JSONDecodeError):
        recorded = {}
    recorded = {k: [v] if isinstance(v, str) else v for k, v in recorded.items()} if isinstance(recorded, dict) else {}
    if is_alone:
        _recover(recorded)
    if is_alone and record_file and any(not _linked(p) and (not p.is_file() or p.read_bytes() != c) for p, c in expected.items()):
        # before the first file changes, or a run that is killed leaves files that look like edits
        with suppress(OSError):
            _write_record(record_file, {**recorded, **{_rel(p): sorted({*recorded.get(_rel(p), []), _digest(c)}) for p, c in expected.items()}})
    result = SyncResult([], [], [])
    for path, content in expected.items():
        if _linked(path):
            result.conflicts.append(_rel(path))
            continue
        if (old := _respell(path)) and path.is_file() and _ours(ROOT / old, path.read_bytes(), recorded):
            recorded[_rel(path)] = [_digest(path.read_bytes())]  # it was recorded and committed under the old name
        if path.is_file() and path.read_bytes() == content:
            continue
        done = (path.is_file() or not path.exists()) and _replace(path, content, recorded)
        (result.written if done else result.conflicts).append(_rel(path))
    result.orphans = [_rel(p) for p in _orphan_copies(expected)]
    for path in _stale_marked(expected):
        done = not _linked(path) and _replace(path, None, recorded)
        (result.written if done else result.conflicts).append(_rel(path))
    if record_file:
        kept = {_rel(p): [_digest(c)] for p, c in expected.items() if _rel(p) not in result.conflicts}
        try:
            if not is_alone:
                raise PermissionError
            _write_record(record_file, kept)
        except OSError:
            print(f"{record_file.parent} cannot be written, so the next run takes what is generated now for edits, unless it is committed", file=sys.stderr)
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
