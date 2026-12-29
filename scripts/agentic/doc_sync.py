#!/usr/bin/env python3
"""Doc-code sync checker (docs/agentic-workflow.md#doc-sync).

It prevents two things.

1) Missed co-changes — docs/doc-map.toml defines "when this code changes, review this doc".
   It is a violation if a doc mapped to a changed code file was not changed in the same change and there is no
   acknowledgment (ack) that it needs no edit. A watched file with no mapping is also a violation (add the mapping first).

2) Value and name mismatches — sync markers in docs are compared with the Rust source.
     <!-- sync: crates/<crate>/src/limits.rs::MAX_PANES -->8<!-- /sync -->
       → the const/static literal value must equal the value shown in the doc (8).
     <!-- sync: crates/<crate>/src/session.rs::SessionState -->
       → the symbol (struct, enum, trait, type, fn, mod, const) must exist (detects renames and deletions).
   Relative markdown links and doc paths listed in doc-map must also exist.

Usage:
  doc_sync.py related <file> ...               print mapped docs
  doc_sync.py verify                           check markers, links, doc-map (part 2 only)
  doc_sync.py check --working                  parts 1+2 on work tree changes (agent Stop hook)
  doc_sync.py check --staged [--commit-msg F]  on staged changes (git commit-msg hook, accepts Docs-Ack trailers)
  doc_sync.py check --range BASE..HEAD         on a commit range (CI, accepts Docs-Ack trailers of commits in range).
                                               A doc edit counts for code in its own commit and before it
  doc_sync.py ack <doc> --reason "<reason>"    record "no doc edit needed" for the current work tree changes
  doc_sync.py status                           summarize remaining doc debt in the current work tree

Docs-Ack trailer format (last paragraph of the commit message):
  Docs-Ack: docs/architecture.md: internal refactoring, no behavior change
"""

from __future__ import annotations

import fcntl
import hashlib
import json
import os
import re
import subprocess
import sys
import tomllib
from collections.abc import Iterable
from dataclasses import dataclass, field
from datetime import UTC, datetime
from functools import cache
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rust_text import mask  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
DOC_MAP = ROOT / "docs" / "doc-map.toml"

SYNC_RE = re.compile(r"<!--\s*sync:\s*(?P<path>[^\s:]+)::(?P<symbol>\w+)\s*-->(?:(?P<value>.*?)<!--\s*/sync\s*-->)?")
CLOSING_RE = re.compile(r"<!--\s*/sync\s*-->")
INLINE_CODE_RE = re.compile(r"(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)")
LINK_RE = re.compile(r"(?<!!)\[[^\]]*\]\((?P<target>[^)\s]+)\)")
TRAILER_RE = re.compile(r"^Docs-Ack:\s*(?P<doc>\S+?):?\s+(?P<reason>.+)$", re.MULTILINE)


# ------------------------------------------------------------------ glob


@cache
def _glob_re(pattern: str) -> re.Pattern[str]:
    out = ""
    i = 0
    while i < len(pattern):
        if pattern.startswith("**/", i):
            out += "(?:.*/)?"
            i += 3
        elif pattern.startswith("**", i):
            out += ".*"
            i += 2
        elif pattern[i] == "*":
            out += "[^/]*"
            i += 1
        elif pattern[i] == "?":
            out += "[^/]"
            i += 1
        else:
            out += re.escape(pattern[i])
            i += 1
    return re.compile(out + r"\Z")


def matches(path: str, patterns: Iterable[str]) -> bool:
    return any(_glob_re(p).match(path) for p in patterns)


# ------------------------------------------------------------------ doc-map


@dataclass(frozen=True)
class Rule:
    code: tuple[str, ...]
    docs: tuple[str, ...]
    why: str


@dataclass(frozen=True)
class DocMap:
    watched: tuple[str, ...]
    ignored: tuple[str, ...]
    rules: tuple[Rule, ...]

    def docs_for(self, path: str) -> set[str]:
        return {d for r in self.rules if matches(path, r.code) for d in r.docs}

    def is_watched(self, path: str) -> bool:
        return matches(path, self.watched) and not matches(path, self.ignored)


def is_part(path: str, doc: str) -> bool:
    """Whether a changed file updates a mapped doc: itself, or a page right in it when it is a folder (`docs/design/`).

    A page that is gone or empty says nothing about the code.
    """
    if path == doc:
        return True
    name = path.removeprefix(doc) if doc.endswith("/") and path.startswith(doc) else ""
    page = ROOT / path
    return name.endswith(".md") and "/" not in name and page.is_file() and page.stat().st_size > 0


def load_map() -> DocMap:
    data = tomllib.loads(DOC_MAP.read_text(encoding="utf-8"))
    rules = tuple(Rule(tuple(r["code"]), tuple(r["docs"]), r.get("why", "")) for r in data.get("rule", []))
    s = data.get("settings", {})
    return DocMap(tuple(s.get("watched", [])), tuple(s.get("ignored", [])), rules)


# ------------------------------------------------------------------ git


class GitError(Exception):
    """git failed. Must be distinct from "no changes" so the gate does not pass silently."""


def _git(*args: str) -> str:
    out = subprocess.run(["git", "-c", "core.quotepath=off", *args], cwd=ROOT, capture_output=True, encoding="utf-8", errors="surrogateescape", check=False)
    if out.returncode:
        raise GitError(f"git {' '.join(args[:3])} failed ({out.returncode}): {out.stderr.strip()[-500:]}")
    return out.stdout


def state_dir() -> Path:
    raw = _git("rev-parse", "--git-path", "agentic").strip() or ".git/agentic"
    p = (ROOT / raw).resolve()
    p.mkdir(parents=True, exist_ok=True)
    return p


def working_changes() -> list[str]:
    entries = _git("status", "--porcelain=v1", "-z", "-uall", "--no-renames").split("\0")
    return sorted({e[3:] for e in entries if len(e) > 3})


def staged_changes() -> list[str]:
    return sorted({p for p in _git("diff", "--cached", "--name-only", "-z", "--no-renames").split("\0") if p})


def range_changes(rev_range: str) -> list[str]:
    base, _, head = rev_range.partition("..")
    out = _git("diff", "--name-only", "-z", "--no-renames", f"{base}...{head or 'HEAD'}")
    return sorted({p for p in out.split("\0") if p})


def range_acks(rev_range: str, doc_map: DocMap, updated: Iterable[str] = ()) -> dict[str, str]:
    """Acks that cover every commit in the range that changed the mapped code: made in that commit or in a later one.

    A change of a doc in `updated` counts like an ack. A merge counts as a change only for what was edited while merging (remerge).
    """
    log = _git(
        "log", "-z", "--reverse", "--topo-order", "--no-renames", "--name-only", "--diff-merges=remerge",
        "--format=%x01%H %P%n%(trailers:key=Docs-Ack,unfold)%x02", rev_range,
    )  # fmt: skip
    mapped = {doc for rule in doc_map.rules for doc in rule.docs}
    remaining = set(range_changes(rev_range))  # what was undone again needs no doc
    earlier: dict[str, set[str]] = {}  # each commit with the ones before it
    changes: dict[str, set[str]] = {}
    acks: dict[str, list[tuple[str, str]]] = {}
    for entry in log.split("\x01")[1:]:
        head, _, files = entry.partition("\x02")
        ids, _, trailers = head.partition("\n")
        commit, *parents = ids.split()
        earlier[commit] = {commit}.union(*(earlier.get(p, set()) for p in parents))
        for path in (name.lstrip("\n") for name in files.split("\0")):
            for doc in mapped if path in updated else ():
                if is_part(path, doc):
                    acks.setdefault(doc, []).append((commit, "updated"))
            for doc in doc_map.docs_for(path) if path in remaining and doc_map.is_watched(path) else ():
                changes.setdefault(doc, set()).add(commit)
        for doc, reason in trailer_acks(trailers).items():
            acks.setdefault(doc, []).append((commit, reason))
    return {
        doc: given[-1][1]
        for doc, given in acks.items()
        if changes.get(doc, set()) <= set().union(*(earlier[commit] for commit, _ in given))
    }


def incoming_acks(doc_map: DocMap) -> dict[str, str]:
    """Acks of the commits being merged, except for code the merge itself changed again (conflict resolution)."""
    acks = range_acks("HEAD..MERGE_HEAD", doc_map)
    # what git would have merged by itself. Exit code 1 means conflicts, whose files then differ from it
    merged = subprocess.run(
        ["git", "merge-tree", "--write-tree", "--no-messages", "HEAD", "MERGE_HEAD"], cwd=ROOT, capture_output=True, encoding="utf-8", errors="surrogateescape", check=False
    )
    if merged.returncode not in (0, 1):
        raise GitError(f"git merge-tree failed ({merged.returncode}): {merged.stderr.strip()[-500:]}")
    tree = merged.stdout.partition("\n")[0]
    for path in _git("diff", "--cached", "--name-only", "-z", "--no-renames", tree).split("\0"):
        for doc in doc_map.docs_for(path):
            acks.pop(doc, None)
    return acks


# ------------------------------------------------------------------ acks


def _fingerprint(paths: Iterable[str]) -> str:
    h = hashlib.sha256()
    for p in sorted(paths):
        f = ROOT / p
        h.update(os.fsencode(p))
        if f.is_symlink():  # git keeps where it leads, and that may be a private file
            h.update(b"->" + os.fsencode(os.readlink(f)))
            continue
        h.update(hashlib.sha256(f.read_bytes()).digest() if f.exists() else b"<deleted>")
    return h.hexdigest()


def _acks_file() -> Path:
    return state_dir() / "doc-acks.json"


def load_acks() -> dict[str, dict[str, str]]:
    try:
        return json.loads(_acks_file().read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return {}


def trailer_acks(message: str) -> dict[str, str]:
    return {m.group("doc"): m.group("reason").strip() for m in TRAILER_RE.finditer(message)}


# ------------------------------------------------------------------ verify (part 2)


_VIS = r"^[ \t]*(?:pub(?:\([^)]*\))?\s+)?"
_VALUE_ITEM_RE = re.compile(_VIS + r"(?:const|static(?:\s+mut)?)\s+(\w+)\s*:[^=;]+=", re.MULTILINE)
_NAMED_ITEM_RE = re.compile(
    _VIS + r"(?:(?:default|const|async|unsafe|extern(?:\s+\S+)?)\s+)*(?:struct|enum|union|trait|type|fn|mod)\s+(\w+)",
    re.MULTILINE,
)
_INT_SUFFIX_RE = re.compile(r"(?<=[0-9a-fA-F])_?(?:[iu](?:8|16|32|64|128|size)|f(?:32|64))$")


def rust_symbols(source: str) -> dict[str, str | None]:
    """Name → value expression for const/static, None for other items."""
    masked = mask(source)
    table: dict[str, str | None] = {m.group(1): None for m in _NAMED_ITEM_RE.finditer(masked)}
    for m in _VALUE_ITEM_RE.finditer(masked):
        end = masked.find(";", m.end())
        table[m.group(1)] = source[m.end() : end if end >= 0 else None].strip()
    return table


def literal_text(expression: str) -> str | None:
    """Convert a Rust literal to its doc form. None if not a literal (Duration::from_secs(5) and the like)."""
    if m := re.fullmatch(r'"((?:[^"\\]|\\.)*)"', expression):
        return m.group(1)
    if expression in {"true", "false"}:
        return expression
    number = _INT_SUFFIX_RE.sub("", expression) if not expression.startswith("0x") else expression
    number = number.replace("_", "")
    return number if re.fullmatch(r"-?(?:0x[0-9a-fA-F]+|\d+(?:\.\d+)?)", number) else None


def _is_own(path: Path) -> bool:
    """A link may lead to a private file, and what is in it would be printed."""
    return path.resolve().is_relative_to(ROOT.resolve())


def verify_markers(doc_paths: Iterable[Path]) -> list[str]:
    problems: list[str] = []
    for doc in doc_paths:
        rel_doc = doc.relative_to(ROOT).as_posix()
        in_fence = False
        for lineno, raw_line in enumerate(doc.read_text(encoding="utf-8").splitlines(), start=1):
            if raw_line.lstrip().startswith("```"):
                in_fence = not in_fence
                continue
            if in_fence:
                continue  # markers inside code blocks are syntax examples
            line = INLINE_CODE_RE.sub(lambda m: "" if "<!--" in m.group() else m.group(), raw_line)  # skip examples written as inline code, like `<!-- sync: … -->`
            if CLOSING_RE.search(SYNC_RE.sub("", line)):
                problems.append(f"{rel_doc}:{lineno}: `/sync` without its marker on the same line, so its value is not compared")
            for m in SYNC_RE.finditer(line):
                where = f"{rel_doc}:{lineno}"
                src = ROOT / m.group("path")
                if not _is_own(src):
                    problems.append(f"{where}: sync target is outside of the repository → {m.group('path')}")
                    continue
                if not src.is_file():
                    problems.append(f"{where}: sync target file not found → {m.group('path')}")
                    continue
                symbols = rust_symbols(src.read_text(encoding="utf-8"))
                symbol = m.group("symbol")
                if symbol not in symbols:
                    problems.append(f"{where}: missing symbol `{m.group('path')}::{symbol}` (renamed or deleted?)")
                    continue
                if m.group("value") is None:
                    continue
                code_value = literal_text(symbols[symbol] or "")
                is_text = (symbols[symbol] or "").startswith('"')
                shown = m.group("value").strip().strip("`").strip()
                if code_value is None:
                    problems.append(f"{where}: `{symbol}` is not a literal constant, so its value cannot be compared")
                elif shown != code_value and (is_text or shown.replace(",", "").replace("_", "") != code_value):
                    problems.append(f"{where}: value mismatch — doc `{shown}` ≠ code `{symbol} = {code_value}`")
    return problems


def verify_links(doc_paths: Iterable[Path]) -> list[str]:
    problems: list[str] = []
    for doc in doc_paths:
        text = re.sub(r"```.*?```", "", doc.read_text(encoding="utf-8"), flags=re.DOTALL)
        for m in LINK_RE.finditer(text):
            target = m.group("target")
            if re.match(r"^[a-z]+:", target) or target.startswith("#"):
                continue
            path_part = target.split("#", 1)[0]
            if path_part and not (doc.parent / path_part).resolve().exists():
                problems.append(f"{doc.relative_to(ROOT).as_posix()}: broken link → {target}")
    return problems


def all_docs() -> list[Path]:
    """Docs git knows or would add. Walking the folders would also find other worktrees in .claude/worktrees."""
    roots = ("docs", "AGENTS.md", "CLAUDE.md", "README.md", "README.ko.md", "CONTRIBUTING.md", "CONTRIBUTING.ko.md", ".claude")
    listed = _git("ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", *roots)
    return [p for name in sorted(set(listed.split("\0"))) if name.endswith(".md") and (p := ROOT / name).is_file() and _is_own(p)]


def verify(doc_map: DocMap) -> list[str]:
    problems = verify_markers(all_docs()) + verify_links(all_docs())
    for rule in doc_map.rules:
        for d in rule.docs:
            if not (ROOT / d).exists():
                problems.append(f"docs/doc-map.toml: mapped doc not found → {d}")
    return problems


# ------------------------------------------------------------------ check (part 1)


@dataclass
class Report:
    missing: dict[str, set[str]] = field(default_factory=dict)  # doc -> code files
    unmapped: list[str] = field(default_factory=list)
    stale: list[str] = field(default_factory=list)
    committed: bool = False  # `ack` is only for what is not committed yet

    @property
    def ok(self) -> bool:
        return not (self.missing or self.unmapped or self.stale)

    def render(self) -> str:
        lines: list[str] = []
        if self.missing:
            lines.append("Related docs were not updated:")
            for doc, codes in sorted(self.missing.items()):
                lines.append(f"  - {doc}  ← {', '.join(sorted(codes))}")
            lines.append(
                "  → These changes are committed. Commit the doc, or a `Docs-Ack: <doc>: <reason>` trailer if nothing needs to change."
                if self.committed
                else "  → Update the docs to match the code, or if nothing really needs to change, "
                '`python3 scripts/agentic/doc_sync.py ack <doc> --reason "…"` (in a commit, a `Docs-Ack:` trailer).'
            )
        if self.unmapped:
            lines.append("Files with no mapping in docs/doc-map.toml (add a mapping to the doc that describes them):")
            lines.extend(f"  - {p}" for p in self.unmapped)
        if self.stale:
            lines.append("Doc-code mismatch:")
            lines.extend(f"  - {p}" for p in self.stale)
        return "\n".join(lines)


def build_report(changed: list[str], doc_map: DocMap, acks: dict[str, str], ack_fps: dict[str, str], updated: set[str] | None = None) -> Report:
    report = Report()
    updated = set(changed) if updated is None else updated
    by_doc: dict[str, set[str]] = {}
    for path in changed:
        if not doc_map.is_watched(path):
            continue
        docs = doc_map.docs_for(path)
        if not docs:
            report.unmapped.append(path)
        for d in docs:
            by_doc.setdefault(d, set()).add(path)
    for doc, codes in by_doc.items():
        if any(is_part(path, doc) for path in updated):
            continue
        if doc in acks and (doc not in ack_fps or ack_fps[doc] == _fingerprint(codes)):
            continue
        report.missing[doc] = codes
    report.stale = verify(doc_map)
    return report


def working_report(doc_map: DocMap | None = None) -> Report:
    doc_map = doc_map or load_map()
    stored = load_acks()
    acks = {d: v["reason"] for d, v in stored.items()}
    fps = {d: v["fingerprint"] for d, v in stored.items()}
    return build_report(working_changes(), doc_map, acks, fps)


def range_report(commits: str, doc_map: DocMap) -> Report:
    """A doc has to be updated together with the code or later. An earlier edit was about something else."""
    changed = set(range_changes(commits))
    docs = {path for path in changed if any(is_part(path, doc) for rule in doc_map.rules for doc in rule.docs)}
    return build_report(sorted(changed), doc_map, range_acks(commits, doc_map, docs), {}, updated=set())


def branch_report(base: str) -> Report:
    """What the commits since `base` left undone. A doc that is being edited now is on its way."""
    doc_map, commits = load_map(), f"{base}..HEAD"
    report = range_report(commits, doc_map)
    report.committed = True
    edited = working_changes()
    for doc in list(report.missing):
        if any(is_part(path, doc) for path in edited):
            del report.missing[doc]
    return report


# ------------------------------------------------------------------ CLI


def cmd_ack(doc: str, reason: str) -> int:
    if not reason.strip():
        print("--reason must not be empty", file=sys.stderr)
        return 2
    doc_map = load_map()
    codes = {p for p in working_changes() if doc in doc_map.docs_for(p)}
    if not codes:
        print(f"No changed code is mapped to {doc} — nothing to ack", file=sys.stderr)
        return 2
    ack = {
        "reason": reason.strip(),
        "fingerprint": _fingerprint(codes),
        "at": datetime.now(UTC).isoformat(timespec="seconds"),
        "files": ", ".join(sorted(codes)),
    }
    store = _acks_file()
    with store.with_name(f"{store.name}.lock").open("w") as lock:  # another session may ack another doc right now
        fcntl.flock(lock, fcntl.LOCK_EX)
        fresh = store.with_name(f"{store.name}.new")
        fresh.write_text(json.dumps(load_acks() | {doc: ack}, indent=2), encoding="utf-8")
        fresh.replace(store)
    print(f"Recorded ack: {doc} ({len(codes)} files). It becomes invalid if that code changes again.")
    return 0


def main(argv: list[str]) -> int:
    if not argv:
        print(__doc__)
        return 2
    cmd, rest = argv[0], argv[1:]
    doc_map = load_map()

    if cmd == "related":
        for p in rest:
            docs = sorted(doc_map.docs_for(p))
            print(f"{p}: {', '.join(docs) if docs else '(no mapping)'}")
        return 0

    if cmd == "verify":
        problems = verify(doc_map)
        print("\n".join(problems) if problems else "Doc-code markers and links OK")
        return 1 if problems else 0

    if cmd == "ack":
        if len(rest) < 3 or rest[1] != "--reason":
            print('usage: doc_sync.py ack <doc> --reason "<reason>"', file=sys.stderr)
            return 2
        return cmd_ack(rest[0], rest[2])

    if cmd in {"check", "status"}:
        if cmd == "status" or "--working" in rest:
            report = working_report(doc_map)
        elif "--staged" in rest:
            msg = ""
            if "--commit-msg" in rest:
                msg = _git("interpret-trailers", "--parse", str(Path(rest[rest.index("--commit-msg") + 1]).resolve()))
            acks = trailer_acks(msg)
            if (ROOT / _git("rev-parse", "--git-path", "MERGE_HEAD").strip()).exists():
                acks = incoming_acks(doc_map) | acks
            report = build_report(staged_changes(), doc_map, acks, {})
        elif "--range" in rest:
            rng = rest[rest.index("--range") + 1]
            report = range_report(rng, doc_map)
        else:
            print("check requires one of --working | --staged | --range", file=sys.stderr)
            return 2
        if report.ok:
            print("Doc sync OK")
            return 0
        print(report.render())
        return 0 if cmd == "status" else 1

    print(f"Unknown command: {cmd}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.stdout.reconfigure(errors="backslashreplace")  # the name of a file can be any bytes
    try:
        sys.exit(main(sys.argv[1:]))
    except GitError as exc:
        sys.exit(str(exc))
