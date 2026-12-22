#!/usr/bin/env python3
"""PreToolUse guard — block only what cannot be undone after it runs.

1. Reading or writing secret files and agent credentials
2. Editing generated files or the Orca reference copy directly
3. Editing the user's real agent and Ghostty settings (killerwhale handles these files, so they are easy to overwrite
   during development)
4. Bypassing verification, destructive git, killing terminal or agent processes the user is using
"""

from __future__ import annotations

import os
import re
import shlex
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _hookio import OWN_ROOT, allow, deny, extract_command, is_read, is_separate, read_payload, targets, tool_input, tool_name

_CREDENTIAL = r"\.(?:codex|grok)/auth\.json|\.pi/agent/auth\.json|\.claude/\.credentials\.json"
_ENV = r"\.env(?:\.(?!example\b)[\w.-]+)?"
_KEY = r"[^/\s\"']*\.(?:pem|p8|p12)|id_(?:rsa|ed25519|ecdsa)(?!\.pub)[^/\s\"']*"
SECRET_PATH_RE = re.compile(
    rf"^secrets/.*|(?:^|/)(?:{_ENV}|{_KEY}|{_CREDENTIAL})$", re.IGNORECASE
)
GENERATED_RE = re.compile(
    r"^(?:\.codex/agents/[^/]+\.toml|\.agents/(?:skills|rules)/.*|"
    r"\.pi/(?:settings\.json|prompts/[^/]+\.md|extensions/workflow\.ts))$",
    re.IGNORECASE,  # the default macOS file system is case-insensitive
)
UPSTREAM_RE = re.compile(r"(?:^|/)\.upstream/orca/", re.IGNORECASE)
USER_CONFIG_RE = re.compile(
    r"/(?:\.claude/settings(?:\.local)?\.json|\.claude\.json|\.codex/(?:config\.toml|hooks\.json)|"
    r"\.grok/(?:config\.toml|hooks/.*)|\.pi/agent/(?:settings\.json|extensions/.*)|\.orca/.*|"
    r"\.config/ghostty/.*|Library/Application Support/com\.mitchellh\.ghostty/.*|\.ssh/.*|\.gitconfig)$",
    re.IGNORECASE,
)
CREDENTIAL_DIR_RE = re.compile(r"/\.(?:codex|grok|ssh|pi/agent|claude)$", re.IGNORECASE)
_USER_CONFIG = (
    r"(?:~|\$HOME|\$\{HOME\}|/(?:Users|home)/[^/\s]+)/(?:\.claude\b|\.claude\.json|\.codex\b|\.grok\b|\.pi\b|\.orca\b|"
    r"\.config/ghostty\b|\.gitconfig\b|\.ssh\b|Library/Application\\? Support/com\.mitchellh\.ghostty\b)"
)
_ARG = r"(?:\"[^\"]*\"|'[^']*'|(?:\\.|[^\s;&|\\])+)"
# skip global options between git and the subcommand (-C path, -c key=value, --work-tree path, etc.)
_OPTIONS = rf"(?:(?:(?:-[Cc]|--(?:git-dir|work-tree|namespace|exec-path|config-env))\s+{_ARG}|-[\w-]+(?:={_ARG})?)\s+)*"
_GIT = rf"\bgit\s+{_OPTIONS}"
_SEG = r"[^;&|\n]*"  # options count only within the same command segment
_LOSES_WORK = "Uncommitted work would be lost — check what would be deleted and ask the user"
_REAL_SETTINGS = "These are the user's real settings. Develop and test with a temporary HOME"
_TEMPORARY_REPO_RE = re.compile(
    rf"\bgit\s+-C\s+(?=[\"']?(?:/private)?/(?:tmp/(?:tmp|claude|codex|killerwhale)|var/folders/))(?P<dir>\"[^\"]*\"|'[^']*'|(?:\\.|[^\s;&|\\\"'])+)(?=\s){_SEG}"
)
_HOME_REPLACED_RE = re.compile(r"(?:^|[;&|\n]\s*|\bexport\s+)HOME=[^\s;&|]+[ \t]*(?:$|[;&\n])")
_HOME_RE = re.compile(r"(?:~|\$HOME|\$\{HOME\})/")
_REVIEW_WRITES_RE = re.compile(rf"\bgit\b{_SEG}\s--out")
COMMANDS: tuple[tuple[re.Pattern[str], str], ...] = (
    (
        re.compile(
            rf"\bgit\b{_SEG}\s--no-verify\b|{_GIT}commit\b{_SEG}\s-[a-zA-Z]*n[a-zA-Z]*\b|\b(?i:core\.hooksPath)\s*=|"
            rf"{_GIT}config\b(?!{_SEG}\s(?:--)?get\b)(?:{_SEG}\b(?i:core\.hooksPath)[ \t]+[^\s;&|]|{_SEG}\s(?:--)?unset(?:-all)?\s{_SEG}\b(?i:core\.hooksPath)\b)|\bSKIP=\S+\s+{_SEG}\bgit\b|\bpre-commit\s+uninstall\b"
        ),
        "Bypassing git hooks is forbidden — fix what the hook blocked",
    ),
    (re.compile(rf"{_GIT}push\b{_SEG}\s(?:--force\b|--force-with-lease\b|--delete\b|--mirror\b|--prune\b|-[a-zA-Z]*[df]\b|[+:]\S)"), "Rewriting or deleting remote branches is forbidden"),
    (
        re.compile(
            rf"{_GIT}worktree\s+remove\b{_SEG}\s(?:--force\b|-f\b)|{_GIT}clean\b(?!{_SEG}\s(?:--dry-run\b|-[a-zA-Z]*n)){_SEG}\s(?:--force\b|-[a-zA-Z]*f)|"
            rf"{_GIT}reset\b{_SEG}\s--(?:hard|merge)\b|{_GIT}(?:checkout|switch)\b{_SEG}\s(?:--force\b|--discard-changes\b|-f\b)|"
            rf"{_GIT}checkout\b{_SEG}\s(?:--|\.)(?:\s|$)|{_GIT}restore\b(?!(?={_SEG}\s(?:--staged|-S)\b)(?!{_SEG}\s(?:--worktree|-\w*W))){_SEG}|"
            rf"{_GIT}checkout\b(?!{_SEG}\s-(?:b|B|t|-orphan|-track)\b)(?:[ \t]+-\S+)*[ \t]+(?!\"[$`])[^\s;&|<>$`#-][^\s;&|<>]*[ \t]+(?:--[ \t]+)?[^\s;&|<>\d#-]|"  # a branch and a file
            rf"{_GIT}checkout\b{_SEG}\s--pathspec-from-file\b|{_GIT}rm\b(?!{_SEG}\s--cached\b){_SEG}\s(?:--force\b|-[a-zA-Z]*f)|"
            rf"{_GIT}update-ref\b{_SEG}(?:\s-d\b|\s--stdin\b|[\s\"']refs/heads/)|"
            rf"{_GIT}stash\s+(?:drop|clear)\b|"
            rf"{_GIT}read-tree\b(?={_SEG}\s--reset\b){_SEG}\s-u\b|{_GIT}checkout-index\b{_SEG}\s(?:--force\b|-[a-zA-Z]*f)|"
            rf"{_GIT}branch\b{_SEG}\s(?:-[a-zA-Z]*[DMCf]|--force\b)|"
            rf"{_GIT}switch\b{_SEG}\s(?:-[a-zA-Z]*C|--force-create\b)|{_GIT}(?:checkout|worktree\s+add)\b{_SEG}\s-[a-zA-Z]*B"  # moves a branch
        ),
        _LOSES_WORK,
    ),
    (re.compile(rf"{_GIT}config\b(?!{_SEG}\s(?:--get(?:-\w+)?|--list|-l|get|list)\b){_SEG}\s--(?:global|system)\b"), "Changing the user's global git config is forbidden"),
    (
        re.compile(rf"\b(?:pkill|killall)\b{_SEG}\b(?:ghostty|orca|orcad|claude|codex|grok|pi|tmux|zsh)\b", re.IGNORECASE),
        "Killing processes by name also kills the user's terminals and agents — terminate only PIDs you started",
    ),
    (re.compile(r"\btmux\s+kill-server\b"), "All of the user's tmux sessions would be lost"),
    (re.compile(r"\bcargo\s+publish\b(?![^;&|\n]*--dry-run)"), "Publishing to crates.io cannot be undone — a person does it"),
    (
        re.compile(
            rf"\b(?:(?:cat|less|more|head|tail|bat|strings|xxd|base64|cp|scp|rsync)\b|"
            rf"(?:jq|sed|awk|[ef]?grep|rg)\b(?:\s+-\S+)*\s+(?!-){_ARG}){_SEG}"  # their first argument is a pattern, not a file
            rf"(?:\s|/|@|[\"'])(?:{_ENV}|{_KEY}|{_CREDENTIAL}|(?<=\s)secrets/\S+)(?=[\s\"'`)]|$)",
            re.IGNORECASE,
        ),
        "Printing or copying secret file contents is forbidden",
    ),
    (
        re.compile(rf">\s*[\"']?{_USER_CONFIG}|\b(?:rm|mv|tee|truncate|sed\s+-i\S*)\s{_SEG}[\"']?{_USER_CONFIG}|\b(?:cp|ln)\s{_SEG}\s[\"']?{_USER_CONFIG}\S*\s*(?:$|[;&|])"),
        _REAL_SETTINGS,
    ),
)


_CHECKOUT_ONE_RE = re.compile(
    rf"\bgit\s+(?P<options>{_OPTIONS})checkout(?:[ \t]+(?:-[qfm]\b|--(?:quiet|force|merge|progress|no-progress)\b))*[ \t]+(?P<name>'[^']*'|\"[^\"]*\"|[^\s;&|<>()$`#-][^\s;&|<>()]*)[ \t]*(?=$|[;&|\n<>#)]|\d[<>])"
)
_CD_RE = re.compile(rf"(?:^|[;&|(\n])\s*(?:cd|pushd)\s+(?:--\s+)?(?P<dir>{_ARG})")


def _words(text: str) -> list[str] | None:
    """None when only the shell knows what it says."""
    if re.search(r"[$`]", text):
        return None
    try:
        return [os.path.expanduser(word) for word in shlex.split(text)]
    except ValueError:
        return None


def _is_branch(name: str, cwd: Path, where: list[str]) -> bool:
    cmd = ["git", *where, "rev-parse", "-q", "--verify", f"refs/heads/{name}"]
    return subprocess.run(cmd, cwd=cwd, capture_output=True, check=False).returncode == 0


# `*?[` and a leading `:` never occur in a branch name. `{a,b}` becomes several words
_PATHSPEC_RE = re.compile(r"^:|[*?\[]|\{[^}]*,")


def _checks_out_a_file(command: str, cwd: Path) -> bool:
    """`git checkout name` switches the branch or, when there is none of that name, throws away the edits of a file."""
    for match in _CHECKOUT_ONE_RE.finditer(command):
        name = match["name"].strip("\"'")
        if _PATHSPEC_RE.search(re.sub(r"\$\{[^}]*\}|\$\([^)]*\)|`[^`]*`", "", name)):
            return True
        places = [cwd]  # a `cd` may have failed or ended with its subshell, so every folder counts
        for moved in _CD_RE.finditer(command, 0, match.start()):
            if (words := _words(moved["dir"])) and (places[-1] / words[0]).is_dir():
                places.append(places[-1] / words[0])
        words = _words(match["options"])
        if words is None:  # some other folder. All worktrees share their branches
            if not _is_branch(name, cwd, []):
                return True
            continue
        if words and words[-1] in ("-C", "--git-dir", "--work-tree"):
            continue  # git takes `checkout` for the folder, and reports an error
        folder, where = Path(), []
        for index, word in enumerate(words):
            option, _, value = word.partition("=")
            if word in ("-C", "--git-dir", "--work-tree"):
                option, value = word, words[index + 1]
            if option == "-C":
                folder /= value
            if option in ("-C", "--git-dir", "--work-tree"):
                where += [option, value] if option == "-C" else [f"{option}={value}"]
        for place in places:
            if (place / folder / name).exists() and not _is_branch(name, place, where):
                return True
    return False


_WIPES = "This deletes a whole folder of work: the one the shell is in, a work tree or .git of this repository, or home. Name what to delete inside of it"
_RUNS_ANOTHER = {"sudo", "env", "command", "exec", "nice", "nohup", "time", "xargs", "builtin", "then", "do", "else", "if", "while", "until", "!", "{"}
_FIND_SELECTS_ALL = {"-mindepth", "-maxdepth", "-depth", "-xdev", "-mount", "-print", "-print0", "-delete"}
_EVERYTHING = {"*", "**", ".*", ".[!.]*", "{*,.*}", "{.*,*}", "{,.}*"}


def _commands_in(text: str) -> list[list[str]]:
    """The words of every simple command, also of those in `$(…)`, `sh -c`, and `eval`."""
    lexer = shlex.shlex(text, posix=True, punctuation_chars=";&|()<>\n")
    lexer.whitespace, lexer.whitespace_split, lexer.commenters = " \t\r", True, ""
    try:
        words = list(lexer)
    except ValueError:  # quotes that do not match. The shell may still run the lines before them
        words = re.sub(r"([;&|()<>\n])", r" \1 ", text).replace("\n", ";").split()
    found: list[list[str]] = [[]]
    for word in words:
        if not word.strip(";&|()<>\n"):
            found.append([])
            continue
        found[-1].append(word)
        if "$(" in word and word != text:
            found[:0] = _commands_in(word[word.index("$(") + 1 :])
    for command in list(found):
        while command and (command[0] in _RUNS_ANOTHER or re.match(r"\w+=|-", command[0])):
            del command[0]
        program = os.path.basename(command[0]) if command else ""
        script = next((i for i, word in enumerate(command) if re.fullmatch(r"-\w*c", word)), None)
        if program == "eval":
            found += _commands_in(" ".join(command[1:]))
        elif program in ("sh", "bash", "zsh", "dash", "fish") and script is not None:
            found += _commands_in(" ".join(command[script + 1 : script + 2]))
    return [command for command in found if command]


_MATCHES_ALL = {"*", "**", ".*", "./*", "*/*"}


def _named_by_find(words: list[str]) -> list[str]:
    """Where `find` begins, when it then takes everything there. `words` ends before what it does with it."""
    while words and words[0] in ("-H", "-L", "-P", "-E", "-X"):
        words = words[1:]
    first = next((i for i, word in enumerate(words) if word.startswith(("-", "!"))), len(words))
    for test, value in zip(words[first:], [*words[first + 1 :], ""]):
        is_all = value in _MATCHES_ALL if re.fullmatch(r"-i?(?:name|path|regex)", test) else value == "f" if test == "-type" else test in _FIND_SELECTS_ALL
        if test.startswith(("-", "!")) and not is_all:
            return []
    return words[:first] or ["."]


def _deleted_by(commands: list[list[str]], at: int) -> list[str]:
    """What a command deletes with everything inside."""
    program, words = os.path.basename(commands[at][0]), commands[at][1:]
    if program == "rm":
        options = [word for word in words if word.startswith("-")]
        if not any(re.match(r"-\w*[rR]|--r", option) for option in options):
            return []
        named = [word for word in words if not word.startswith("-")]
        # the names come from another command: `rm -rf $(ls)` or `ls | xargs rm -rf`
        other = at + 1 if "$" in named else at - 1 if not named else len(commands)
        return named + (_listed_by(commands[other]) if 0 <= other < len(commands) else [])
    if program != "find":
        return []
    acts = next((i for i, word in enumerate(words) if word in ("-exec", "-execdir")), len(words))
    deletes = "-delete" in words[:acts] or any(os.path.basename(word) == "rm" for word in words[acts + 1 : acts + 2])
    return _named_by_find(words[:acts]) if deletes else []


def _listed_by(command: list[str]) -> list[str]:
    """Folders of which a command names everything."""
    program, words = os.path.basename(command[0]), command[1:]
    if program == "find":
        return _named_by_find(words)
    return ([word for word in words if not word.startswith("-")] or ["."]) if program == "ls" else []


def _trees() -> list[Path]:
    """Work trees of this repository, and where it keeps its commits."""
    common = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"], cwd=OWN_ROOT, capture_output=True, check=False)
    listed = subprocess.run(["git", "worktree", "list", "--porcelain", "-z"], cwd=OWN_ROOT, capture_output=True, check=False)
    roots = [Path(os.fsdecode(line[9:])) for line in listed.stdout.split(b"\0") if line.startswith(b"worktree ")]
    kept = [Path(os.fsdecode(common.stdout.removesuffix(b"\n")))] if common.returncode == 0 else []
    return [*kept, *(place for root in [OWN_ROOT, *roots] for place in (root, root / ".git"))]


def _wipes(command: str, cwd: Path) -> bool:
    """Would it delete a whole folder of work? What only the shell knows, such as the value of `$x`, is let through."""
    text = re.sub(r"`([^`]*)`", r"$(\1)", command)
    text = re.sub(r"\$\(\s*pwd(?:\s+-\w)?\s*\)|\$\{PWD\}|\$PWD\b", ".", text)
    text = re.sub(r"\$\(\s*git\s+rev-parse\s+--show-toplevel\s*\)", lambda _: shlex.quote(str(OWN_ROOT)).strip("'"), text)
    text = re.sub(r"\$HOME\b|\$\{HOME\}", lambda _: str(Path.home()), text)
    commands = _commands_in(text)
    deleted = [os.path.expanduser(target) for at in range(len(commands)) for target in _deleted_by(commands, at)]
    if not deleted:
        return False
    place: Path | None = cwd  # None when only the shell knows
    for one in commands:
        if one[0] in ("cd", "pushd") and len(one) > 1:
            place = place / os.path.expanduser(one[-1]) if place and "$" not in one[-1] else None
    precious = [kept.resolve() for kept in (Path.home(), *_trees()) if kept.exists()]
    around = [folder for kept in precious for folder in (kept, *kept.parents)]
    for target in deleted:
        folder, _, last = target.rstrip("/").rpartition("/")
        if last in _EVERYTHING:
            target = (folder or ("/" if target.startswith("/") else "."))
        if re.fullmatch(r"(?:\.{1,2}/*)+", target):
            return True
        if "$" in target or not (place or os.path.isabs(target)):
            continue
        path = (place or Path()) / target
        try:
            if any(os.path.samefile(path, folder) for folder in around):
                return True
        except (OSError, ValueError):  # it is not there, or belongs to somebody else
            continue
    return False


def _unless_ours(match: re.Match[str]) -> str:
    """A worktree of this repository in a temporary folder still shares its branches and stash."""
    if re.search(r"[$`]|\\[\"']$", match["dir"]):  # cannot tell which folder that is
        return match.group()
    folder = Path(shlex.split(match["dir"])[0])
    return "" if not folder.is_dir() or is_separate(folder) else match.group()


def main() -> None:
    payload = read_payload()
    write = not is_read(payload)
    for root, target in targets(payload):
        path = target.as_posix()
        if SECRET_PATH_RE.search(path):
            deny(f"Blocked access to a secret file: {path}")
        if write and GENERATED_RE.match(path):
            deny(f"{path} is a generated file. Edit the source in .claude/ or scripts/agentic/ and run sync_agent_assets.py.")
        if write and UPSTREAM_RE.search(path):
            deny(f"{path} is the pinned Orca reference copy. Do not edit it; implement in crates/.")
        if write and root is None and target.is_relative_to(Path.home().resolve()) and USER_CONFIG_RE.search(path):
            deny(f"This is the user's real settings file: {path}. Develop and test with a temporary HOME, and if needed ask the user to change it.")
        if not write and root is None and CREDENTIAL_DIR_RE.search(path):
            deny(f"{path} holds credentials. Name the file you need instead of searching the folder.")
    # folder searches leave .env to .gitignore. A glob that targets it gets around that rule
    pattern_glob = tool_input(payload).get("pattern" if tool_name(payload).lower() == "glob" else "glob")
    if isinstance(pattern_glob, str) and SECRET_PATH_RE.search(pattern_glob.rstrip(".*")):
        deny(f"Blocked a search for secret files: {pattern_glob}")
    command = extract_command(payload)
    cwd = Path(str(payload.get("cwd") or "."))
    cwd = cwd if cwd.is_dir() else Path(".")
    if os.environ.get("KILLERWHALE_REVIEW") == "1" and _REVIEW_WRITES_RE.search(command):
        deny("Reviewers do not write files")
    for pattern, reason in COMMANDS:
        text = command
        if reason == _LOSES_WORK:
            text = _TEMPORARY_REPO_RE.sub(_unless_ours, text)
        elif reason == _REAL_SETTINGS and _HOME_REPLACED_RE.search(text):
            text = _HOME_RE.sub("/temporary/", text)
        if pattern.search(text):
            deny(f"Blocked command: {reason}")
        if reason == _LOSES_WORK and _checks_out_a_file(text, cwd):
            deny(f"Blocked command: this may restore a file and not switch a branch (`git switch` never does). {reason}")
    if _wipes(command, cwd):
        deny(f"Blocked command: {_WIPES}")
    allow()


if __name__ == "__main__":
    main()
