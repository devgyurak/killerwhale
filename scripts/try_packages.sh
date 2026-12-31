#!/bin/sh
# Installs, updates, and removes the packages for Linux in a container that is thrown away, as root:
#   try_packages.sh <address of a server with apt/, rpm/ and their pool/> <folder with older packages> [works|refused] [name]
# With "refused" the system is too old, and has to say so. The name is that of the older package: `killerwhale` before 0.2.0. .github/workflows/release.yml does this before anything is published.
set -eu
address=$1 older=$2 expected=${3:-works} name=${4:-seiren}
if [ "$name" = killerwhale ]; then command=kw; else command=sr; fi
site=https://seiren.dev
machine=$(uname -m)

say() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }

if command -v apt-get > /dev/null; then
	export DEBIAN_FRONTEND=noninteractive
	kind=deb
	prepare() { apt-get update -q && apt-get install -yq --no-install-recommends curl ca-certificates procps; }
	install_file() { apt-get install -yq --no-install-recommends "$1"; }
	add() { sed "s#$site#$address#" > "/etc/apt/sources.list.d/$name.sources" && apt-get update -q && remembers_the_last_one; }
	# Whoever updates has the list of the older version. That of before 0.2.0 had these names, and apt accepts no others then.
	remembers_the_last_one() {
		[ "$name" = killerwhale ] || return 0
		known=$(ls /var/lib/apt/lists/*_apt_dists_stable_InRelease) || fail "apt has kept no list"
		sed -i 's/^Origin: .*/Origin: killerwhale/; s/^Label: .*/Label: killerwhale/' "$known"
		touch -d 2020-01-01 "$known"
		apt-get update -q || fail "apt refuses the new list"
	}
	update() { apt-get install -yq --no-install-recommends --only-upgrade "$name"; }
	installed() { dpkg-query -W -f '${Version}' "$1"; }
	remove() { apt-get remove -yq seiren; }
	list=apt/seiren.sources
elif command -v zypper > /dev/null; then
	kind=rpm
	prepare() { zypper -nq install --no-recommends curl shadow util-linux procps; }
	# The older one is not signed.
	install_file() { zypper -n --no-gpg-checks install --no-recommends --allow-unsigned-rpm "$1"; }
	# As users do it. It has to find what is new by itself.
	add() { sed "s#$site#$address#" > /tmp/seiren.repo && zypper -n addrepo /tmp/seiren.repo && looks_by_itself; }
	# The first look comes in any case.
	looks_by_itself() { grep -qx 'autorefresh=1' /etc/zypp/repos.d/seiren.repo || fail "zypper would never look for another version"; }
	update() { zypper -n --gpg-auto-import-keys update --no-recommends "$name"; }
	installed() { rpm -q --qf '%{version}' "$1"; }
	remove() { zypper -n remove seiren; }
	list=rpm/seiren.repo
else
	kind=rpm
	prepare() { command -v curl > /dev/null || dnf -yq install curl; dnf -yq install shadow-utils util-linux procps-ng; }
	install_file() { dnf -y --nogpgcheck --setopt=install_weak_deps=False install "$1"; }
	add() { sed "s#$site#$address#" > "/etc/yum.repos.d/$name.repo" && dnf -y --refresh makecache; }
	update() { dnf -y upgrade "$name"; }
	installed() { rpm -q --qf '%{version}' "$1"; }
	remove() { dnf -y remove seiren; }
	list=rpm/seiren.repo
fi

old=$(echo "$older/$name"-*-linux-"$machine.$kind")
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
touch "$home/.local/bin/$name"
told=$(install_file "$old" 2>&1) || fail "$told"
echo "$told" | grep "$name is also in $home/.local/bin" || fail "nothing was said about the other one: $told"
before=$(installed "$name")

say "Everything it needs is there"
for program in "$name" "$command" kw-computer; do
	if ldd "/usr/bin/$program" | grep "not found"; then fail "$program lacks a library"; fi
done
ldconfig -p | grep 'libvulkan\.so\.1' || fail "Vulkan is missing"
"$name" --version && "$command" --version && kw --version && git --version

say "Work in a terminal"
as_someone() { runuser -u someone -- env -C "$home" HOME="$home" SHELL=/bin/sh "$@"; }
as_someone sh -c 'mkdir work && cd work && git init -q && "$1" project add && "$1" terminal create -- sleep 1000' sh "$command"
sleeper=$(pgrep -u someone -x sleep) || fail "nothing runs in the terminal"

say "Update from the repository"
curl -fsS "$address/$list" | add
update
after=$(installed seiren)
echo "$before is $after now"
[ "$before" != "$after" ] || fail "it was not updated"
[ "$(pgrep -u someone -x sleep)" = "$sleeper" ] || fail "the update has ended what ran in the terminal"
as_someone sr terminal list | grep sleep || fail "the terminal is gone"
# The last two are the names of before 0.2.0.
for program in seiren sr killerwhale kw; do "$program" --version || fail "$program is not there"; done

say "Remove it"
remove
[ ! -e /usr/bin/sr ] && [ ! -L /usr/bin/kw ] && [ ! -L /usr/bin/killerwhale ] || fail "it is still there"
[ "$(pgrep -u someone -x sleep)" = "$sleeper" ] || fail "removing has ended what ran in the terminal"
# The daemon of the older one still runs, so its folder may not have moved yet.
[ -e "$home/.seiren/state.db" ] || [ -e "$home/.killerwhale/state.db" ] || fail "the data of the user is gone"
say "It works"
