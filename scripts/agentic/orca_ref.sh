#!/usr/bin/env bash
# 고정 커밋의 Orca 소스를 .upstream/orca 에 필요한 디렉터리만 받는다 (전체는 240MB 가 넘는다).
#
#   scripts/agentic/orca_ref.sh ls src/main/daemon                  # 파일 목록만 (내용은 받지 않는다)
#   scripts/agentic/orca_ref.sh get src/main/daemon src/shared/pty  # 디렉터리를 받는다 (이전에 받은 것은 유지)
set -euo pipefail

root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
pin="$root/docs/orca-upstream.toml"
value() { sed -nE "s/^$1 = \"([^\"]+)\"$/\1/p" "$pin"; }
repo="$(value repo)"
commit="$(value commit)"
ref="$root/.upstream/orca"

usage() { sed -n '4,5p' "$0" >&2; exit 2; }
[ $# -ge 2 ] || usage
action="$1"; shift

if [ ! -d "$ref/.git" ]; then
  mkdir -p "$ref"
  git -C "$ref" init -q
  git -C "$ref" remote add origin "$repo"
  git -C "$ref" config remote.origin.promisor true
  git -C "$ref" config remote.origin.partialclonefilter blob:none
  git -C "$ref" sparse-checkout init --cone
fi
if ! git -C "$ref" cat-file -e "$commit^{commit}" 2>/dev/null; then
  git -C "$ref" fetch -q --depth 1 --filter=blob:none origin "$commit"
fi

case "$action" in
  ls)
    for dir in "$@"; do git -C "$ref" ls-tree -r --name-only "$commit" -- "${dir%/}/"; done
    ;;
  get)
    for dir in "$@"; do
      [ "$(git -C "$ref" cat-file -t "$commit:${dir%/}" 2>/dev/null)" = tree ] || { echo "디렉터리가 아니거나 없다: $dir" >&2; exit 1; }
    done
    git -C "$ref" sparse-checkout add "$@"
    git -C "$ref" checkout -q --detach "$commit"
    printf '%s\n' "${@/#/$ref/}"
    ;;
  *) usage ;;
esac
