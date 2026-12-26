"""Hook I/O shared by Claude Code, Codex, Grok, and Pi.

The four tools' payload and output schemas are nearly the same. The differences (keys that hold paths, apply_patch bodies,
Grok's camelCase) are absorbed here so there is only one set of hook scripts. Standard library only (Python 3.11+).
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shlex
import signal
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any, NoReturn
from urllib.parse import unquote, urlsplit

# These would point every git command at another repository. Set by git for the programs it starts
for _name in ("DIR", "WORK_TREE", "INDEX_FILE", "COMMON_DIR", "OBJECT_DIRECTORY", "ALTERNATE_OBJECT_DIRECTORIES", "NAMESPACE", "PREFIX"):
    os.environ.pop(f"GIT_{_name}", None)

AGENT = os.getppid()  # as early as possible: it may be gone before the first command starts


ENDING = 15  # seconds a stop gate may take to end cargo and what it started


def agent_is_gone() -> bool:
    """Process 1 takes the children of one that has ended. On macOS it is never an agent; in a container it can be."""
    return os.getppid() != AGENT or (AGENT == 1 and sys.platform == "darwin")


OWN_ROOT = Path(__file__).resolve().parents[2]
_HANDED_OVER = "KILLERWHALE_HOOK_HANDED_OVER"  # in the environment, so it also passes through older versions of the hooks
READ_TOOLS = {"read", "read_file", "glob", "grep", "find", "ls", "list_dir"}
SHELL_TOOLS = {"bash", "shell", "exec_command", "local_shell", "shell_command", "run_terminal_command", "run_terminal_cmd"}
_PATH_KEYS = ("file_path", "path", "notebook_path", "target_file")
_PATCH_RE = re.compile(r"^\*\*\* (?:(?:Add|Update|Delete) File|Move to): (.+)$", re.MULTILINE)

_HEREDOC_RE = re.compile(
    r"^(?P<head>[^\n]*<<-?\s*(?P<q>[\"']?)(?P<tag>\w+)(?P=q)[^\n]*\n).*?^\t*(?P=tag)$", re.MULTILINE | re.DOTALL
)
# text of a commit message, unless it runs a command of its own
_MESSAGE_RE = re.compile(r"""(\s(?:-[a-zA-Z]*m|--message)(?:\s+|=))(?:"(?:[^"\\`$]|\\.|\$(?!\())*"|'[^']*')""")
_WORD_RE = re.compile(r"""(?:"(?:[^"\\]|\\.)*"|'[^']*'|\\.|[^\s;&|<>()"'\\])+|[;&|()\n]|[<>]""", re.DOTALL)
_PLAIN_QUOTE_RE = re.compile(r"""(?:--\w+=)?(?:"(?:[^"\\`$]|\\.|\$(?!\())*"|'[^']*')""")
# options followed by a value of their own
_GREP_VALUE_RE = re.compile(r"-\w*[ABCDdefm]|--(?:regexp|file|context|after-context|before-context|max-count|include|exclude)")
_RG_VALUE_RE = re.compile(r"-\w*[ABCEMTdefgjmrt]|--(?:regexp|file|glob|iglob|type|type-not|context|max-count|max-depth|replace|sort)")
_SEARCHERS = {"grep": _GREP_VALUE_RE, "egrep": _GREP_VALUE_RE, "rg": _RG_VALUE_RE}
_PATTERN_RE = re.compile(r"-\w*e|--regexp")
_PATTERN_GIVEN_RE = re.compile(r"-\w*[ef]|--(?:regexp|file)(?:=.*)?", re.DOTALL)
_GH_TEXT_RE = re.compile(r"-[bnt]|--(?:body|notes|title)")
_SHELL_RE = re.compile(r"(?<![.\w])(?:ba|z|da|k|fi|c|tc)?sh\b(?!\.)")


def read_payload() -> dict[str, Any]:
    try:
        data = json.loads(sys.stdin.read() or "{}")
    except (OSError, json.JSONDecodeError):
        return {}
    return data if isinstance(data, dict) else {}


def is_dir(folder: Path) -> bool:
    """False also when it cannot be told: the name is too long, or a folder above is not for us. Older Pythons raise then."""
    try:
        return folder.is_dir()
    except OSError:
        return False


def _git_dirs(cwd: Path) -> list[Path]:
    """[work tree root, common git directory]. Empty list if not a git repository."""
    found = []
    for wanted in ("--show-toplevel", "--git-common-dir"):  # one at a time, because a folder name may contain a newline
        cmd = ["git", "rev-parse", "--path-format=absolute", wanted]
        out = subprocess.run(cmd, cwd=cwd, capture_output=True, check=False)
        if out.returncode != 0:
            return []
        found.append(Path(os.fsdecode(out.stdout.removesuffix(b"\n"))).resolve())
    return found


def own_tree(folder: Path) -> Path | None:
    """Root of the work tree of this repository that contains the folder. None for other repositories and no repository."""
    here, own = _git_dirs(folder), _git_dirs(OWN_ROOT)
    return here[0] if here and own and here[1] == own[1] else None


def is_separate(folder: Path) -> bool:
    """Is it certain that the folder has nothing to do with this repository?"""
    here, own = _git_dirs(folder), _git_dirs(OWN_ROOT)
    if here and own:
        return here[1] != own[1]
    return not any((parent / ".git").exists() for parent in [folder, *folder.parents])


def _tree_of(path: Path) -> Path | None:
    """Same for a file that may not exist yet."""
    folder = next((p for p in path.parents if is_dir(p)), None)
    return own_tree(folder) if folder else None


def repo_root(payload: dict[str, Any]) -> Path:
    """Root of the work tree that contains cwd.

    CLAUDE_PROJECT_DIR is the folder the agent was started in and may not be the root, so it is not used. In another
    repository (.upstream/orca, a temporary repository), the repository containing this script is used.
    """
    cwd = payload.get("cwd")
    return (own_tree(Path(cwd)) if isinstance(cwd, str) and is_dir(Path(cwd)) else None) or OWN_ROOT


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
    process = subprocess.Popen(
        [sys.executable, str(twin)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env
    )
    given: str | None = json.dumps(payload)
    try:
        while True:
            try:
                stdout, stderr = process.communicate(given, timeout=2)
                break
            except subprocess.TimeoutExpired:
                given = None  # a later call goes on with the first one, and takes no input
                if agent_is_gone():
                    sys.exit("the agent is gone")
    except BaseException:  # this hook was told to end. The other one has to end what it started before it is gone
        process.terminate()
        try:
            process.wait(ENDING)
        except subprocess.TimeoutExpired:
            process.kill()
        raise
    try:
        result = json.loads(stdout or "{}")
    except json.JSONDecodeError:
        result = None
    if process.returncode or not isinstance(result, dict):
        failure = f"{twin} failed (exit {process.returncode}): {stderr[-1000:]}"
        return block_a_few_times(payload, failure) if twin.name == "stop_gate.py" else {"decision": "block", "reason": failure}
    return result


def block_a_few_times(payload: dict[str, Any], failure: str) -> dict[str, Any]:
    """For a stop gate that cannot do its own counting. The agent may be able to repair it, but must not try forever."""
    session = str(payload.get("session_id") or payload.get("sessionId") or "unknown")
    dirs = _git_dirs(OWN_ROOT)
    name = hashlib.sha256(session.encode()).hexdigest()[:16]
    counter = (dirs[1] if dirs else Path(tempfile.gettempdir())) / "agentic" / f"gate-failures-{name}"
    count = int(text) if counter.is_file() and (text := counter.read_text().strip()).isdigit() else 0
    if count >= 3:  # for the rest of the session, or every turn would cost three more attempts
        return {"systemMessage": f"Stopping was allowed, but not everything is verified. {failure}"}
    try:
        counter.parent.mkdir(exist_ok=True)
        counter.write_text(str(count + 1))
    except OSError:  # it could not stop blocking, so it does not begin
        return {"systemMessage": f"Stopping was allowed, but not everything is verified. {failure}"}
    return {"decision": "block", "reason": failure}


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


def targets(payload: dict[str, Any], by_name: bool = False) -> list[tuple[Path | None, Path]]:
    """Target files as (work tree root, path in it). Files outside this repository are (None, absolute path).

    `by_name` adds what a link on the way is called: settings are often links to a folder with dotfiles.
    """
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
        if raw.startswith("file://"):
            raw = unquote(urlsplit(raw).path)
        try:
            named = Path(os.path.abspath(base / Path(raw).expanduser()))
            path = (base / Path(raw).expanduser()).resolve()
        except (RuntimeError, ValueError):  # an unknown user or a NUL: no tool can open that either
            continue
        # a repository nested in ours (.upstream/orca) is still ours to protect
        root = _tree_of(path) or (OWN_ROOT if path.is_relative_to(OWN_ROOT) else None)
        target = (root, _inside(path, root)) if root else (None, path)
        for found_target in [target, *([(None, named)] if by_name and named != path else [])]:
            if found_target not in result:
                result.append(found_target)
    return result


def _without_heredoc_text(command: str) -> str:
    """Drop heredoc bodies written to files; they are not commands. Keep bodies passed to a shell (bash <<EOF)."""
    return _HEREDOC_RE.sub(lambda m: m.group() if _SHELL_RE.search(m.group("head")) else m.group("head"), command)


def _without_text_arguments(command: str) -> str:
    """Drop what grep looks for and what gh posts; it is text, not a command. File names and redirects stay."""
    out, end = [], 0
    program = previous = ""
    pattern_seen = False
    for match in _WORD_RE.finditer(command):
        word = match.group()
        if word in ";&|()\n":
            program, previous, pattern_seen = "", "", False
            continue
        is_text = False
        if not program:
            program = "" if re.match(r"\w+=", word) else word
        elif program in _SEARCHERS and previous not in ("<", ">"):
            if _PATTERN_RE.fullmatch(previous) or word.startswith("--regexp="):
                is_text = True
            elif not word.startswith("-") and word not in "<>" and not _SEARCHERS[program].fullmatch(previous):
                is_text = not pattern_seen
            pattern_seen |= is_text or _PATTERN_GIVEN_RE.fullmatch(word) is not None
        elif program == "gh":
            is_text = _GH_TEXT_RE.fullmatch(previous or "-") is not None or _GH_TEXT_RE.match(word) is not None and "=" in word
        if is_text and _PLAIN_QUOTE_RE.fullmatch(word):
            out += [command[end : match.start()], "TEXT"]
            end = match.end()
        previous = word
    return "".join(out) + command[end:]


def full_command(payload: dict[str, Any]) -> str:
    """Commands of shell tools only. Edit tool bodies are not commands (so forbidden-command examples in docs pass)."""
    if tool_name(payload).lower() not in SHELL_TOOLS:
        return ""
    data = tool_input(payload)
    value = data.get("command") or data.get("cmd") or ""
    if not isinstance(value, list):
        return str(value)
    words = [str(word) for word in value]
    is_script = len(words) == 3 and re.fullmatch(r"(?:\S*/)?(?:ba|z|da)?sh", words[0]) and re.fullmatch(r"-\w*c", words[1])
    return words[2] if is_script else shlex.join(words)


def extract_command(payload: dict[str, Any]) -> str:
    """The command without the text it only writes or prints."""
    return without_text(full_command(payload))


def without_text(command: str) -> str:
    text = _without_heredoc_text(command)
    text = _MESSAGE_RE.sub(r"\1MESSAGE", text.replace("\\\n", " "))  # a line continuation is one command
    return _without_text_arguments(text)


def emit(obj: dict[str, Any]) -> NoReturn:
    signal.alarm(0)  # the alarm of the guard would print a second answer into this one
    text = json.dumps(obj, ensure_ascii=False)
    print(text.encode("utf-8", "backslashreplace").decode())  # the name of a file can be any bytes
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
