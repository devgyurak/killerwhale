#!/bin/sh
# Installs, updates, and removes killerwhale with Homebrew. Only for a Mac that is thrown away, because it writes to
# /Applications and to the home folder:
#   try_homebrew.sh <disk image for this Mac>
# The image is not online yet, so the cask gets it from here. The release does this before anything is published.
set -eu
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "error: this is only for a computer of GitHub" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
image=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ANALYTICS=1 HOMEBREW_NO_INSTALL_CLEANUP=1 HOMEBREW_NO_ENV_HINTS=1
tap=killerwhale/try cask=killerwhale/try/killerwhale app=/Applications/killerwhale.app
work=$(mktemp -d)

say() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }

# The same programs under two versions.
list() {
	mkdir -p "$work/v$1"
	sum=$(shasum -a 256 "$image" | cut -d' ' -f1)
	for machine in arm64 x86_64; do
		cp "$image" "$work/v$1/killerwhale-$1-macos-$machine.dmg"
		echo "$sum  killerwhale-$1-macos-$machine.dmg"
	done > "$work/sums"
	python3 "$here/listings.py" homebrew --version "$1" --sums "$work/sums" --out "$(brew --repository "$tap")" --releases "file://$work"
}

say "Get ready"
brew tap-new --no-git "$tap" > /dev/null
# Older ones know no such command, and ask for no trust.
brew trust "$tap" || true
list 0.0.1
brew style "$tap"

say "Install"
brew install --cask "$cask"
kw=$(command -v kw) || fail "kw is not on the path"
"$kw" --version
"$app/Contents/MacOS/killerwhale" --version
codesign --verify --strict "$app"

say "Work in a terminal"
mkdir "$work/project"
(cd "$work/project" && git init -q && kw project add && kw terminal create -- sleep 1000)
sleeper=$(pgrep -x sleep -n) || fail "nothing runs in the terminal"
mkdir -p "$HOME/.claude"
kw hooks install claude

say "Update"
list 0.0.2
brew upgrade --cask "$cask"
brew list --cask --versions killerwhale | grep '0\.0\.2' || fail "it was not updated"
kill -0 "$sleeper" || fail "the update has ended what ran in the terminal"
kw terminal list | grep sleep || fail "the terminal is gone"
grep -q "$app/Contents/MacOS/kw" "$HOME/.claude/settings.json" || fail "the hooks name another place"
[ -x "$app/Contents/MacOS/kw" ] || fail "the hooks do not find kw"

say "Remove it"
brew uninstall --cask "$cask"
[ ! -e "$app" ] || fail "it is still there"
kill -0 "$sleeper" || fail "removing has ended what ran in the terminal"
[ -e "$HOME/.killerwhale/state.db" ] || fail "the data of the user is gone"

say "Remove everything but the worktrees"
mkdir -p "$HOME/.killerwhale/worktrees/work"
brew install --cask "$cask"
kw daemon stop --force || fail "the daemon does not end"
brew uninstall --cask --zap "$cask"
[ ! -e "$HOME/.killerwhale/state.db" ] || fail "the data is still there"
[ -d "$HOME/.killerwhale/worktrees/work" ] || fail "a worktree is gone"
say "It works"
