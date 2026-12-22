#!/usr/bin/env bash
# 독립 프로세스 적대적 리뷰. 작성한 모델과 다른 모델을 고른다 (docs/agentic-workflow.md#리뷰).
#
#   scripts/agentic/cross_review.sh codex|claude|grok|pi [BASE]
#
# BASE 를 주면 BASE...HEAD + 작업 트리, 없으면 작업 트리 변경만 본다.
# CROSS_REVIEW_FOCUS="<파일·디렉터리>"  범위를 좁힌다. 대상만 적고 결론·의도는 적지 않는다.
# CROSS_REVIEW_MODEL=<모델>             리뷰어 모델을 고른다 (기본: 각 CLI 기본값).
# codex 가 사용 한도에 걸리면 grok 으로 넘긴다. CROSS_REVIEW_NO_FALLBACK=1 이면 넘기지 않는다.
# 지시문은 .claude/agents/adversarial-reviewer.md 본문이다. 결과는 .git/agentic/reviews/ 에 남는다.
set -euo pipefail

reviewer="${1:-}"
base="${2:-}"
case "$reviewer" in
  codex|claude|grok|pi) ;;
  *) echo "사용: $0 codex|claude|grok|pi [BASE]" >&2; exit 2 ;;
esac

root="$(git rev-parse --show-toplevel)"
cd "$root"
out_dir="$(git rev-parse --path-format=absolute --git-path agentic)/reviews"
mkdir -p "$out_dir"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/killerwhale-review.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
export KILLERWHALE_REVIEW=1        # 리뷰어 세션에서는 Stop 게이트를 돌리지 않는다
export CARGO_TARGET_DIR="$tmp/target"   # 읽기 전용 샌드박스에서도 cargo 를 돌릴 수 있게

if [ -n "${CROSS_REVIEW_FOCUS:-}" ]; then
  scope="$CROSS_REVIEW_FOCUS"
elif [ -n "$base" ]; then
  scope="git diff $base...HEAD 와 작업 트리 변경(git diff HEAD, git status --porcelain 의 새 파일)"
else
  scope="작업 트리 변경(git diff HEAD, git status --porcelain 의 새 파일)"
fi

# pi 리뷰어에는 셸을 주지 않으므로 변경 내용을 파일로 준다
head_ref="$(git rev-parse -q --verify HEAD || git hash-object -t tree /dev/null)"
{
  git status --porcelain -uall
  if [ -n "$base" ]; then git diff "$base...HEAD"; fi
  git diff "$head_ref"
} > "$tmp/changes.diff"

{
  awk 'f>=2{print; next} /^---$/{f++}' .claude/agents/adversarial-reviewer.md
  printf '\n리뷰 범위: %s\n저장소 루트: %s\n변경 목록과 diff 사본: %s\n' "$scope" "$root" "$tmp/changes.diff"
  printf '파일을 수정하지 말고, 지시문의 보고 형식 그대로 한국어로 답하라.\n'
} > "$tmp/prompt.md"

model_args=()
if [ -n "${CROSS_REVIEW_MODEL:-}" ]; then model_args=(--model "$CROSS_REVIEW_MODEL"); fi

# 형식 줄("BLOCK | FIX-THEN-SHIP | SHIP")만 되풀이한 출력은 리뷰로 치지 않는다
is_review() { grep -qE '^#{1,3} *판정: *\**(BLOCK|FIX-THEN-SHIP|SHIP)\** *$' "$1" 2>/dev/null; }
hit_limit() { grep -qiE 'hit your usage limit|usage limit reached|rate_limit_exceeded|insufficient_quota' "$1"; }

run_reviewer() { # <이름> <결과 파일>. ${a[@]+...} 는 bash 3.2 의 빈 배열 + set -u 대응이다
  command -v "$1" >/dev/null 2>&1 || { echo "$1 CLI 가 없다" > "$tmp/log"; return 3; }
  case "$1" in
    codex)
      codex exec --sandbox read-only --ephemeral -C "$root" ${model_args[@]+"${model_args[@]}"} -o "$2" - \
        < "$tmp/prompt.md" > "$tmp/log" 2>&1 ;;
    grok)
      # 쓰기와 비밀 읽기는 .grok/sandbox.toml 의 프로필이 커널에서 막는다. 그래서 검사 명령은 승인 없이 돌린다
      grok --prompt-file "$tmp/prompt.md" --cwd "$root" --sandbox killerwhale-review --always-approve \
        --disable-web-search --no-memory --no-subagents --output-format plain ${model_args[@]+"${model_args[@]}"} \
        > "$2" 2> "$tmp/log" ;;
    claude)
      claude -p --no-session-persistence --tools "Read,Grep,Glob,Bash" ${model_args[@]+"${model_args[@]}"} \
        --allowedTools "Read" "Grep" "Glob" "Bash(git diff:*)" "Bash(git status:*)" "Bash(git log:*)" "Bash(git show:*)" \
          "Bash(cargo test:*)" "Bash(cargo nextest:*)" "Bash(cargo clippy:*)" "Bash(python3 scripts/agentic/doc_sync.py:*)" \
        < "$tmp/prompt.md" > "$2" 2> "$tmp/log" ;;
    pi)
      pi -p --no-session --tools read,grep,find,ls ${model_args[@]+"${model_args[@]}"} "@$tmp/prompt.md" \
        "첨부한 지시대로 리뷰하라." < /dev/null > "$2" 2> "$tmp/log" ;;
  esac
}

review() {
  out="$out_dir/$1-$(date +%Y%m%d-%H%M%S).md"
  run_reviewer "$1" "$out" && is_review "$out"
}

if ! review "$reviewer"; then
  if [ "$reviewer" = codex ] && [ "${CROSS_REVIEW_NO_FALLBACK:-0}" != 1 ] && hit_limit "$tmp/log"; then
    echo "codex 사용 한도에 걸렸다. grok 으로 리뷰한다." >&2
    model_args=()
    reviewer=grok
    review grok || { tail -40 "$tmp/log" >&2; echo "grok 리뷰도 실패했다. 교차 리뷰를 못 했다고 보고하라." >&2; exit 1; }
  else
    tail -40 "$tmp/log" >&2
    echo "$reviewer 리뷰가 실패했거나 보고 형식이 아니다 ($out). 교차 리뷰를 못 했다고 보고하라." >&2
    exit 1
  fi
fi
cat "$out"
printf '\n(리뷰어: %s, 저장: %s)\n' "$reviewer" "$out"
