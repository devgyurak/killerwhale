"""Rust 소스를 컴파일 없이 훑기 위한 최소 도구. 주석·문자열을 같은 길이의 공백으로 가려 토큰 검색 오탐을 막는다."""

from __future__ import annotations

import re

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


def mask(source: str) -> str:
    """주석과 문자열·문자 리터럴을 공백으로 바꾼다. 길이와 줄 번호는 그대로다."""
    out: list[str] = []
    pos = 0
    while m := _TOKEN_RE.search(source, pos):
        end = _block_end(source, m.start()) if m.lastgroup == "block" else m.end()
        out += [source[pos : m.start()], _blank(source[m.start() : end])]
        pos = end
    out.append(source[pos:])
    return "".join(out)


def matching_brace(masked: str, open_index: int) -> int:
    """`{` 위치를 받아 짝이 되는 `}` 위치를 돌려준다. 없으면 파일 끝."""
    depth = 0
    for i in range(open_index, len(masked)):
        depth += {"{": 1, "}": -1}.get(masked[i], 0)
        if depth == 0:
            return i
    return len(masked)


def line_of(source: str, index: int) -> int:
    return source.count("\n", 0, index) + 1
