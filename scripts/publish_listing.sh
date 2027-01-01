#!/bin/sh
# Brings the files of a listing into the git repository that has it, and does nothing when they are there already:
#   KEY=<private key for ssh> publish_listing.sh <folder with the files> <address of the repository> <branch> <message>
# Only the servers in assets/listings/known_hosts are trusted. Nothing is forced.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
made=$(cd "$1" && pwd) address=$2 branch=$3 message=$4
[ -n "${KEY:-}" ] || { echo "error: there is no KEY" >&2; exit 1; }
umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
printf '%s\n' "$KEY" > "$work/key"
unset KEY
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_TERMINAL_PROMPT=0
export GIT_SSH_COMMAND="ssh -F none -i '$work/key' -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile='$here/../assets/listings/known_hosts' -o GlobalKnownHostsFile=/dev/null"

# The branch may be another than the one the repository shows first. A new repository of the AUR is empty and has none.
git clone -q --no-checkout -- "$address" "$work/listing"
cd "$work/listing"
if git rev-parse -q --verify "refs/remotes/origin/$branch" > /dev/null; then
	git checkout -q --detach "refs/remotes/origin/$branch"
else
	git symbolic-ref HEAD "refs/heads/$branch"
fi
umask 022
cp -R "$made/." .
# Homebrew takes a cask that is there under its old name for another one.
if [ -e cask_renames.json ]; then rm -f Casks/killerwhale.rb; fi
git add --all
if git diff --cached --quiet; then
	echo "There is nothing new in it."
	exit 0
fi
git -c user.name=devgyurak -c user.email=devgyurak@users.noreply.github.com commit -q -m "$message"
git push -q origin "HEAD:refs/heads/$branch"
git log --oneline -1
