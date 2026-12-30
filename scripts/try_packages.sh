#!/bin/sh
# Installs, updates, and removes the packages for Linux in a container that is thrown away, as root:
#   try_packages.sh <address of a server with apt/, rpm/ and their pool/> <folder with older packages> [refused]
# With "refused" the system is too old, and has to say so. .github/workflows/release.yml does this before anything is published.
set -eu
address=$1 older=$2 expected=${3:-works}
site=https://killerwhale.devgyurak.com
machine=$(uname -m)

say() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }

if command -v apt-get > /dev/null; then
	export DEBIAN_FRONTEND=noninteractive
	kind=deb
	prepare() { apt-get update -q && apt-get install -yq --no-install-recommends curl ca-certificates procps; }
	install_file() { apt-get install -yq --no-install-recommends "$1"; }
	add() { sed "s#$site#$address#" > /etc/apt/sources.list.d/killerwhale.sources && apt-get update -q; }
	update() { apt-get install -yq --no-install-recommends --only-upgrade killerwhale; }
	installed() { dpkg-query -W -f '${Version}' killerwhale; }
	remove() { apt-get remove -yq killerwhale; }
	list=apt/killerwhale.sources
elif command -v zypper > /dev/null; then
	kind=rpm
	prepare() { zypper -nq install --no-recommends curl shadow util-linux procps; }
	# The older one is not signed.
	install_file() { zypper -n --no-gpg-checks install --no-recommends --allow-unsigned-rpm "$1"; }
	# As users do it. It has to find what is new by itself.
	add() { sed "s#$site#$address#" > /tmp/killerwhale.repo && zypper -n addrepo /tmp/killerwhale.repo && looks_by_itself; }
	# The first look comes in any case.
	looks_by_itself() { grep -qx 'autorefresh=1' /etc/zypp/repos.d/killerwhale.repo || fail "zypper would never look for another version"; }
	update() { zypper -n --gpg-auto-import-keys update --no-recommends killerwhale; }
	installed() { rpm -q --qf '%{version}' killerwhale; }
	remove() { zypper -n remove killerwhale; }
	list=rpm/killerwhale.repo
else
	kind=rpm
	prepare() { command -v curl > /dev/null || dnf -yq install curl; dnf -yq install shadow-utils util-linux procps-ng; }
	install_file() { dnf -y --nogpgcheck --setopt=install_weak_deps=False install "$1"; }
	add() { sed "s#$site#$address#" > /etc/yum.repos.d/killerwhale.repo && dnf -y --refresh makecache; }
	update() { dnf -y upgrade killerwhale; }
	installed() { rpm -q --qf '%{version}' killerwhale; }
	remove() { dnf -y remove killerwhale; }
	list=rpm/killerwhale.repo
fi

old=$(echo "$older"/killerwhale-*-linux-"$machine.$kind")
[ -f "$old" ] || fail "there is no older package for this computer"

if [ "$expected" = refused ]; then
	say "Installing says that the system is too old"
	if told=$(install_file "$old" 2>&1); then fail "it was installed"; fi
	echo "$told" | grep -E 'GLIBC_2\.35|libc6 \(>= 2\.35\)' || fail "it was refused for another reason: $told"
	exit 0
fi

say "Get ready"
prepare > /dev/null

say "Install the older one, next to one that was unpacked by hand"
useradd -m someone
home=$(getent passwd someone | cut -d: -f6)
mkdir -p "$home/.local/bin"
touch "$home/.local/bin/killerwhale"
told=$(install_file "$old" 2>&1) || fail "$told"
echo "$told" | grep "killerwhale is also in $home/.local/bin" || fail "nothing was said about the other one: $told"
before=$(installed)

say "Everything it needs is there"
for program in killerwhale sr kw-computer; do
	if ldd "/usr/bin/$program" | grep "not found"; then fail "$program lacks a library"; fi
done
ldconfig -p | grep 'libvulkan\.so\.1' || fail "Vulkan is missing"
killerwhale --version && sr --version && kw --version && git --version

say "Work in a terminal"
as_someone() { runuser -u someone -- env -C "$home" HOME="$home" SHELL=/bin/sh "$@"; }
as_someone sh -c 'mkdir work && cd work && git init -q && sr project add && sr terminal create -- sleep 1000'
sleeper=$(pgrep -u someone -x sleep) || fail "nothing runs in the terminal"

say "Update from the repository"
curl -fsS "$address/$list" | add
update
after=$(installed)
echo "$before is $after now"
[ "$before" != "$after" ] || fail "it was not updated"
[ "$(pgrep -u someone -x sleep)" = "$sleeper" ] || fail "the update has ended what ran in the terminal"
as_someone sr terminal list | grep sleep || fail "the terminal is gone"

say "Remove it"
remove
[ ! -e /usr/bin/sr ] && [ ! -L /usr/bin/kw ] || fail "it is still there"
[ "$(pgrep -u someone -x sleep)" = "$sleeper" ] || fail "removing has ended what ran in the terminal"
# The daemon of the older one still runs, so its folder may not have moved yet.
[ -e "$home/.seiren/state.db" ] || [ -e "$home/.killerwhale/state.db" ] || fail "the data of the user is gone"
say "It works"
