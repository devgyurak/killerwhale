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

# The same programs under two versions. The other kind of Mac has an image that nobody fetches, and a checksum of its own,
# because Homebrew takes two that are the same for a mistake.
own=$(uname -m)
if [ "$own" = arm64 ]; then other=x86_64; else other=arm64; fi
list() {
	mkdir -p "$work/v$1"
	cp "$image" "$work/v$1/killerwhale-$1-macos-$own.dmg"
	{
		echo "$(shasum -a 256 "$image" | cut -d' ' -f1)  killerwhale-$1-macos-$own.dmg"
		echo "$(printf other | shasum -a 256 | cut -d' ' -f1)  killerwhale-$1-macos-$other.dmg"
	} > "$work/sums"
	python3 "$here/listings.py" homebrew --version "$1" --sums "$work/sums" --out "$(brew --repository "$tap")" --releases "file://$work"
}

say "Get ready"
brew tap-new --no-git "$tap" > /dev/null
# Older ones know no such command, and ask for no trust.
brew trust "$tap" || true
list 0.0.1
# With the whole tap it would build shellcheck first, which takes longer than all the rest on a Mac with Intel.
brew style --cask "$cask"

say "Install"
brew install --cask "$cask"
sr=$(command -v sr) || fail "sr is not on the path"
"$sr" --version
# The name before 0.2.0, which scripts of the user and older hooks have.
kw --version || fail "kw is not on the path"
"$app/Contents/MacOS/killerwhale" --version
codesign --verify --strict "$app"

say "Work in a terminal"
mkdir "$work/project"
(cd "$work/project" && git init -q && sr project add && sr terminal create -- sleep 1000)
sleeper=$(pgrep -f '^sleep 1000$') || fail "nothing runs in the terminal"
mkdir -p "$HOME/.claude"
sr hooks install claude

say "Update"
list 0.0.2
brew upgrade --cask "$cask"
brew list --cask --versions killerwhale | grep '0\.0\.2' || fail "it was not updated"
kill -0 "$sleeper" || fail "the update has ended what ran in the terminal"
sr terminal list | grep sleep || fail "the terminal is gone"
grep -q "$app/Contents/MacOS/sr" "$HOME/.claude/settings.json" || fail "the hooks name another place"
[ -x "$app/Contents/MacOS/sr" ] || fail "the hooks do not find sr"
[ -x "$app/Contents/MacOS/kw" ] || fail "older hooks do not find kw"

# Its name depends on the version, and the last release is tried here as well.
data="$HOME/.seiren"
[ -e "$data/state.db" ] || data="$HOME/.killerwhale"

say "Remove it"
brew uninstall --cask "$cask"
[ ! -e "$app" ] || fail "it is still there"
kill -0 "$sleeper" || fail "removing has ended what ran in the terminal"
[ -e "$data/state.db" ] || fail "the data of the user is gone"

say "Remove everything but the worktrees"
mkdir -p "$data/worktrees/work"
# Only a backup of the settings makes this one.
mkdir -p "$data/backup.git"
# Only a limit of GitHub makes this one.
echo 4102444800000 > "$data/release-limit"
brew install --cask "$cask"
sr daemon stop --force || fail "the daemon does not end"
brew uninstall --cask --zap "$cask"
[ -d "$data/worktrees/work" ] || fail "a worktree is gone"
# The locks and the socket stay: without them nobody finds a daemon that still runs, nor its agents.
more=$(find "$data" -mindepth 1 -maxdepth 1 ! -name worktrees ! -name daemon.sock ! -name '*.lock')
[ -z "$more" ] || fail "there is still more: $more"
say "It works"
