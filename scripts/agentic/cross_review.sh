#!/usr/bin/env bash
# Adversarial review in a separate process. Pick a model other than the authoring one (docs/agentic-workflow.md#reviews).
#
#   scripts/agentic/cross_review.sh codex|claude|grok|pi [BASE]
#
# With BASE, reviews BASE...HEAD plus the work tree; without it, only work tree changes.
# CROSS_REVIEW_FOCUS="<files or directories>"  narrows the scope. Name targets only, no conclusions or intent.
# CROSS_REVIEW_MODEL=<model>                   chooses the reviewer model (default: each CLI's default).
# When codex hits its usage limit, grok takes over. CROSS_REVIEW_NO_FALLBACK=1 disables that.
# The instructions are the body of .claude/agents/adversarial-reviewer.md. Results are kept in .git/agentic/reviews/.
set -euo pipefail

reviewer="${1:-}"
base="${2:-}"
case "$reviewer" in
  codex|claude|grok|pi) ;;
  *) echo "usage: $0 codex|claude|grok|pi [BASE]" >&2; exit 2 ;;
esac

# an inherited GIT_DIR and the like would point every git command below at another repository
unset $(git rev-parse --local-env-vars)
root="$(git rev-parse --show-toplevel)"
cd "$root"
out_dir="$(git rev-parse --path-format=absolute --git-path agentic)/reviews"
mkdir -p "$out_dir"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/killerwhale-review.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
export KILLERWHALE_REVIEW=1        # no Stop gate in reviewer sessions
export CARGO_TARGET_DIR="$tmp/target"   # so cargo can run even in a read-only sandbox

if [ -n "${CROSS_REVIEW_FOCUS:-}" ]; then
  scope="$CROSS_REVIEW_FOCUS"
elif [ -n "$base" ]; then
  scope="git diff $base...HEAD and work tree changes (git diff HEAD, new files in git status --porcelain)"
else
  scope="work tree changes (git diff HEAD, new files in git status --porcelain)"
fi

# the pi reviewer gets no shell, so give it the changes as a file
head_ref="$(git rev-parse -q --verify HEAD || git hash-object -t tree /dev/null)"
{
  git status --porcelain -uall
  if [ -n "$base" ]; then git diff "$base...HEAD"; fi
  git diff "$head_ref"
} > "$tmp/changes.diff"

{
  awk 'f>=2{print; next} /^---$/{f++}' .claude/agents/adversarial-reviewer.md
  printf '\nReview scope: %s\nRepository root: %s\nCopy of the change list and diff: %s\n' "$scope" "$root" "$tmp/changes.diff"
  printf 'Wait for every command you start, and write the report once, at the very end.\n'
  printf 'Do not modify files. Answer in English, exactly in the report format of the instructions.\n'
} > "$tmp/prompt.md"

model_args=()
if [ -n "${CROSS_REVIEW_MODEL:-}" ]; then model_args=(--model "$CROSS_REVIEW_MODEL"); fi

# output that only repeats the format line ("BLOCK | FIX-THEN-SHIP | SHIP") does not count as a review
is_review() { grep -qE '^#{1,3} *Verdict: *\**(BLOCK|FIX-THEN-SHIP|SHIP)\** *$' "$1" 2>/dev/null; }
hit_limit() { grep -qiE 'hit your usage limit|usage limit reached|rate_limit_exceeded|insufficient_quota' "$1"; }

run_reviewer() { # <name> <result file>. ${a[@]+...} handles empty arrays with set -u in bash 3.2
  command -v "$1" >/dev/null 2>&1 || { echo "$1 CLI not found" > "$tmp/log"; return 3; }
  case "$1" in
    codex)
      codex exec --sandbox read-only --ephemeral -C "$root" ${model_args[@]+"${model_args[@]}"} -o "$2" - \
        < "$tmp/prompt.md" > "$tmp/log" 2>&1 ;;
    grok)
      # the .grok/sandbox.toml profile blocks writes and secret reads in the kernel, so check commands run without approval
      grok --prompt-file "$tmp/prompt.md" --cwd "$root" --sandbox killerwhale-review --always-approve \
        --disable-web-search --no-memory --no-subagents --no-wait-for-background --output-format plain ${model_args[@]+"${model_args[@]}"} \
        > "$2" 2> "$tmp/log" ;;
    claude)
      # the user's and the project's settings may allow commands that write, so neither is loaded: only the denials and the
      # guard of the project are taken. The sandbox blocks writes in the kernel
      python3 - "$root" "$(git rev-parse --path-format=absolute --git-common-dir)" "$HOME" > "$tmp/settings.json" <<'EOF'
import json, sys
project = json.load(open(".claude/settings.json"))
print(json.dumps({"permissions": {"deny": project["permissions"]["deny"] + ["Bash(git * --out*)"]},
                  "hooks": {"PreToolUse": project["hooks"]["PreToolUse"]},
                  "sandbox": {"enabled": True, "failIfUnavailable": True, "allowUnsandboxedCommands": False,
                              "autoAllowBashIfSandboxed": False, "filesystem": {"denyWrite": sys.argv[1:]}}}))
EOF
      claude -p --no-session-persistence --restricted --strict-mcp-config --settings "$tmp/settings.json" --tools "Read,Grep,Glob,Bash" ${model_args[@]+"${model_args[@]}"} \
        --allowedTools "Read" "Grep" "Glob" "Bash(git diff:*)" "Bash(git status:*)" "Bash(git log:*)" "Bash(git show:*)" \
        < "$tmp/prompt.md" > "$2" 2> "$tmp/log" ;;
    pi)
      pi -p --no-session --no-extensions --tools read,grep,find,ls ${model_args[@]+"${model_args[@]}"} "@$tmp/prompt.md" \
        "Review as the attached instructions say." < /dev/null > "$2" 2> "$tmp/log" ;;
  esac
}

review() {
  out="$out_dir/$1-$(date +%Y%m%d-%H%M%S)-$$.md"   # so runs started in the same second do not mix
  run_reviewer "$1" "$out" && is_review "$out"
}

if ! review "$reviewer"; then
  if [ "$reviewer" = codex ] && [ "${CROSS_REVIEW_NO_FALLBACK:-0}" != 1 ] && hit_limit "$tmp/log"; then
    echo "codex hit its usage limit. Reviewing with grok." >&2
    model_args=()
    reviewer=grok
    review grok || { tail -40 "$tmp/log" >&2; echo "The grok review failed too. Report that the cross review could not be done." >&2; exit 1; }
  else
    tail -40 "$tmp/log" >&2
    echo "The $reviewer review failed or is not in the report format ($out). Report that the cross review could not be done." >&2
    exit 1
  fi
fi
cat "$out"
printf '\n(reviewer: %s, saved: %s)\n' "$reviewer" "$out"
