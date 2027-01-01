#!/bin/sh
# Installs, updates, and removes Seiren with Homebrew. Only for a Mac that is thrown away, because it writes to
# /Applications and to the home folder:
#   try_homebrew.sh <disk image for this Mac>
# The image is not online yet, so the cask gets it from here. The release does this before anything is published.
set -eu
[ "${GITHUB_ACTIONS:-}" = true ] || { echo "error: this is only for a computer of GitHub" >&2; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
image=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ANALYTICS=1 HOMEBREW_NO_INSTALL_CLEANUP=1 HOMEBREW_NO_ENV_HINTS=1
tap=seiren/try cask=seiren/try/seiren app=/Applications/Seiren.app
work=$(mktemp -d)

say() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }

# The same programs under two versions. The other kind of Mac has an image that nobody fetches, and a checksum of its own,
# because Homebrew takes two that are the same for a mistake.
own=$(uname -m)
if [ "$own" = arm64 ]; then other=x86_64; else other=arm64; fi
list() {
	mkdir -p "$work/v$1"
	cp "$image" "$work/v$1/seiren-$1-macos-$own.dmg"
	{
		echo "$(shasum -a 256 "$image" | cut -d' ' -f1)  seiren-$1-macos-$own.dmg"
		echo "$(printf other | shasum -a 256 | cut -d' ' -f1)  seiren-$1-macos-$other.dmg"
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
"$app/Contents/MacOS/seiren" --version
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
brew list --cask --versions seiren | grep '0\.0\.2' || fail "it was not updated"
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

say "Leave the folder of another program alone"
mkdir -p "$HOME/.seiren"
[ -e "$HOME/.killerwhale" ] || ln -s .seiren "$HOME/.killerwhale"
echo theirs > "$HOME/.seiren/state.db"
brew install --cask "$cask"
brew uninstall --cask --zap "$cask"
[ "$(cat "$HOME/.seiren/state.db")" = theirs ] || fail "it was taken away"
rm "$HOME/.seiren/state.db"
# The last version under the old name takes no link for its folder.
[ ! -L "$HOME/.killerwhale" ] || rm "$HOME/.killerwhale"

say "Update from the last version under the old name"
tapped=$(brew --repository "$tap")
rm "$tapped/Casks/seiren.rb" "$tapped/cask_renames.json"
cat > "$tapped/Casks/killerwhale.rb" << EOF
cask "killerwhale" do
  version "0.1.2"
  sha256 :no_check

  url "https://github.com/devgyurak/seiren/releases/download/v0.1.2/killerwhale-0.1.2-macos-$own.dmg"
  name "killerwhale"
  desc "Work with coding agents in worktrees and terminals"
  homepage "https://seiren.dev/"

  app "killerwhale.app"
  binary "#{appdir}/killerwhale.app/Contents/MacOS/kw"
end
EOF
brew install --cask "$tap/killerwhale"
mkdir "$work/older"
(cd "$work/older" && git init -q && kw project add && kw terminal create -- sleep 2000)
sleeper=$(pgrep -f '^sleep 2000$') || fail "nothing runs in the terminal of the older one"
rm "$tapped/Casks/killerwhale.rb"
list 9.9.9
# As the window of the older one tells its user.
brew upgrade --cask killerwhale
[ -d "$app" ] && [ ! -e /Applications/killerwhale.app ] || fail "the app was not replaced"
kill -0 "$sleeper" || fail "the update has ended what ran in the terminal"
sr terminal list | grep sleep || fail "the terminal is gone"
kw --version || fail "kw is not on the path"
sr daemon stop --force || fail "the daemon does not end"
brew uninstall --cask "$cask"
say "It works"
