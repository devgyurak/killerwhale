"""Hook I/O shared by Claude Code, Codex, Grok, and Pi.

The four tools' payload and output schemas are nearly the same. The differences (keys that hold paths, apply_patch bodies,
Grok's camelCase) are absorbed here so there is only one set of hook scripts. Standard library only (Python 3.11+).
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any, NoReturn

OWN_ROOT = Path(__file__).resolve().parents[2]
_HANDED_OVER = "KILLERWHALE_HOOK_HANDED_OVER"  # in the environment, so it also passes through older versions of the hooks
READ_TOOLS = {"read", "read_file", "glob", "grep", "find", "ls", "list_dir"}
SHELL_TOOLS = {"bash", "shell", "exec_command", "local_shell", "run_terminal_command"}
_PATH_KEYS = ("file_path", "path", "notebook_path", "target_file")
_PATCH_RE = re.compile(r"^\*\*\* (?:(?:Add|Update|Delete) File|Move to): (.+)$", re.MULTILINE)

_HEREDOC_RE = re.compile(
    r"^(?P<head>[^\n]*<<-?\s*(?P<q>[\"']?)(?P<tag>\w+)(?P=q)[^\n]*\n).*?^\t*(?P=tag)$", re.MULTILINE | re.DOTALL
)
# text of a commit message, unless it runs a command of its own
_MESSAGE_RE = re.compile(r"""(\s(?:-[a-zA-Z]*m|--message)(?:\s+|=))(?:"(?:[^"\\`$]|\\.|\$(?!\())*"|'[^']*')""")
# a quoted text with spaces after these is something to look for or to post, not a command
_TEXT_ARGUMENT_RE = re.compile(r"""\b(?:grep|rg|gh)\b(?:"(?:[^"\\`$]|\\.|\$(?!\())*"|'[^']*'|[^;&|\n"'])*""")
_QUOTED_TEXT_RE = re.compile(r""""(?:[^"\\`$]|\\.|\$(?!\())*\s(?:[^"\\`$]|\\.|\$(?!\())*"|'[^']*\s[^']*'""")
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
    """Root of the work tree that contains cwd.

    CLAUDE_PROJECT_DIR is the folder the agent was started in and may not be the root, so it is not used. In another
    repository (.upstream/orca, a temporary repository), the repository containing this script is used.
    """
    cwd = payload.get("cwd")
    return (_own_tree(Path(cwd)) if isinstance(cwd, str) and Path(cwd).is_dir() else None) or OWN_ROOT


def handed_over() -> bool:
    """Was this hook started by the hook of another worktree? It then hands nothing on, or two versions could go on forever."""
    return _HANDED_OVER in os.environ


def run_twin(root: Path, payload: dict[str, Any]) -> dict[str, Any]:
    """Run the same hook in another worktree of this repository, with that branch's rules, and return its output.

    Hooks are invoked from the work tree where the session started, so without this the other worktree goes unchecked.
    """
    twin = root / "scripts/agent-hooks" / Path(sys.argv[0]).name
    if not twin.is_file():  # branch from before the hooks. Say so instead of reporting a pass
        return {"systemMessage": f"Could not check with {twin.name}: {root} does not have this repository's hooks."}
    if handed_over():
        return {"systemMessage": f"Not checked: the hooks of {OWN_ROOT} and {root} disagree about which of them is responsible."}
    env = os.environ | {_HANDED_OVER: "1"}
    out = subprocess.run([sys.executable, str(twin)], input=json.dumps(payload), capture_output=True, text=True, check=False, env=env)
    try:
        result = json.loads(out.stdout or "{}")
    except json.JSONDecodeError:
        result = None
    if out.returncode or not isinstance(result, dict):
        return {"decision": "block", "reason": f"{twin} failed (exit {out.returncode}): {out.stderr[-1000:]}"}
    return result


def tool_name(payload: dict[str, Any]) -> str:
    return str(payload.get("tool_name") or payload.get("toolName") or "")


def tool_input(payload: dict[str, Any]) -> dict[str, Any]:
    value = payload.get("tool_input") or payload.get("toolInput") or {}
    return value if isinstance(value, dict) else {"input": value}


def is_read(payload: dict[str, Any]) -> bool:
    return tool_name(payload).lower() in READ_TOOLS


def _inside(path: Path, root: Path) -> Path:
    """Path relative to the root, also when it is written in another letter case than the file system reports."""
    top = next((p for p in (path, *path.parents) if p.exists() and p.samefile(root)), root)
    return path.relative_to(top)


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
        target = (root, _inside(path, root)) if root else (None, path)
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
    text = _MESSAGE_RE.sub(r"\1MESSAGE", text.replace("\\\n", " "))  # a line continuation is one command
    return _TEXT_ARGUMENT_RE.sub(lambda m: _QUOTED_TEXT_RE.sub("TEXT", m.group()), text)


def emit(obj: dict[str, Any]) -> NoReturn:
    print(json.dumps(obj, ensure_ascii=False))
    sys.exit(0)


def allow() -> NoReturn:
    sys.exit(0)


def deny(reason: str) -> NoReturn:
    """PreToolUse: block before execution and give the model the reason."""
    emit(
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
    emit({"decision": "block", "reason": reason})


def context(event: str, message: str) -> NoReturn:
    """Add information to the model context without blocking."""
    emit({"hookSpecificOutput": {"hookEventName": event, "additionalContext": message}})


def notice(message: str) -> NoReturn:
    """Notice visible only to the user."""
    emit({"systemMessage": message})
