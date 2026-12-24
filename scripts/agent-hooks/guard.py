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
import signal
import subprocess
import sys
from pathlib import Path
from typing import NoReturn

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _hookio import OWN_ROOT, allow, deny, extract_command, full_command, is_dir, is_read, is_separate, read_payload, targets, tool_input, tool_name, without_text
from _shell import deletions, scripts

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
            rf"{_GIT}reset\b{_SEG}\s--(?:hard|merge)\b|{_GIT}(?:checkout|switch)\b{_SEG}\s(?:--force\b|--discard-changes\b|-f\b|--merge\b|--conflict\b|-m\b)|"  # a merge loses what is staged
            rf"{_GIT}checkout\b{_SEG}\s(?:--|\.|--ours|--theirs|-[2-3])(?:\s|$)|{_GIT}restore\b(?!(?={_SEG}\s(?:--staged|-S)\b)(?!{_SEG}\s(?:--worktree|-\w*W))){_SEG}|"
            rf"{_GIT}checkout\b(?!{_SEG}\s-(?:b|B|t|-orphan|-track)\b)(?:[ \t]+-\S+)*[ \t]+(?!\"[$`])[^\s;&|<>$`#-][^\s;&|<>]*[ \t]+(?:--[ \t]+)?[^\s;&|<>\d#-]|"  # a branch and a file
            rf"{_GIT}checkout\b{_SEG}\s(?:--pathspec-from-file\b|--patch\b|-[a-zA-Z]*p\b)|{_GIT}rm\b(?!{_SEG}\s--cached\b){_SEG}\s(?:--force\b|-[a-zA-Z]*f)|"
            rf"{_GIT}update-ref\b{_SEG}(?:\s-d\b|\s--stdin\b|[\s\"']refs/heads/)|"
            rf"{_GIT}update-ref(?:\s+-m\s*(?:\"[^\"]*\"|'[^']*'|\S+)|\s+--?[a-z-]+)*\s+[\"']?HEAD\b|"  # moves the branch, too
            rf"{_GIT}stash\s+(?:drop|clear)\b|"
            rf"{_GIT}read-tree\b(?={_SEG}\s--reset\b){_SEG}\s-[a-z]*u|{_GIT}checkout-index\b{_SEG}\s(?:--force\b|-[a-zA-Z]*f)|"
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
    (re.compile(rf"\bgit(?:\s+-\S+(?:\s+(?!-){_ARG})?)*?\s+-c\s*[\"']?(?i:alias)\."), "An alias hides which git command runs — write the command itself"),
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
        re.compile(rf">\|?\s*[\"']?{_USER_CONFIG}|\b(?:rm|mv|tee|truncate|sed\s+-i\S*)\s{_SEG}[\"']?{_USER_CONFIG}|\b(?:cp|ln)\s{_SEG}\s[\"']?{_USER_CONFIG}\S*\s*(?:$|[;&|])"),
        _REAL_SETTINGS,
    ),
)


_CHECKOUT_ONE_RE = re.compile(
    rf"\bgit\s+(?P<options>{_OPTIONS})checkout(?:[ \t]+(?:-[qfm]\b|--(?:quiet|force|merge|progress|no-progress)\b))*[ \t]+(?P<name>'[^']*'|\"[^\"]*\"|[^\s;&|<>()$`#-][^\s;&|<>()]*)[ \t]*(?=$|[;&|\n<>#)]|\d[<>])"
)
_SWITCH_RE = re.compile(rf"\bgit\s+(?P<options>{_OPTIONS})(?:checkout|switch)\b(?P<rest>{_SEG})")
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


def _places(command: str, end: int, cwd: Path) -> list[Path]:
    """Folders the shell may be in there. A `cd` may have failed or ended with its subshell, so every one counts."""
    places = [cwd]
    for moved in _CD_RE.finditer(command, 0, end):
        if (words := _words(moved["dir"])) and is_dir(places[-1] / words[0]):
            places.append(places[-1] / words[0])
    return places


def _where(options: list[str]) -> tuple[Path, list[str]]:
    """The folder that git is sent to, and the options that do so."""
    folder, where = Path(), []
    for index, word in enumerate(options):
        option, _, value = word.partition("=")
        if word in ("-C", "--git-dir", "--work-tree"):
            option, value = word, options[index + 1]
        if option == "-C":
            folder /= value
        if option in ("-C", "--git-dir", "--work-tree"):
            where += [option, value] if option == "-C" else [f"{option}={value}"]
    return folder, where


class Unclear(Exception):
    """git did not answer. That must not be taken for "nothing would be lost"."""


def _overwritten(command: str, cwd: Path, safe: set[tuple[str, ...]]) -> str | None:
    """An ignored file that a switch would replace. git refuses only for files it does not ignore.

    `safe` remembers what was looked at: the same text is seen in a script and around it, and in several folders."""
    command = re.sub(r"\$\{PWD\}|\$PWD\b", ".", command)
    for match in _SWITCH_RE.finditer(command):
        rest = match["rest"].split("#")[0]
        if "--no-overwrite-ignore" in rest:
            continue
        options = _words(match["options"]) or []  # all worktrees share their branches, so any folder will do
        if options and options[-1] in ("-C", "--git-dir", "--work-tree"):
            continue
        is_unknown = re.search(r"[$`]", rest) is not None  # only the shell knows the name, and it may be any branch
        words = _words(rest.split("(")[0].rstrip(")")) or []
        makes_one = any(re.match(r"-[a-zA-Z]*[bBcC]|--(?:orphan|create|force-create)\b", word) for word in words)
        git = ["git", *_where(options)[1]]
        for place in _places(command, match.start(), cwd):
            if (top := _top(git, place)) is None:  # no repository, so git switches nothing
                continue
            names = _branches(git, place) if is_unknown else ["@{-1}" if word == "-" else word for word in words if word == "-" or not word.startswith("-")]
            has_commits = _is_commit(git, place, "HEAD") if names else False
            for name in names:
                looked_at = (top, name, str(makes_one), *(option for option in git if option.startswith("--")))
                if looked_at not in safe and (file := _collision(git, place, top.removesuffix("\n"), name, makes_one, is_unknown, has_commits)) is not None:
                    return file
                safe.add(looked_at)
    return None


def _run(git: list[str], place: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run([*git, *args], cwd=place, capture_output=True, encoding="utf-8", errors="surrogateescape", check=False)


def _output(git: list[str], place: Path, *args: str) -> str:
    done = _run(git, place, *args)
    if done.returncode:
        raise Unclear(f"`git {args[0]}` failed")
    return done.stdout


def _top(git: list[str], place: Path) -> str | None:
    """None outside of every repository."""
    done = _run(git, place, "rev-parse", "--show-toplevel")
    if done.returncode == 0:
        return done.stdout
    folder, _ = _where(git[1:])
    here = (place / folder).resolve()
    if is_dir(here) and (any(word.startswith("--git-dir") for word in git) or any((above / ".git").exists() for above in (here, *here.parents))):
        raise Unclear("`git rev-parse` failed")
    return None


def _is_commit(git: list[str], place: Path, name: str) -> bool:
    code = _run(git, place, "rev-parse", "-q", "--verify", f"{name}^{{commit}}").returncode
    if code > 1 and _run(git, place, "rev-parse", "--git-dir").returncode:  # it is not the name that git dislikes
        raise Unclear("`git rev-parse` failed")
    return code == 0


def _branches(git: list[str], place: Path) -> list[str]:
    return _output(git, place, "for-each-ref", "--sort=-committerdate", "--count=30", "--format=%(refname)", "refs/heads", "refs/remotes").split()


def _in_the_way(top: str, file: str) -> str | None:
    """What git would replace to write the file: what has its name, or a file or link where it needs a folder."""
    parts = Path(file).parts
    for count in range(1, len(parts)):
        above = os.path.join(top, *parts[:count])
        if os.path.islink(above) or (os.path.lexists(above) and not os.path.isdir(above)):
            return os.path.join(*parts[:count])
    return file if os.path.lexists(os.path.join(top, file)) else None


def _collision(git: list[str], place: Path, top: str, name: str, makes_one: bool, is_listed: bool, has_commits: bool) -> str | None:
    """`makes_one`: git does not look for the name among the branches of remotes. `is_listed`: git has just named it itself."""
    refs = [name]
    if not is_listed and not _is_commit(git, place, name):  # it may be the name of the new branch, or of nothing
        # otherwise git makes it from the branch of any remote
        refs = [] if makes_one else _output(git, place, "for-each-ref", "--format=%(refname)", f"refs/remotes/**/{name}").split()
    for ref in refs:
        compare = ("diff", "--no-ext-diff", "--no-renames", "--name-only", "--diff-filter=A", "-z", "HEAD", ref, "--")
        added = _output(git, place, *(compare if has_commits else ("ls-tree", "-r", "--name-only", "--full-tree", "-z", ref)))
        there = sorted({at for file in added.split("\0") if file and (at := _in_the_way(top, file))})
        for start in range(0, len(there), 500):  # as many as fit on a command line
            # not a file that git knows by another spelling, or a folder of such files
            cmd = [*git, "-C", top, "--literal-pathspecs", "ls-files", "--others", "-z", "--", *there[start : start + 500]]
            own = subprocess.run(cmd, cwd=place, capture_output=True, encoding="utf-8", errors="surrogateescape", check=False)
            if own.returncode or own.stdout:  # what cannot be checked may be lost
                return (own.stdout or there[start]).split("\0")[0]
    return None


def _checks_out_a_file(command: str, cwd: Path) -> bool:
    """`git checkout name` switches the branch or, when there is none of that name, throws away the edits of a file."""
    for match in _CHECKOUT_ONE_RE.finditer(command):
        name = match["name"].strip("\"'")
        if _PATHSPEC_RE.search(re.sub(r"\$\{[^}]*\}|\$\([^)]*\)|`[^`]*`", "", name)):
            return True
        places = _places(command, match.start(), cwd)
        words = _words(match["options"])
        if words is None:  # some other folder. All worktrees share their branches
            if not _is_branch(name, cwd, []):
                return True
            continue
        if words and words[-1] in ("-C", "--git-dir", "--work-tree"):
            continue  # git takes `checkout` for the folder, and reports an error
        folder, where = _where(words)
        for place in places:
            if os.path.lexists(place / folder / name) and not _is_branch(name, place, where):
                return True
    return False


_OTHER_REPO_RE = re.compile(r"\bGIT_(?:DIR|COMMON_DIR|WORK_TREE)=")
_REMOVED_TREE_RE = re.compile(rf"\bgit\s+(?P<options>{_OPTIONS})worktree\s+remove\b(?P<rest>{_SEG})")


def _folders_in_use() -> list[Path] | None:
    """Folders that programs of this user are in. None when that cannot be told."""
    if Path("/proc/self/cwd").exists():
        found = []
        for process in Path("/proc").glob("[0-9]*/cwd"):
            try:
                found.append(process.readlink())
            except OSError:  # it ended, or belongs to somebody else
                continue
        return found
    try:
        cmd = ["lsof", "-w", "-a", "-d", "cwd", "-u", str(os.getuid()), "-Fn"]
        listed = subprocess.run(cmd, capture_output=True, timeout=5, check=False).stdout
    except (OSError, subprocess.TimeoutExpired):
        return None
    return [Path(os.fsdecode(line[1:])) for line in listed.split(b"\n") if line.startswith(b"n")] or None


# made again by a tool
_REBUILT_RE = re.compile(r"(?:^|/)(?:target|node_modules|\.tools|\.venv|__pycache__|\.(?:pytest|ruff|mypy)_cache|\.DS_Store|[^/]+\.pyc)(?:/|$)|^\.upstream/")


def _only_there(tree: Path) -> str | None:
    """A file that git ignores, so that it says nothing when it deletes it with the worktree."""
    cmd = ["git", "ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"]
    listed = subprocess.run(cmd, cwd=tree, capture_output=True, encoding="utf-8", errors="surrogateescape", check=False)
    if listed.returncode:
        return "files that cannot be listed"
    return next((file for file in listed.stdout.split("\0") if file and not _REBUILT_RE.search(file)), None)


def _trees_called(name: str, place: Path, where: list[str]) -> list[Path] | None:
    """git takes the path of a worktree, or as much of its end as tells it from the others. None when it lists none."""
    listed = subprocess.run(["git", *where, "worktree", "list", "--porcelain", "-z"], cwd=place, capture_output=True, check=False)
    if listed.returncode:
        return None
    roots = [Path(os.fsdecode(line[9:])) for line in listed.stdout.split(b"\0") if line.startswith(b"worktree ")]
    end = Path(name).parts
    return [place / _where(where)[0] / name, *(root for root in roots if end and root.parts[-len(end) :] == end)]


def _loses_tree(command: str, cwd: Path, looked: list[list[Path] | None]) -> str | None:
    """git itself refuses to remove a worktree with changes, but not one whose commits nothing else holds, or that is in use.

    `looked` keeps the folders that programs are in, because listing them can take seconds."""
    command = re.sub(r"\$HOME\b|\$\{HOME\}", lambda _: str(Path.home()), command)
    for match in _REMOVED_TREE_RE.finditer(command):
        names = [word for word in _words(match["rest"].split("#")[0]) or [] if not word.startswith("-")]
        options = _words(match["options"]) or []
        if not names or (options and options[-1] in ("-C", "--git-dir", "--work-tree")):
            continue
        folder, where = _where(options)
        places = [place for place in _places(command, match.start(), cwd) if (place / folder).is_dir()]
        called = [_trees_called(names[0], place, where) for place in places]
        if None in called or _OTHER_REPO_RE.search(command):
            return "cannot tell which worktree this removes. Run it in a folder of its repository"
        for tree in [tree for trees in called for tree in trees or ()]:
            if not (tree / ".git").is_file():  # git removes only linked worktrees
                continue
            head = subprocess.run(["git", "rev-parse", "-q", "--verify", "HEAD"], cwd=tree, capture_output=True, check=False)
            cmd = ["git", "for-each-ref", "--count=1", "--contains", "HEAD", "refs/heads", "refs/remotes", "refs/tags"]
            if head.returncode > 1:  # 1: it has no commit yet
                return "cannot tell which commits this worktree has"
            if head.returncode == 0 and not subprocess.run(cmd, cwd=tree, capture_output=True, check=False).stdout:
                return "no branch or tag has the commits of this worktree. Make a branch for them first"
            if file := _only_there(tree):
                return f"it also deletes {file}, which git ignores and does not mention. Move or delete that first"
            if not looked:
                looked.append(_folders_in_use())
            if (used := looked[0]) is None:
                return "cannot tell whether a program still runs in this worktree"
            if any(folder.is_relative_to(tree.resolve()) for folder in used):
                return "a program, maybe an agent, still runs in this worktree"
    return None


_WIPES = "This deletes a whole folder of work: the one the shell is in, a work tree or .git of this repository, or home. Name what to delete inside of it"
_EVERYTHING = {"*", "**", ".*", ".[!.]*", "{*,.*}", "{.*,*}", "{,.}*"}


def _trees() -> list[Path]:
    """Work trees of this repository, and where it keeps its commits. Read from its files, because git can fail."""
    own = common = OWN_ROOT / ".git"
    if own.is_file():
        own = OWN_ROOT / os.fsdecode(own.read_bytes()).removeprefix("gitdir:").strip()
        # A submodule, or a repository that keeps its data somewhere else, has no such file
        shared = own / "commondir"
        common = own / os.fsdecode(shared.read_bytes()).strip() if shared.exists() else own
    common = common.resolve()
    linked = [file.parent / os.fsdecode(file.read_bytes()).strip() for file in common.glob("worktrees/*/gitdir")]
    roots = [OWN_ROOT, *(git.parent for git in linked), *([common.parent] if common.name == ".git" else [])]
    return [common, *(place for root in roots for place in (root, root / ".git"))]


def _wipes(command: str, cwd: Path) -> bool:
    """Would it delete a whole folder of work? What only the shell knows, such as the value of `$x`, is let through."""
    text = re.sub(r"\$\(\s*pwd(?:\s+-\w)?\s*\)|`\s*pwd\s*`|\$\{PWD\}|\$PWD\b", ".", command)
    text = re.sub(r"(?:\$\(|`)\s*git\s+rev-parse\s[^()`;|&]*--show-toplevel\b[^()`;|&]*[)`]", lambda _: shlex.quote(str(OWN_ROOT)).strip("'"), text)
    text = re.sub(r"\$HOME\b|\$\{HOME\}", lambda _: str(Path.home()), text)
    deleted = list(deletions(text, cwd))
    if not deleted:
        return False
    try:
        precious = [kept.resolve() for kept in (Path.home(), cwd, *_trees()) if kept.exists()]
    except OSError:  # nobody can tell what would be deleted
        return True
    around = [folder for kept in precious for folder in (kept, *kept.parents)]
    for target, place in deleted:
        target = os.path.expanduser(target)
        folder, _, last = target.rstrip("/").rpartition("/")
        if last in _EVERYTHING:
            target = (folder or ("/" if target.startswith("/") else "."))
        if place is None and re.fullmatch(r"(?:\.{1,2}/*)+", target):
            return True
        if "$" in target or (place is None and not os.path.isabs(target)):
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
    return "" if not is_dir(folder) or is_separate(folder) else match.group()


# Settings and credentials, or folders with them, that people keep somewhere else and link to
_OFTEN_LINKED = (
    ".claude", ".claude/settings.json", ".claude/settings.local.json", ".claude/.credentials.json", ".claude.json",
    ".codex", ".codex/auth.json", ".codex/config.toml", ".codex/hooks.json",
    ".grok", ".grok/auth.json", ".grok/config.toml", ".grok/hooks",
    ".pi", ".pi/agent", ".pi/agent/auth.json", ".pi/agent/settings.json", ".pi/agent/extensions",
    ".config", ".config/ghostty", ".config/ghostty/config", "Library/Application Support/com.mitchellh.ghostty",
    ".ssh", ".gitconfig",
)


def _linked() -> list[tuple[Path, str]]:
    """Where links of the user lead, and what is expected in their place. The innermost first."""
    home = Path.home()
    found = []
    for name in _OFTEN_LINKED:
        try:
            real = (home / name).resolve()
        except (OSError, RuntimeError):  # a link to itself leads nowhere
            continue
        if real != home.resolve() / name and not home.resolve().is_relative_to(real):
            found.append((real, name))
    return sorted(found, key=lambda link: len(link[0].parts), reverse=True)


def _usual(path: Path) -> Path | None:
    """The usual name of a file that a link in the home folder leads to."""
    return next((Path.home() / name / path.relative_to(real) for real, name in _linked() if path.is_relative_to(real)), None)


def _with_usual_names(command: str) -> str:
    """The same for paths in a command."""
    homes = {str(Path.home()), str(Path.home().resolve())}
    for real, name in _linked():
        spelled = [re.escape(str(real))]
        if real.is_relative_to(Path.home().resolve()):
            inside = re.escape(real.relative_to(Path.home().resolve()).as_posix())
            spelled += [rf"(?:~|\$HOME|\$\{{HOME\}}|{'|'.join(map(re.escape, homes))})/{inside}"]
        command = re.sub(rf"(?:{'|'.join(spelled)})(?=[/\s\"';&|)]|$)", lambda _, name=name: f"/home/user/{name}", command, flags=re.IGNORECASE)
    return command


def _plain(command: str) -> str:
    """Quotes around a plain word change nothing."""
    return re.sub(r"(?<=\s)(['\"])([^\s'\"$`\\;&|<>()*?\[{]+)\1(?=[\s'\";&|)]|$)", r"\2", command)


# The tools end a hook after 10 seconds and then run the command
_PATIENCE = 7


def _too_late(*_: object) -> NoReturn:
    deny("Blocked command: checking what it would delete took too long, because the computer is busy. Try again, or do less in one command")


def main() -> None:
    payload = read_payload()
    # Codex names the folder of a command next to it
    given = tool_input(payload).get("workdir") or tool_input(payload).get("cwd")
    if isinstance(given, str) and given:
        payload["cwd"] = str(Path(str(payload.get("cwd") or ".")) / os.path.expanduser(given))
    write = not is_read(payload)
    homes = (Path.home(), Path.home().resolve())
    named = targets(payload, by_name=True)
    named += [(None, usual) for root, target in named if root is None and (usual := _usual(target)) is not None]
    for root, target in named:
        path = target.as_posix()
        if SECRET_PATH_RE.search(path):
            deny(f"Blocked access to a secret file: {path}")
        if write and GENERATED_RE.match(path):
            deny(f"{path} is a generated file. Edit the source in .claude/ or scripts/agentic/ and run sync_agent_assets.py.")
        if write and UPSTREAM_RE.search(path):
            deny(f"{path} is the pinned Orca reference copy. Do not edit it; implement in crates/.")
        if write and root is None and any(map(target.is_relative_to, homes)) and USER_CONFIG_RE.search(path):
            deny(f"This is the user's real settings file: {path}. Develop and test with a temporary HOME, and if needed ask the user to change it.")
        if not write and root is None and CREDENTIAL_DIR_RE.search(path):
            deny(f"{path} holds credentials. Name the file you need instead of searching the folder.")
    # folder searches leave .env to .gitignore. A glob that targets it gets around that rule
    pattern_glob = tool_input(payload).get("pattern" if tool_name(payload).lower() == "glob" else "glob")
    if isinstance(pattern_glob, str) and SECRET_PATH_RE.search(pattern_glob.rstrip(".*")):
        deny(f"Blocked a search for secret files: {pattern_glob}")
    command = _plain(extract_command(payload))
    cwd = Path(str(payload.get("cwd") or "."))
    cwd = cwd if is_dir(cwd) else Path(".")
    if os.environ.get("KILLERWHALE_REVIEW") == "1" and _REVIEW_WRITES_RE.search(command):
        deny("Reviewers do not write files")
    linked = _with_usual_names(command)
    for pattern, reason in COMMANDS:
        text = linked
        if reason == _LOSES_WORK:
            text = _TEMPORARY_REPO_RE.sub(_unless_ours, text)
        elif reason == _REAL_SETTINGS and _HOME_REPLACED_RE.search(text):
            text = _HOME_RE.sub("/temporary/", text)
        if pattern.search(text):
            deny(f"Blocked command: {reason}")
    # what `sh -c` and `eval` run stands in quotes there, and may begin in another folder
    inside = [(_plain(without_text(text)), place or cwd) for text, place in scripts(full_command(payload), cwd) if "git" in text]
    safe: set[tuple[str, ...]] = set()
    looked: list[list[Path] | None] = []
    for text, place in dict.fromkeys([(command, cwd), *inside]):
        text = _TEMPORARY_REPO_RE.sub(_unless_ours, text)
        if _checks_out_a_file(text, place):
            deny(f"Blocked command: this may restore a file and not switch a branch (`git switch` never does). {_LOSES_WORK}")
        try:
            file = _overwritten(text, place, safe)
        except Unclear as why:
            deny(f"Blocked command: cannot tell whether switching replaces a file that is in no commit: {why}. Use --no-overwrite-ignore")
        if file is not None:
            deny(f"Blocked command: the branch has `{file}`, and the one on disk is in no commit. Move it away first, or use --no-overwrite-ignore")
        if (why := _loses_tree(text, place, looked)) is not None:
            deny(f"Blocked command: {why}")
    if _wipes(full_command(payload), cwd):
        deny(f"Blocked command: {_WIPES}")
    allow()


if __name__ == "__main__":
    signal.signal(signal.SIGALRM, _too_late)
    signal.alarm(_PATIENCE)
    main()
