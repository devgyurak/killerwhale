#!/usr/bin/env python3
"""PreToolUse 가드 — 실행한 뒤에는 되돌릴 수 없는 것만 막는다.

1. 비밀 파일과 에이전트 자격 증명 읽기·쓰기
2. 생성 파일·Orca 참조본 직접 수정
3. 사용자의 실제 에이전트·Ghostty 설정 수정 (killerwhale 이 다루는 파일이라 개발 중에 덮어쓰기 쉽다)
4. 검증 우회, 파괴적 git, 사용자가 쓰고 있는 터미널·에이전트 프로세스 종료
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _hookio import allow, deny, extract_command, extract_paths, is_read, read_payload, tool_input

_CREDENTIAL = r"\.(?:codex|grok)/auth\.json|\.pi/agent/auth\.json|\.claude/\.credentials\.json"
_ENV = r"\.env(?:\.(?!example\b)[\w.-]+)?"
SECRET_PATH_RE = re.compile(
    rf"(?:^|/)(?:{_ENV}|secrets/.*|[^/]*\.(?:pem|p8|p12)|id_(?:rsa|ed25519)[^/]*|{_CREDENTIAL})$", re.IGNORECASE
)
GENERATED_RE = re.compile(
    r"^(?:\.codex/agents/[^/]+\.toml|\.agents/(?:skills|rules)/.*|"
    r"\.pi/(?:settings\.json|prompts/[^/]+\.md|extensions/workflow\.ts))$",
    re.IGNORECASE,  # macOS 기본 파일 시스템은 대소문자를 구분하지 않는다
)
UPSTREAM_RE = re.compile(r"^\.upstream/", re.IGNORECASE)
USER_CONFIG_RE = re.compile(
    r"/(?:\.claude/settings(?:\.local)?\.json|\.claude\.json|\.codex/(?:config\.toml|hooks\.json)|"
    r"\.grok/(?:config\.toml|hooks/.*)|\.pi/agent/(?:settings\.json|extensions/.*)|\.orca/.*|"
    r"\.config/ghostty/.*|Library/Application Support/com\.mitchellh\.ghostty/.*)$",
    re.IGNORECASE,
)
_ARG = r"(?:\"[^\"]*\"|'[^']*'|[^\s;&|]+)"
# git 과 하위 명령 사이의 전역 옵션(-C 경로, -c 키=값, --work-tree 경로 등)을 건너뛴다
_GIT = rf"\bgit\s+(?:(?:(?:-[Cc]|--(?:git-dir|work-tree|namespace|exec-path|config-env))\s+{_ARG}|-[\w-]+(?:={_ARG})?)\s+)*"
_SEG = r"[^;&|\n]*"  # 옵션은 같은 명령 구간 안에서만 본다
COMMANDS: tuple[tuple[re.Pattern[str], str], ...] = (
    (
        re.compile(rf"\bgit\b{_SEG}\s--no-verify\b|{_GIT}commit\b{_SEG}\s-[a-zA-Z]*n[a-zA-Z]*\b|\bcore\.hooksPath\b"),
        "git 훅 우회 금지 — 훅이 막은 원인을 고쳐라",
    ),
    (re.compile(rf"{_GIT}push\b{_SEG}\s(?:--force\b|--force-with-lease\b|-[a-zA-Z]*f\b|\+\S)"), "force push 금지"),
    (
        re.compile(rf"{_GIT}worktree\s+remove\b{_SEG}\s(?:--force\b|-f\b)|{_GIT}clean\b{_SEG}\s(?:--force\b|-[a-zA-Z]*f)"),
        "커밋하지 않은 작업이 사라진다 — 무엇이 지워지는지 확인하고 사용자에게 요청하라",
    ),
    (re.compile(rf"{_GIT}config\b{_SEG}\s--(?:global|system)\b"), "사용자 전역 git 설정 변경 금지"),
    (
        re.compile(rf"\b(?:pkill|killall)\b{_SEG}\b(?:ghostty|orca|orcad|claude|codex|grok|pi|tmux|zsh)\b", re.IGNORECASE),
        "이름으로 프로세스를 끄면 사용자가 쓰는 터미널·에이전트까지 꺼진다 — 직접 띄운 PID 만 종료하라",
    ),
    (re.compile(r"\btmux\s+kill-server\b"), "사용자의 tmux 세션이 모두 사라진다"),
    (re.compile(r"\brm\s+(?:-\S+\s+)*-\S*[rR]\S*\s+(?:-\S+\s+)*[\"']?(?:/|~/?|\$HOME/?|\$\{HOME\}/?)[\"']?(?:\s|$)"), "루트·홈 삭제 금지"),
    (re.compile(r"\bcargo\s+publish\b(?![^;&|\n]*--dry-run)"), "crates.io 배포는 되돌릴 수 없다 — 사람이 직접 한다"),
    (
        re.compile(
            rf"\b(?:cat|less|more|head|tail|bat|strings|xxd|base64|cp|scp|rsync|jq|sed|awk|grep|rg)\b{_SEG}"
            rf"(?:\s|/|@|[\"'])(?:{_ENV}|{_CREDENTIAL})(?=[\s\"']|$)",
            re.IGNORECASE,
        ),
        "비밀 파일 내용 출력·복사 금지",
    ),
)


def main() -> None:
    payload = read_payload()
    write = not is_read(payload)
    for rel in extract_paths(payload):
        path = rel.as_posix()
        if SECRET_PATH_RE.search(path):
            deny(f"비밀 파일 접근 차단: {path}")
        if write and GENERATED_RE.match(path):
            deny(f"{path} 는 생성 파일이다. .claude/ 또는 scripts/agentic/ 의 정본을 고치고 sync_agent_assets.py 를 실행하라.")
        if write and UPSTREAM_RE.match(path):
            deny(f"{path} 는 고정된 Orca 참조본이다. 고치지 말고 crates/ 에 구현하라.")
        if write and rel.is_absolute() and USER_CONFIG_RE.search(path):
            deny(f"사용자의 실제 설정이다: {path}. 개발·테스트는 임시 HOME 으로 하고, 필요하면 사용자에게 직접 바꿔 달라고 하라.")
    # 폴더 검색은 .gitignore 가 .env 를 거른다. glob 으로 콕 집으면 그 규칙을 넘어선다
    pattern_glob = tool_input(payload).get("glob")
    if isinstance(pattern_glob, str) and SECRET_PATH_RE.search(pattern_glob.rstrip("*")):
        deny(f"비밀 파일 검색 차단: {pattern_glob}")
    command = extract_command(payload)
    for pattern, reason in COMMANDS:
        if pattern.search(command):
            deny(f"차단된 명령: {reason}")
    allow()


if __name__ == "__main__":
    main()
