#!/usr/bin/env python3
""".claude/ 정본에서 Codex·Pi 자산을 생성한다. 도구마다 규칙이 갈라지지 않게 하기 위해서다.

  정본(직접 수정)                생성물(직접 수정 금지)
  .claude/agents/<name>.md   →   .codex/agents/<name>.toml, .pi/prompts/<name>.md
  .claude/skills/**          →   .agents/skills/**        (Codex · Pi)
  .claude/rules/*.md         →   .agents/rules/*.md       (Codex · Pi)
  이 스크립트                →   .pi/settings.json, .pi/extensions/workflow.ts

Grok 은 .claude/ 의 훅·스킬·에이전트·규칙을 직접 읽으므로 생성물이 없다 (docs/agentic-workflow.md#도구별-연결).

사용: sync_agent_assets.py [--check]    --check 는 고치지 않고, 다르면 1 로 끝난다
"""

from __future__ import annotations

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
GENERATED_MARK = "생성 파일 — 정본: .claude/agents/"
PI_FILES = {
    ROOT / ".pi/settings.json": '{"enableSkillCommands": true}\n',
    ROOT / ".pi/extensions/workflow.ts": (
        "// 생성 파일 — 정본: scripts/agentic/pi-workflow.ts\n"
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
        f"# 생성 파일 — 정본: {source}\n"
        f"name = {json.dumps(meta['name'].replace('-', '_'))}\n"
        f"description = {json.dumps(meta['description'], ensure_ascii=False)}\n"
        f"model_reasoning_effort = {json.dumps(EFFORT_BY_MODEL.get(meta.get('model', ''), 'medium'))}\n"
        f"sandbox_mode = {json.dumps('workspace-write' if tools & WRITE_TOOLS else 'read-only')}\n\n"
        f'developer_instructions = """\n{escaped}\n"""\n'
    )


def _pi_prompt(source: str, meta: dict[str, str], body: str) -> str:
    description = json.dumps(meta["description"], ensure_ascii=False)
    return f"---\ndescription: {description}\n---\n\n<!-- 생성 파일 — 정본: {source} -->\n\n{body}\n\n요청 범위: $ARGUMENTS\n"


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
    """정본이 사라진 생성물. 생성 표시가 있는 파일만이다. 개인 프롬프트 · 에이전트는 건드리지 않는다."""
    found = [*(ROOT / ".codex/agents").glob("*.toml"), *(ROOT / ".pi/prompts").glob("*.md")]
    return sorted(p for p in found if p not in expected and GENERATED_MARK in p.read_text(encoding="utf-8")[:1000])


def _orphan_copies(expected: dict[Path, bytes]) -> list[Path]:
    """.agents/ 는 표시 없는 사본이라 누가 만든 파일인지 알 수 없다. 알리기만 하고 지우지 않는다."""
    found = [*(ROOT / ".agents/skills").rglob("*"), *(ROOT / ".agents/rules").rglob("*")]
    return sorted(p for p in found if p.is_file() and p not in expected and p.name != ".DS_Store")


def drift() -> list[str]:
    expected = expected_files()
    changed = [p for p, content in expected.items() if not p.is_file() or p.read_bytes() != content]
    return [_rel(p) for p in [*changed, *_stale_marked(expected), *_orphan_copies(expected)]]


def _rel(path: Path) -> str:
    return path.relative_to(ROOT).as_posix()


def _digest(content: bytes) -> str:
    return hashlib.sha256(content).hexdigest()


def _git(*args: str) -> str | None:
    out = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, check=False)
    return out.stdout if out.returncode == 0 else None


def _record_file() -> Path | None:
    """마지막으로 생성한 내용의 해시. 작업 트리마다 따로 둔다."""
    out = _git("rev-parse", "--path-format=absolute", "--git-path", "agentic/generated.json")
    return Path(out.strip()) if out else None


def _ours(path: Path, recorded: dict[str, str]) -> bool:
    """덮어쓰거나 지워도 잃을 것이 없는가. 우리가 마지막으로 쓴 내용 그대로이거나, 커밋된 내용 그대로다."""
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
            parts.append("직접 고친 내용이 있어 덮어쓰지 않은 생성물 (정본으로 옮긴 뒤 파일을 지우고 다시 실행하라):")
            parts += self.conflicts
        if self.orphans:
            parts += ["정본이 없는 파일 (필요 없으면 지우고, 필요하면 .claude/ 로 옮겨라):", *self.orphans]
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
        if path.is_file() and path.read_bytes() == content:
            continue
        if path.exists() and not (path.is_file() and _ours(path, recorded)):
            result.conflicts.append(_rel(path))
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        result.written.append(_rel(path))
    for path in _stale_marked(expected):
        if _ours(path, recorded):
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
        print("\n".join(["정본과 다른 생성물 (sync_agent_assets.py 를 실행하라):", *found]) if found else "생성물이 최신이다")
        return 1 if found else 0
    result = sync()
    print(f"생성물 {len(result.written)}개 갱신")
    if left := result.render_left():
        print(left)
    return 1 if left else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
