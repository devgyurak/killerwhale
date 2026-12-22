"""Hook I/O shared by Claude Code, Codex, Grok, and Pi.

The four tools' payload and output schemas are nearly the same. The differences (keys that hold paths, apply_patch bodies,
Grok's camelCase) are absorbed here so there is only one set of hook scripts. Standard library only (Python 3.11+).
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
# text of a commit message, unless it runs a command of its own
_MESSAGE_RE = re.compile(r"""(\s(?:-[a-zA-Z]*m|--message)(?:\s+|=))(?:"(?:[^"\\`$]|\\.|\$(?!\())*"|'[^']*')""")
_SHELL_RE = re.compile(r"\b(?:ba|z|da|k)?sh\b(?!\.)")


def read_payload() -> dict[str, Any]:
    try:
        data = json.loads(sys.stdin.read() or "{}")
    except (OSError, json.JSONDecodeError):
        return {}
    return data if isinstance(data, dict) else {}


def _git_dirs(cwd: Path) -> list[Path]:
    """[work tree root, common git directory]. Empty list if not a git repository."""
    out = subprocess.run(
        ["git", "rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir"],
        cwd=cwd,
        capture_output=True,
        text=True,
        check=False,
    )
    return [Path(line).resolve() for line in out.stdout.splitlines()] if out.returncode == 0 else []


def _own_tree(folder: Path) -> Path | None:
    """Root of the work tree of this repository that contains the folder. None for other repositories and no repository."""
    here, own = _git_dirs(folder), _git_dirs(OWN_ROOT)
    return here[0] if here and own and here[1] == own[1] else None


def _tree_of(path: Path) -> Path | None:
    """Same for a file that may not exist yet."""
    folder = next((p for p in path.parents if p.is_dir()), None)
    return _own_tree(folder) if folder else None


def repo_root(payload: dict[str, Any]) -> Path:
    """Root of the work tree being worked in: that of the edited file, otherwise that of cwd.

    CLAUDE_PROJECT_DIR is the folder the agent was started in and may not be the root, so it is not used. In another
    repository (.upstream/orca, a temporary repository), the repository containing this script is used.
    """
    for root, _ in targets(payload):
        if root:
            return root
    cwd = payload.get("cwd")
    return (_own_tree(Path(cwd)) if isinstance(cwd, str) and Path(cwd).is_dir() else None) or OWN_ROOT


def hand_over(payload: dict[str, Any]) -> Path:
    """If the work is in another worktree of this repository, hand over to that worktree's hook. Else return the root.

    Hooks are invoked from the work tree where the session started, so without this the other worktree goes unchecked.
    """
    root = repo_root(payload)
    if root == OWN_ROOT:
        return OWN_ROOT
    twin = root / "scripts/agent-hooks" / Path(sys.argv[0]).name
    if not twin.is_file():  # branch from before the hooks. Do not check the starting work tree instead and report a pass
        notice(f"Could not check with {twin.name}: {root} does not have this repository's hooks.")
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


def targets(payload: dict[str, Any]) -> list[tuple[Path | None, Path]]:
    """Target files as (work tree root, path in it). Files outside this repository are (None, absolute path)."""
    data = tool_input(payload)
    found = [v for k in _PATH_KEYS if isinstance(v := data.get(k), str) and v]
    if isinstance(resolved := payload.get("resolvedPath"), str) and resolved:
        found.append(resolved)
    if tool_name(payload) == "apply_patch":
        for text in (v for v in data.values() if isinstance(v, str)):
            found += [m.strip() for m in _PATCH_RE.findall(text)]
    cwd = payload.get("cwd")
    base = Path(cwd) if isinstance(cwd, str) and cwd else OWN_ROOT
    result: list[tuple[Path | None, Path]] = []
    for raw in found:
        path = (base / Path(raw).expanduser()).resolve()
        # a repository nested in ours (.upstream/orca) is still ours to protect
        root = _tree_of(path) or (OWN_ROOT if path.is_relative_to(OWN_ROOT) else None)
        target = (root, path.relative_to(root)) if root else (None, path)
        if target not in result:
            result.append(target)
    return result


def _without_heredoc_text(command: str) -> str:
    """Drop heredoc bodies written to files; they are not commands. Keep bodies passed to a shell (bash <<EOF)."""
    return _HEREDOC_RE.sub(lambda m: m.group() if _SHELL_RE.search(m.group("head")) else m.group("head"), command)


def extract_command(payload: dict[str, Any]) -> str:
    """Commands of shell tools only. Edit tool bodies are not commands (so forbidden-command examples in docs pass)."""
    if tool_name(payload).lower() not in SHELL_TOOLS:
        return ""
    data = tool_input(payload)
    value = data.get("command") or data.get("cmd") or ""
    text = _without_heredoc_text(" ".join(map(str, value)) if isinstance(value, list) else str(value))
    return _MESSAGE_RE.sub(r"\1MESSAGE", text.replace("\\\n", " "))  # a line continuation is one command


def _emit(obj: dict[str, Any]) -> NoReturn:
    print(json.dumps(obj, ensure_ascii=False))
    sys.exit(0)


def allow() -> NoReturn:
    sys.exit(0)


def deny(reason: str) -> NoReturn:
    """PreToolUse: block before execution and give the model the reason."""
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
    """PostToolUse/Stop: send what to fix back to the model (on Stop, prevents stopping)."""
    _emit({"decision": "block", "reason": reason})


def context(event: str, message: str) -> NoReturn:
    """Add information to the model context without blocking."""
    _emit({"hookSpecificOutput": {"hookEventName": event, "additionalContext": message}})


def notice(message: str) -> NoReturn:
    """Notice visible only to the user."""
    _emit({"systemMessage": message})
