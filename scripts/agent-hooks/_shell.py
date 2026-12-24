"""What a shell command deletes, and in which folder it is then. Reads commands as a shell would, but runs nothing.

It knows quotes, `$(…)`, subshells, pipes, here documents, wrappers such as `sudo` and `xargs`, `sh -c`, and `eval`.
Values only the shell knows, such as `$x`, stay in the words as they are.
"""

from __future__ import annotations

import os
import re
from collections.abc import Iterable, Iterator
from dataclasses import dataclass, field
from pathlib import Path

from _hookio import is_dir

# a `$` that the shell does not expand
LITERAL = "\ue000"
# commands in commands. Nobody writes more, and Python's own stack ends at some point
_DEEPEST = 20
# folders the shell may be in at the same time
_MOST_PLACES = 16
_KEYWORDS = {"then", "do", "else", "elif", "if", "while", "until", "!", "{", "}", "fi", "done"}
# wrappers, and their options that take the next word
_WRAPPERS = {
    "sudo": "ugpChTUDRr", "doas": "uC", "env": "uCSP", "command": "", "builtin": "", "exec": "a", "nohup": "", "time": "of",
    "nice": "n", "ionice": "cnp", "timeout": "sk", "gtimeout": "sk", "stdbuf": "ioe", "caffeinate": "tw", "setsid": "",
    "xargs": "nIPLsdEaJRS",
}
_SHELLS = {"sh", "bash", "zsh", "dash", "ksh", "fish"}
_PASSES_ON = {"cat", "sort", "uniq", "tac"}
_MATCHES_ALL = {"*", "**", ".*", "./*", "*/*"}
_FIND_SELECTS_ALL = {"-mindepth", "-maxdepth", "-depth", "-xdev", "-mount", "-print", "-print0", "-delete"}


@dataclass
class _Command:
    words: list[str] = field(default_factory=list)
    # what comes after it: `|`, `&&`, `;`, `(`, `)`, …
    then: str = ";"
    here: str = ""


def _end_of(text: str, start: int, level: int = 0) -> int:
    """Where the `$(` that begins before `start` is closed."""
    if level < _DEEPEST:
        reader = _Reader(text, start, level + 1)
        reader.read()
        return reader.at
    # counts brackets only, for what is nested deeper than anybody writes
    depth, quote, at = 1, "", start
    while at < len(text):
        char = text[at]
        if char == "\\" and quote != "'":
            at += 1
        elif quote:
            quote = "" if char == quote else quote
        elif char in "'\"":
            quote = char
        elif char in "()":
            depth += 1 if char == "(" else -1
            if not depth:
                return at
        at += 1
    return len(text)


_OPERATOR_RE = re.compile(r"&&|\|\||\|&|;;|.", re.S)
_REDIRECTION_RE = re.compile(r"[<>]+[&|]?")
_HERE_RE = re.compile(r"<<-?[ \t]*([\"']?)([^\s;&|()<>\"']+)\1")


class _Reader:
    """Splits a script into its simple commands, in their order."""

    def __init__(self, text: str, at: int = 0, level: int = 0) -> None:
        """With a `level` it reads the inside of a `$(…)` that begins at `at`, and stops where that ends."""
        self.text, self.at, self.level = text, at, level
        self.depth = 0
        # depth of every `case` that is open. A `)` there ends a pattern
        self.cases: list[int] = []
        self.commands = [_Command()]
        # parts of the word that is being read. None between words
        self.word: list[str] | None = None
        self.is_target = False  # the next word belongs to `>` or `<`
        self.awaited: list[tuple[_Command, str]] = []

    def add(self, part: str) -> None:
        self.word = self.word if self.word is not None else []
        self.word.append(part)

    def finish(self) -> None:
        if self.word is None:
            return
        if not self.is_target:
            words = self.commands[-1].words
            words.append("".join(self.word))
            first = next((word for word in words if word not in _KEYWORDS), "")
            if len(words) == 1 or first == words[-1]:
                if first == "case":
                    self.cases.append(self.depth)
                elif first == "esac" and self.cases:
                    self.cases.pop()
        self.word, self.is_target = None, False

    def substitution(self) -> None:
        start = self.at + (2 if self.text[self.at] == "$" else 1)
        end = _end_of(self.text, start, self.level) if start == self.at + 2 else self.text.find("`", start)
        end = end if end >= 0 else len(self.text)
        self.add(f"$({self.text[start:end]})")
        self.at = end + 1

    def here_documents(self) -> None:
        for command, word in self.awaited:
            end = re.compile(rf"^\t*{re.escape(word)}$", re.M).search(self.text, self.at)
            command.here = self.text[self.at : end.start() if end else len(self.text)]
            self.at = end.end() if end else len(self.text)
        self.awaited = []

    def operator(self) -> bool:
        """False at the end of the `$(…)`."""
        self.finish()
        self.is_target = False
        found = _OPERATOR_RE.match(self.text, self.at)[0]  # type: ignore[index]
        if found == ")" and self.cases and self.cases[-1] == self.depth:
            self.commands[-1].words, found, self.at = [], ";", self.at + 1
        elif found == ")" and self.level and not self.depth:
            return False
        else:
            self.at += len(found)
            self.depth += {"(": 1, ")": -1}.get(found, 0)
        self.commands[-1].then = "|" if found == "|&" else found
        if found == "\n":
            self.here_documents()
        self.commands.append(_Command())
        return True

    def read(self) -> list[_Command]:
        text, quote = self.text, ""
        is_ansi = False  # `$'…'`, which knows `\\n`
        while self.at < len(text):
            char = text[self.at]
            if char == "\\" and (quote != "'" or is_ansi):
                following = text[self.at + 1 : self.at + 2]
                if is_ansi:
                    self.add({"n": "\n", "t": "\t"}.get(following, following))
                elif following != "\n":
                    self.add(LITERAL if following == "$" else following)
                self.at += 2
            elif quote != "'" and (char == "`" or text.startswith("$(", self.at)):
                self.substitution()
            elif not quote and text.startswith(("$'", '$"'), self.at):
                is_ansi, quote = text[self.at + 1] == "'", text[self.at + 1]
                self.add("")
                self.at += 2
            elif quote or char in "'\"":
                if char in "'\"" and quote in ("", char):
                    quote, is_ansi = "" if quote else char, False
                    self.add("")
                else:
                    self.add(LITERAL if char == "$" and quote == "'" else char)
                self.at += 1
            elif char in " \t\r":
                self.finish()
                self.at += 1
            elif char == "#" and self.word is None:
                end = text.find("\n", self.at)
                self.at = end if end >= 0 else len(text)
            elif found := _HERE_RE.match(text, self.at):
                self.finish()
                self.awaited.append((self.commands[-1], found[2]))
                self.at = found.end()
            elif char in "<>":
                if self.word and "".join(self.word).isdigit():
                    self.word = None  # `2>`
                self.finish()
                self.at = _REDIRECTION_RE.match(text, self.at).end()  # type: ignore[union-attr]
                self.is_target = True
            elif char in ";&|()\n":
                if not self.operator():
                    break
            else:
                self.add(char)
                self.at += 1
        self.finish()
        return self.commands


def _read(text: str) -> list[_Command]:
    return _Reader(text).read()


def _inner(word: str) -> Iterator[str]:
    """The commands in the `$(…)` of a word."""
    at = word.find("$(")
    while at >= 0:
        end = _end_of(word, at + 2)
        yield word[at + 2 : end]
        at = word.find("$(", end)


def _unwrap(words: list[str]) -> tuple[list[str], str | None]:
    """The command that really runs, and, below `xargs`, what stands for the names it gets."""
    gets = None
    while words:
        program = os.path.basename(words[0])
        if words[0] in _KEYWORDS or re.match(r"\w+=", words[0]):
            words = words[1:]
        elif program in _WRAPPERS:
            words = words[1:]
            gets = gets or ("" if program == "xargs" else None)
            while words and words[0].startswith("-") and len(words[0]) > 1:
                option, words = words[0], words[1:]
                name = next((char for char in option[1:] if char in _WRAPPERS[program]), "") if option[1] != "-" else ""
                value = option.partition(name)[2] if name else ""
                if name and not value and words:
                    value, words = words[0], words[1:]
                if program == "xargs" and (name in ("I", "J") or option == "-i"):
                    gets = value or "{}"
                if option == "--":
                    break
            if program in ("timeout", "gtimeout"):
                words = words[1:]
        else:
            break
    return words, gets


def _named_by_find(words: list[str]) -> list[str]:
    """Where `find` begins, when it then takes everything there, or all but a few. `words` ends before `-exec`."""
    while words and words[0] in ("-H", "-L", "-P", "-E", "-X"):
        words = words[1:]
    first = next((i for i, word in enumerate(words) if word.startswith(("-", "!", "("))), len(words))
    choices: list[list[str]] = [[]]
    for word in words[first:]:
        if word in ("-o", "-or"):
            choices.append([])
        else:
            choices[-1].append(word)
    tests = next((choice for choice in choices if "-delete" in choice), choices[-1])
    is_excluded = False
    for test, value in zip(tests, [*tests[1:], ""]):
        if test in ("!", "-not"):
            is_excluded = True
        elif test.startswith("-") and is_excluded:
            is_excluded = False
        elif re.fullmatch(r"-i?(?:name|path|regex)", test) and value not in _MATCHES_ALL:
            return []
        elif test.startswith("-") and not (test in _FIND_SELECTS_ALL or test == "-type" and value == "f" or value in _MATCHES_ALL):
            return []
    return words[:first] or ["."]


def _arguments(words: list[str]) -> list[str]:
    return [word for word in words if not word.startswith("-") or word == "-"]


_TREE = "\0tree:"  # then a folder, a NUL, and a path from the root of the work tree around that folder


def _folders_printed(program: str, words: list[str]) -> list[str]:
    """Folders that a program prints the path of."""
    if program == "pwd":
        return ["."]
    if program in ("realpath", "readlink"):
        return _arguments(words)
    if program != "git":
        return []
    folder = ""
    while words and words[0].startswith("-"):
        if words[0] == "-C":
            folder = os.path.join(folder, *words[1:2])
        words = words[2:] if words[0] in ("-C", "-c") else words[1:]
    if words[:1] != ["rev-parse"]:
        return []
    if any(word in ("--show-toplevel", "--show-cdup") for word in words):
        return [f"{_TREE}{folder}\0"]
    return [f"{_TREE}{folder}\0/.git"] if any(re.fullmatch(r"--(?:absolute-)?git-(?:common-)?dir", word) for word in words) else []


def _in_tree(target: str, place: Path | None) -> str:
    """Puts the root of the work tree into a name from `_folders_printed`."""
    if not target.startswith(_TREE):
        return target
    folder, _, rest = target.removeprefix(_TREE).partition("\0")
    if place is None and not os.path.isabs(folder):
        return "."  # some work tree, so better not
    start = (place or Path()) / folder
    root = next((above for above in (start, *start.parents) if (above / ".git").exists()), None)
    return f"{root}{rest}" if root else "/nonexistent"


def _listed(commands: list[_Command], at: int) -> list[str]:
    """What the output of a command names, when that is everything in some folder, or the folder."""
    while at >= 0:
        words, _ = _unwrap(commands[at].words)
        program, words = (os.path.basename(words[0]), words[1:]) if words else ("", [])
        if program == "find":
            return _named_by_find(words)
        if program == "ls":
            return _arguments(words) or ["."]
        if program in ("echo", "printf"):
            return _arguments(words)
        if program == "git" and words[:1] == ["ls-files"]:
            return ["."] if all(word in ("-z", "--cached", "-c") for word in words[1:]) else []
        if folders := _folders_printed(program, words):
            return folders
        if program not in _PASSES_ON or _arguments(words) or at == 0 or commands[at - 1].then != "|":
            return []
        at -= 1
    return []


def _expanded(word: str) -> list[str]:
    """The word, or the names a `$(…)` puts in its place."""
    end = _end_of(word, 2) if word.startswith("$(") else -1
    if end < 0:
        return [word]
    inner = [command for command in _read(word[2:end]) if command.words]
    names, rest = _listed(inner, len(inner) - 1), word[end + 1 :]
    if rest and len(names) > 1:  # it belongs to the last one only
        names = names[-1:]
    return [name + rest for name in names] or [word]


def _removed(words: list[str], names: list[str], stands_for: str | None) -> list[str]:
    """What `rm` or `find` deletes with everything inside. `names` come from `xargs`."""
    program, words = (os.path.basename(words[0]), words[1:]) if words else ("", [])
    if program == "find":
        acts = next((i for i, word in enumerate(words) if re.fullmatch(r"-(?:exec|ok)(?:dir)?", word)), len(words))
        runs, _ = _unwrap(words[acts + 1 :])
        deletes = "-delete" in words[:acts] or bool(runs) and os.path.basename(runs[0]) == "rm"
        return _named_by_find(words[:acts]) if deletes else []
    if program != "rm":
        return []
    listed, named = ([] if stands_for else names), []
    for word in _arguments(words):
        found = names if word == stands_for else _expanded(word)
        (named if found == [word] else listed).extend(found)
    if not any(re.match(r"-\w*[rR]|--r", word) for word in words):
        # in a linked work tree this is a file
        named = [name for name in named if os.path.basename(name) == ".git"]
    # every file by its name is as much as the folder
    return listed + named


@dataclass
class _Step:
    """A simple command in one of the folders the shell may be in. None is a folder only the shell knows."""

    words: list[str]
    place: Path | None
    # what `xargs` gives it, and what stands for that
    names: list[str]
    stands_for: str | None
    # the text of `sh -c`, `eval`, and `$(…)`
    scripts: list[str]


def deletions(text: str, cwd: Path, depth: int = 0) -> Iterator[tuple[str, Path | None]]:
    """Everything the command deletes with all that is inside, and the folder it is in then, if that is known."""
    for step in _steps(text, cwd) if depth <= _DEEPEST else ():
        for script in step.scripts:
            for target, there in deletions(script, step.place or Path("/nonexistent"), depth + 1):
                yield target, None if step.place is None else there
        for target in _removed(step.words, step.names, step.stands_for):
            yield _in_tree(target, step.place), step.place


def scripts(text: str, cwd: Path, depth: int = 0) -> Iterator[tuple[str, Path | None]]:
    """Every script inside the command, such as that of `sh -c`, and the folder it starts in, if that is known."""
    for step in _steps(text, cwd) if depth <= _DEEPEST else ():
        for script in step.scripts:
            yield script, step.place
            for inner, there in scripts(script, step.place or Path("/nonexistent"), depth + 1):
                yield inner, None if step.place is None else there


def _steps(text: str, cwd: Path) -> Iterator[_Step]:
    # where the shell may be. None is a folder only the shell knows
    places: list[Path | None] = [cwd]
    before: list[Path | None] = [cwd]  # for `cd -`
    pushed: list[list[Path | None]] = []
    outside: list[tuple[list[Path | None], list[Path | None], list[list[Path | None]]]] = []
    # where it may still be when the `&&` chain is over, because a part of the chain did not run
    doubts: list[Path | None] = []
    made: set[Path] = set()
    commands = _read(text)
    for at, command in enumerate(commands):
        words, stands_for = _unwrap(command.words)
        program = os.path.basename(words[0]) if words else ""
        joined = commands[at - 1].then if at > 0 else ";"
        names = _listed(commands, at - 1) if stands_for is not None and joined == "|" else []
        inside = [inner for word in command.words for inner in _inner(word)]
        if program == "eval":
            inside.append(" ".join(words[1:]).replace(LITERAL, "$"))
        elif program in _SHELLS:
            flag = next((i for i, word in enumerate(words) if re.fullmatch(r"-\w*c", word)), None)
            script = command.here if flag is None else " ".join(words[flag + 1 : flag + 2])
            inside.append(script.replace(LITERAL, "$"))
        for place in places:
            yield _Step(words, place, names, stands_for, [script for script in inside if script])
            if program == "mkdir" and place:
                makes_parents = any(re.match(r"-\w*p|--parents", word) for word in words)
                for folder in (place / os.path.expanduser(name) for name in _arguments(words[1:])):
                    if makes_parents or folder.parent in made or is_dir(folder.parent):
                        made.add(folder)
        if program in ("cd", "pushd", "popd") and command.then != "|" and joined != "|":
            left = places
            where = (_arguments(words[1:]) or ["~"])[-1]
            is_sure = joined not in ("&&", "||")
            if program == "popd":
                places = pushed.pop() if pushed else places
            elif where == "-":
                places = before
            else:
                entered = [_entered(place, where, command.then, made) for place in places]
                is_sure = is_sure and all(is_there for _, is_there in entered)
                places = _few((folder for folder, _ in entered), cwd)
            if program == "pushd":
                pushed.append(left)
            before = left
            doubts += [] if is_sure else left
        if command.then not in ("&&", "||", "|"):
            places, doubts = _few([*places, *doubts], cwd), []
        if command.then == "(":
            outside.append((places, before, [*pushed]))
        elif command.then == ")" and outside:
            places, before, pushed = outside.pop()


def _few(places: Iterable[Path | None], start: Path) -> list[Path | None]:
    """Each folder once. When there are too many to follow, a folder nobody knows stands for the rest, but never for the
    one the command started in."""
    found = list(dict.fromkeys(places))
    if len(found) <= _MOST_PLACES:
        return found
    first = [start] if start in found else []
    return [*first, *[place for place in found if place != start][: _MOST_PLACES - 1 - len(first)], None]


def _entered(place: Path | None, where: str, then: str, made: set[Path]) -> tuple[Path | None, bool]:
    """The folder after a `cd`, and whether it is there. A `cd` that fails changes nothing."""
    if "$" in where:
        return None, True
    target = Path(os.path.expanduser(where))
    if place is None and not target.is_absolute():
        return None, True
    target = (place or Path()) / target
    exists = is_dir(target) or target in made
    # after `&&` the rest runs only if somebody makes the folder before
    return (target if exists or then == "&&" else place), exists
