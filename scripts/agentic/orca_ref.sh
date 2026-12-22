#!/usr/bin/env bash
# Fetch only the needed directories of the Orca source at the pinned commit into .upstream/orca (all of it is over 240MB).
#
#   scripts/agentic/orca_ref.sh ls src/main/daemon                  # file list only (no contents fetched)
#   scripts/agentic/orca_ref.sh get src/main/daemon src/shared/pty  # fetch directories (earlier ones are kept)
set -euo pipefail
# an inherited GIT_DIR and the like would point every git command below at another repository
unset $(git rev-parse --local-env-vars)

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
      [ "$(git -C "$ref" cat-file -t "$commit:${dir%/}" 2>/dev/null)" = tree ] || { echo "Not a directory or does not exist: $dir" >&2; exit 1; }
    done
    git -C "$ref" sparse-checkout add "$@"
    git -C "$ref" checkout -q --detach "$commit"
    printf '%s\n' "${@/#/$ref/}"
    ;;
  *) usage ;;
esac
