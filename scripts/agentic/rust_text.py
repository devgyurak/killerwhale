"""Minimal tools for scanning Rust source without compiling.

Comments and strings are hidden behind equal-length blanks to prevent false token matches.
"""

from __future__ import annotations

import re
from collections.abc import Iterator

_TOKEN_RE = re.compile(
    r"""(?P<line>//[^\n]*)
      | (?P<block>/\*)
      | (?P<raw>\b(?:b|c)?r(?P<hashes>\#*)".*?"(?P=hashes))
      | (?P<str>\b(?:b|c)?"(?:\\.|[^"\\])*"|"(?:\\.|[^"\\])*")
      | (?P<char>b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[^}]*\}|.)|[^'\\\n])')
    """,
    re.VERBOSE | re.DOTALL,
)


def _blank(text: str) -> str:
    return re.sub(r"[^\n]", " ", text)


def _block_end(source: str, start: int) -> int:
    depth = 0
    for m in re.compile(r"/\*|\*/").finditer(source, start):
        depth += 1 if m.group() == "/*" else -1
        if depth == 0:
            return m.end()
    return len(source)


def _tokens(source: str) -> Iterator[tuple[int, int, bool]]:
    """(start, end, is comment) of each comment and string or char literal."""
    pos = 0
    while m := _TOKEN_RE.search(source, pos):
        pos = _block_end(source, m.start()) if m.lastgroup == "block" else m.end()
        yield m.start(), pos, m.lastgroup in {"line", "block"}


def mask(source: str) -> str:
    """Blank out comments and string and char literals. Length and line numbers stay the same."""
    out: list[str] = []
    pos = 0
    for start, end, _ in _tokens(source):
        out += [source[pos:start], _blank(source[start:end])]
        pos = end
    out.append(source[pos:])
    return "".join(out)


def comments(source: str) -> str:
    """Blank out everything except comments. Length and line numbers stay the same."""
    out: list[str] = []
    pos = 0
    for start, end, is_comment in _tokens(source):
        text = source[start:end]
        out += [_blank(source[pos:start]), text if is_comment else _blank(text)]
        pos = end
    out.append(_blank(source[pos:]))
    return "".join(out)


def matching_brace(masked: str, open_index: int) -> int:
    """Given the index of a `{`, return the index of its matching `}`, or the end of the file."""
    depth = 0
    for i in range(open_index, len(masked)):
        depth += {"{": 1, "}": -1}.get(masked[i], 0)
        if depth == 0:
            return i
    return len(masked)


def line_of(source: str, index: int) -> int:
    return source.count("\n", 0, index) + 1
