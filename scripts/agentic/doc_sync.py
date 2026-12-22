#!/usr/bin/env python3
"""문서-코드 동기화 검사기 (docs/agentic-workflow.md#문서-동기화).

두 가지를 막는다.

1) 함께 수정 누락 — docs/doc-map.toml 이 "이 코드가 바뀌면 이 문서를 검토하라" 를 정의한다.
   변경된 코드 파일에 매핑된 문서가 같은 변경 안에서 수정되지 않았고, 수정이 필요 없다는
   확인(ack)도 없으면 위반이다. 매핑이 없는 감시 대상 파일도 위반이다(매핑을 먼저 추가).

2) 값·이름 불일치 — 문서 안의 sync 마커를 Rust 소스와 대조한다.
     <!-- sync: crates/<크레이트>/src/limits.rs::MAX_PANES -->8<!-- /sync -->
       → const/static 리터럴 값이 문서에 보이는 값(8)과 같아야 한다.
     <!-- sync: crates/<크레이트>/src/session.rs::SessionState -->
       → 심볼(struct·enum·trait·type·fn·mod·const)이 있어야 한다 (이름 변경·삭제 감지).
   마크다운 상대 링크와 doc-map 에 적힌 문서 경로도 실제로 있어야 한다.

사용:
  doc_sync.py related <파일> ...               매핑된 문서 출력
  doc_sync.py verify                           마커·링크·doc-map 검사 (2번만)
  doc_sync.py check --working                  작업 트리 변경 기준 1번+2번 (에이전트 Stop 훅)
  doc_sync.py check --staged [--commit-msg F]  스테이징 기준 (git commit-msg 훅, 트레일러 Docs-Ack 인정)
  doc_sync.py check --range BASE..HEAD         커밋 범위 기준 (CI, 범위 안 커밋의 Docs-Ack 트레일러 인정)
  doc_sync.py ack <문서> --reason "<이유>"      지금 작업 트리 변경에 대해 '문서 수정 불필요' 를 기록
  doc_sync.py status                           현재 작업 트리 기준 남은 문서 부채 요약

Docs-Ack 트레일러 형식 (커밋 메시지 마지막 단락):
  Docs-Ack: docs/architecture.md: 내부 리팩터링, 동작 변화 없음
"""

from __future__ import annotations

import hashlib
import json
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
INLINE_CODE_MARKER_RE = re.compile(r"`[^`]*<!--[^`]*`")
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


def load_map() -> DocMap:
    data = tomllib.loads(DOC_MAP.read_text(encoding="utf-8"))
    rules = tuple(Rule(tuple(r["code"]), tuple(r["docs"]), r.get("why", "")) for r in data.get("rule", []))
    s = data.get("settings", {})
    return DocMap(tuple(s.get("watched", [])), tuple(s.get("ignored", [])), rules)


# ------------------------------------------------------------------ git


class GitError(Exception):
    """git 이 실패했다. "변경 없음" 과 구분해야 게이트가 조용히 통과하지 않는다."""


def _git(*args: str) -> str:
    out = subprocess.run(["git", "-c", "core.quotepath=off", *args], cwd=ROOT, capture_output=True, text=True, check=False)
    if out.returncode:
        raise GitError(f"git {' '.join(args[:3])} 실패 ({out.returncode}): {out.stderr.strip()[-500:]}")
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


def range_acks(rev_range: str, doc_map: DocMap) -> dict[str, str]:
    """매핑 코드를 마지막으로 바꾼 커밋이나 그 뒤의 커밋에 있는 ack 만 인정한다."""
    log = _git(
        "log", "--reverse", "--topo-order", "--no-renames", "--name-only",
        "--format=%x01%(trailers:key=Docs-Ack,unfold)%x02", rev_range,
    )  # fmt: skip
    acks: dict[str, str] = {}
    for entry in log.split("\x01")[1:]:
        trailers, _, files = entry.partition("\x02")
        for path in files.splitlines():
            for doc in doc_map.docs_for(path) if doc_map.is_watched(path) else ():
                acks.pop(doc, None)
        acks |= trailer_acks(trailers)
    return acks


# ------------------------------------------------------------------ acks


def _fingerprint(paths: Iterable[str]) -> str:
    h = hashlib.sha256()
    for p in sorted(paths):
        f = ROOT / p
        h.update(p.encode())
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


# ------------------------------------------------------------------ verify (2번)


_VIS = r"^[ \t]*(?:pub(?:\([^)]*\))?\s+)?"
_VALUE_ITEM_RE = re.compile(_VIS + r"(?:const|static(?:\s+mut)?)\s+(\w+)\s*:[^=;]+=", re.MULTILINE)
_NAMED_ITEM_RE = re.compile(
    _VIS + r"(?:(?:default|const|async|unsafe|extern(?:\s+\S+)?)\s+)*(?:struct|enum|union|trait|type|fn|mod)\s+(\w+)",
    re.MULTILINE,
)
_INT_SUFFIX_RE = re.compile(r"(?<=[0-9a-fA-F])_?(?:[iu](?:8|16|32|64|128|size)|f(?:32|64))$")


def rust_symbols(source: str) -> dict[str, str | None]:
    """이름 → const/static 이면 값 표현식, 그 밖의 항목이면 None."""
    masked = mask(source)
    table: dict[str, str | None] = {m.group(1): None for m in _NAMED_ITEM_RE.finditer(masked)}
    for m in _VALUE_ITEM_RE.finditer(masked):
        end = masked.find(";", m.end())
        table[m.group(1)] = source[m.end() : end if end >= 0 else None].strip()
    return table


def literal_text(expression: str) -> str | None:
    """Rust 리터럴을 문서 표기로 바꾼다. 리터럴이 아니면 None (Duration::from_secs(5) 등)."""
    if m := re.fullmatch(r'"((?:[^"\\]|\\.)*)"', expression):
        return m.group(1)
    if expression in {"true", "false"}:
        return expression
    number = _INT_SUFFIX_RE.sub("", expression) if not expression.startswith("0x") else expression
    number = number.replace("_", "")
    return number if re.fullmatch(r"-?(?:0x[0-9a-fA-F]+|\d+(?:\.\d+)?)", number) else None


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
                continue  # 코드 블록 안의 마커는 문법 예시다
            line = INLINE_CODE_MARKER_RE.sub("", raw_line)  # `<!-- sync: … -->` 처럼 인라인 코드로 쓴 예시 제외
            for m in SYNC_RE.finditer(line):
                where = f"{rel_doc}:{lineno}"
                src = ROOT / m.group("path")
                if not src.exists():
                    problems.append(f"{where}: sync 대상 파일 없음 → {m.group('path')}")
                    continue
                symbols = rust_symbols(src.read_text(encoding="utf-8"))
                symbol = m.group("symbol")
                if symbol not in symbols:
                    problems.append(f"{where}: `{m.group('path')}::{symbol}` 심볼 없음 (이름 변경/삭제?)")
                    continue
                if m.group("value") is None:
                    continue
                code_value = literal_text(symbols[symbol] or "")
                shown = m.group("value").strip().strip("`").strip()
                if code_value is None:
                    problems.append(f"{where}: `{symbol}` 는 리터럴 상수가 아니라 값 비교 불가")
                elif code_value != shown and code_value != shown.replace(",", "").replace("_", ""):
                    problems.append(f"{where}: 값 불일치 — 문서 `{shown}` ≠ 코드 `{symbol} = {code_value}`")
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
                problems.append(f"{doc.relative_to(ROOT).as_posix()}: 깨진 링크 → {target}")
    return problems


def all_docs() -> list[Path]:
    roots = [ROOT / "docs", ROOT / "AGENTS.md", ROOT / "CLAUDE.md", ROOT / "README.md", ROOT / ".claude"]
    out: list[Path] = []
    for r in roots:
        if r.is_file():
            out.append(r)
        elif r.is_dir():
            out.extend(sorted(r.rglob("*.md")))
    return out


def verify(doc_map: DocMap) -> list[str]:
    problems = verify_markers(all_docs()) + verify_links(all_docs())
    for rule in doc_map.rules:
        for d in rule.docs:
            if not (ROOT / d).exists():
                problems.append(f"docs/doc-map.toml: 매핑된 문서 없음 → {d}")
    return problems


# ------------------------------------------------------------------ check (1번)


@dataclass
class Report:
    missing: dict[str, set[str]] = field(default_factory=dict)  # doc -> code files
    unmapped: list[str] = field(default_factory=list)
    stale: list[str] = field(default_factory=list)

    @property
    def ok(self) -> bool:
        return not (self.missing or self.unmapped or self.stale)

    def render(self) -> str:
        lines: list[str] = []
        if self.missing:
            lines.append("관련 문서가 갱신되지 않았다:")
            for doc, codes in sorted(self.missing.items()):
                lines.append(f"  - {doc}  ← {', '.join(sorted(codes))}")
            lines.append(
                "  → 문서를 코드에 맞게 고치거나, 정말 바뀔 내용이 없으면 "
                '`python3 scripts/agentic/doc_sync.py ack <문서> --reason "…"` (커밋이면 `Docs-Ack:` 트레일러).'
            )
        if self.unmapped:
            lines.append("docs/doc-map.toml 에 매핑이 없는 파일 (어느 문서가 설명하는지 매핑을 추가):")
            lines.extend(f"  - {p}" for p in self.unmapped)
        if self.stale:
            lines.append("문서-코드 불일치:")
            lines.extend(f"  - {p}" for p in self.stale)
        return "\n".join(lines)


def build_report(changed: list[str], doc_map: DocMap, acks: dict[str, str], ack_fps: dict[str, str]) -> Report:
    report = Report()
    changed_set = set(changed)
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
        if doc in changed_set:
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


# ------------------------------------------------------------------ CLI


def cmd_ack(doc: str, reason: str) -> int:
    if not reason.strip():
        print("--reason 은 비울 수 없다", file=sys.stderr)
        return 2
    doc_map = load_map()
    codes = {p for p in working_changes() if doc in doc_map.docs_for(p)}
    if not codes:
        print(f"{doc} 에 매핑된 변경 코드가 없다 — ack 할 것이 없다", file=sys.stderr)
        return 2
    acks = load_acks()
    acks[doc] = {
        "reason": reason.strip(),
        "fingerprint": _fingerprint(codes),
        "at": datetime.now(UTC).isoformat(timespec="seconds"),
        "files": ", ".join(sorted(codes)),
    }
    _acks_file().write_text(json.dumps(acks, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"ack 기록: {doc} ({len(codes)}개 파일). 해당 코드가 다시 바뀌면 ack 는 무효가 된다.")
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
            print(f"{p}: {', '.join(docs) if docs else '(매핑 없음)'}")
        return 0

    if cmd == "verify":
        problems = verify(doc_map)
        print("\n".join(problems) if problems else "문서-코드 마커·링크 이상 없음")
        return 1 if problems else 0

    if cmd == "ack":
        if len(rest) < 3 or rest[1] != "--reason":
            print('사용: doc_sync.py ack <문서> --reason "<이유>"', file=sys.stderr)
            return 2
        return cmd_ack(rest[0], rest[2])

    if cmd in {"check", "status"}:
        if cmd == "status" or "--working" in rest:
            report = working_report(doc_map)
        elif "--staged" in rest:
            msg = ""
            if "--commit-msg" in rest:
                msg = _git("interpret-trailers", "--parse", str(Path(rest[rest.index("--commit-msg") + 1]).resolve()))
            report = build_report(staged_changes(), doc_map, trailer_acks(msg), {})
        elif "--range" in rest:
            rng = rest[rest.index("--range") + 1]
            report = build_report(range_changes(rng), doc_map, range_acks(rng, doc_map), {})
        else:
            print("check 에는 --working | --staged | --range 중 하나가 필요하다", file=sys.stderr)
            return 2
        if report.ok:
            print("문서 동기화 이상 없음")
            return 0
        print(report.render())
        return 0 if cmd == "status" else 1

    print(f"알 수 없는 명령: {cmd}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except GitError as exc:
        sys.exit(str(exc))
