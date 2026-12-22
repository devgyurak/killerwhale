"""Claude Code · Codex · Grok · Pi 공용 훅 I/O.

네 도구의 페이로드와 출력 스키마는 거의 같다. 다른 점(경로가 담기는 키, apply_patch 본문, Grok 의 camelCase)을 여기서
흡수해 훅 스크립트는 한 벌만 둔다. 표준 라이브러리만 쓴다 (Python 3.11+).
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any, NoReturn

OWN_ROOT = Path(__file__).resolve().parents[2]
READ_TOOLS = {"read", "read_file", "glob", "grep", "find", "ls", "list_dir"}
SHELL_TOOLS = {"bash", "shell", "exec_command", "local_shell", "run_terminal_command"}
_PATH_KEYS = ("file_path", "path", "notebook_path", "target_file")
_PATCH_RE = re.compile(r"^\*\*\* (?:(?:Add|Update|Delete) File|Move to): (.+)$", re.MULTILINE)

_HEREDOC_RE = re.compile(
    r"^(?P<head>[^\n]*<<-?\s*(?P<q>[\"']?)(?P<tag>\w+)(?P=q)[^\n]*\n).*?^\t*(?P=tag)$", re.MULTILINE | re.DOTALL
)
_SHELL_RE = re.compile(r"\b(?:ba|z|da|k)?sh\b(?!\.)")


def read_payload() -> dict[str, Any]:
    try:
        data = json.loads(sys.stdin.read() or "{}")
    except (OSError, json.JSONDecodeError):
        return {}
    return data if isinstance(data, dict) else {}


def _git_dirs(cwd: Path) -> list[Path]:
    """[작업 트리 루트, 공용 git 디렉터리]. git 저장소가 아니면 빈 목록."""
    out = subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir"],
        cwd=cwd,
        capture_output=True,
        text=True,
        check=False,
    )
    return [Path(line).resolve() for line in out.stdout.splitlines()] if out.returncode == 0 else []


def repo_root(payload: dict[str, Any]) -> Path:
    """작업 트리 루트. 하위 폴더에서 켠 에이전트도 루트를 찾고, 같은 저장소의 다른 워크트리면 그 루트를 쓴다.

    CLAUDE_PROJECT_DIR 는 에이전트를 켠 폴더라 루트가 아닐 수 있어 쓰지 않는다. cwd 가 다른 저장소(.upstream/orca,
    임시 저장소)면 이 스크립트가 있는 저장소를 쓴다.
    """
    cwd = payload.get("cwd")
    if isinstance(cwd, str) and Path(cwd).is_dir():
        here, own = _git_dirs(Path(cwd)), _git_dirs(OWN_ROOT)
        if here and own and here[1] == own[1]:
            return here[0]
    return OWN_ROOT


def hand_over(payload: dict[str, Any]) -> Path:
    """에이전트가 같은 저장소의 다른 워크트리에서 일하면 그 워크트리의 같은 훅에 넘긴다. 아니면 루트를 돌려준다.

    훅은 세션을 시작한 작업 트리에서 불리므로, 넘기지 않으면 옮겨 간 워크트리가 검사에서 빠진다.
    """
    root = repo_root(payload)
    if root == OWN_ROOT:
        return OWN_ROOT
    twin = root / "scripts/agent-hooks" / Path(sys.argv[0]).name
    if not twin.is_file():  # 훅을 도입하기 전 브랜치. 시작한 작업 트리를 대신 검사하고 통과로 보고하지 않는다
        notice(f"{root} 에는 이 저장소의 훅이 없어 {twin.name} 검사를 하지 못했다.")
    out = subprocess.run([sys.executable, str(twin)], input=json.dumps(payload), stdout=subprocess.PIPE, text=True, check=False)
    print(out.stdout, end="")
    sys.exit(out.returncode)


def tool_name(payload: dict[str, Any]) -> str:
    return str(payload.get("tool_name") or payload.get("toolName") or "")


def tool_input(payload: dict[str, Any]) -> dict[str, Any]:
    value = payload.get("tool_input") or payload.get("toolInput") or {}
    return value if isinstance(value, dict) else {"input": value}


def is_read(payload: dict[str, Any]) -> bool:
    return tool_name(payload).lower() in READ_TOOLS


def extract_paths(payload: dict[str, Any]) -> list[Path]:
    """대상 파일. 저장소 안이면 상대경로, 밖이면 절대경로."""
    root = repo_root(payload)
    data = tool_input(payload)
    found = [v for k in _PATH_KEYS if isinstance(v := data.get(k), str) and v]
    if isinstance(resolved := payload.get("resolvedPath"), str) and resolved:
        found.append(resolved)
    if tool_name(payload) == "apply_patch":
        for text in (v for v in data.values() if isinstance(v, str)):
            found += [m.strip() for m in _PATCH_RE.findall(text)]
    cwd = payload.get("cwd")
    base = Path(cwd) if isinstance(cwd, str) and cwd else root
    result: list[Path] = []
    for raw in found:
        path = (base / Path(raw).expanduser()).resolve()
        rel = path.relative_to(root) if path.is_relative_to(root) else path
        if rel not in result:
            result.append(rel)
    return result


def _without_heredoc_text(command: str) -> str:
    """파일에 쓰는 heredoc 본문은 명령이 아니므로 뺀다. 셸에 넘기는 본문(bash <<EOF)은 남긴다."""
    return _HEREDOC_RE.sub(lambda m: m.group() if _SHELL_RE.search(m.group("head")) else m.group("head"), command)


def extract_command(payload: dict[str, Any]) -> str:
    """셸 도구의 명령만. 편집 도구의 본문은 명령이 아니다 (문서에 적힌 금지 명령 예시를 막지 않기 위해)."""
    if tool_name(payload).lower() not in SHELL_TOOLS:
        return ""
    data = tool_input(payload)
    value = data.get("command") or data.get("cmd") or ""
    text = _without_heredoc_text(" ".join(map(str, value)) if isinstance(value, list) else str(value))
    return text.replace("\\\n", " ")  # 줄 이음은 한 명령이다


def _emit(obj: dict[str, Any]) -> NoReturn:
    print(json.dumps(obj, ensure_ascii=False))
    sys.exit(0)


def allow() -> NoReturn:
    sys.exit(0)


def deny(reason: str) -> NoReturn:
    """PreToolUse: 실행 전에 막고 사유를 모델에게 준다."""
    _emit(
        {
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason,
            }
        }
    )


def block(reason: str) -> NoReturn:
    """PostToolUse/Stop: 모델에게 고칠 것을 돌려보낸다 (Stop 이면 종료를 막는다)."""
    _emit({"decision": "block", "reason": reason})


def context(event: str, message: str) -> NoReturn:
    """막지 않고 모델 컨텍스트에 정보를 넣는다."""
    _emit({"hookSpecificOutput": {"hookEventName": event, "additionalContext": message}})


def notice(message: str) -> NoReturn:
    """사용자에게만 보이는 알림."""
    _emit({"systemMessage": message})
