#!/bin/sh
# Makes, installs, and removes the package for the AUR in a container with the current Arch. Needs Docker, on x86_64:
#   try_arch.sh <the archive for x86_64>
# The archive is not online yet, so makepkg gets it from here, and checks it all the same. The release does this before
# anything is published.
set -eu
if [ "${1:-}" != inside ]; then
	here=$(cd "$(dirname "$0")" && pwd)
	made=$(mktemp -d)
	trap 'rm -rf "$made"' EXIT
	trap 'exit 1' HUP INT TERM
	# Under a version of its own, because one to try, such as 1.0.0-rc.1, is not listed.
	cp "$1" "$made/killerwhale-0.0.1-linux-x86_64.tar.gz"
	sum=$(python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$1")
	for machine in x86_64 aarch64; do echo "$sum  killerwhale-0.0.1-linux-$machine.tar.gz"; done > "$made/sums"
	python3 "$here/listings.py" aur --version 0.0.1 --sums "$made/sums" --out "$made"
	docker run --rm --platform linux/amd64 -v "$here:/scripts:ro" -v "$made:/made:ro" archlinux:base-devel \
		sh /scripts/try_arch.sh inside
	exit
fi

say() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }
# The container is the sandbox.
pac() { pacman --disable-sandbox --noconfirm "$@"; }

say "Get ready"
pac -Syu --needed git fontconfig libxcb libxkbcommon libxkbcommon-x11 vulkan-icd-loader vulkan-swrast > /dev/null
useradd -m someone
cp /made/PKGBUILD /made/.SRCINFO /made/*.tar.gz /home/someone
chown -R someone /home/someone
cd /home/someone
as_someone() { runuser -u someone -- env HOME=/home/someone SHELL=/bin/sh "$@"; }

say "Make the package"
as_someone makepkg --printsrcinfo | diff .SRCINFO - || fail ".SRCINFO is not that of PKGBUILD"
as_someone makepkg
pac -U killerwhale-bin-*.pkg.tar.*

say "Everything it needs is there"
for program in killerwhale sr kw-computer; do
	if ldd "/usr/bin/$program" | grep "not found"; then fail "$program lacks a library"; fi
done
killerwhale --version && sr --version && kw --version

say "Work in a terminal, and remove it"
as_someone sh -c 'mkdir work && cd work && git init -q && sr project add && sr terminal create -- sleep 1000'
sleeper=$(pgrep -u someone -x sleep) || fail "nothing runs in the terminal"
# Its name depends on the version, and the last release is tried here as well.
data=$(as_someone sh -c 'for folder in "$HOME/.seiren" "$HOME/.killerwhale"; do if [ -e "$folder/state.db" ]; then echo "$folder"; break; fi; done')
[ -n "$data" ] || fail "there is no data"
pac -R killerwhale-bin
[ ! -e /usr/bin/sr ] && [ ! -L /usr/bin/kw ] || fail "it is still there"
[ "$(pgrep -u someone -x sleep)" = "$sleeper" ] || fail "removing has ended what ran in the terminal"
[ -e "$data/state.db" ] || fail "the data of the user is gone"
say "It works"
