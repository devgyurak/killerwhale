#!/bin/sh
# Tries the packages for Linux in each of the systems they are for, and in two that are too old. Needs Docker:
#   try_everywhere.sh <folder that repositories.py has made> <folder with older packages> [image]...
# The older ones are called seiren, or killerwhale as before 0.2.0. With both, each is updated in a container of its own.
# What happens in each of them: try_packages.sh.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
made=$(cd "$1" && pwd) older=$(cd "$2" && pwd)
shift 2
[ $# -gt 0 ] || set -- ubuntu:22.04 ubuntu:24.04 debian:12 debian:13 fedora:latest opensuse/tumbleweed:latest opensuse/leap:16.0 \
	debian:11 almalinux:9

work=$(mktemp -d)
name=kwtry-$$
finish() {
	# Whatever is not there needs no end.
	docker rm -f "$name-server" "$name" > /dev/null 2>&1 || true
	docker network rm "$name" > /dev/null 2>&1 || true
	rm -rf "$work"
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

# As the site and its _redirects.
cp -R "$made/lists/." "$work"
for package in "$made"/packages/*; do
	case $package in *.deb) kind=apt ;; *) kind=rpm ;; esac
	version=${package##*/}
	version=${version#*-}
	mkdir -p "$work/$kind/pool/${version%-linux-*}"
	cp "$package" "$work/$kind/pool/${version%-linux-*}/"
done
docker network create "$name" > /dev/null
docker run -d --rm --name "$name-server" --network "$name" -v "$work:/served:ro" -w /served python:3.13-slim \
	python -m http.server 8000 > /dev/null

failed=
for image; do
	case $image in debian:11 | almalinux:9) expected=refused ;; *) expected=works ;; esac
	for from in seiren killerwhale; do
		# Nothing in the folder has that name.
		ls "$older/$from"-* > /dev/null 2>&1 || continue
		if docker run --rm --name "$name" --network "$name" -v "$here:/scripts:ro" -v "$older:/older:ro" "$image" \
			sh /scripts/try_packages.sh "http://$name-server:8000" /older "$expected" "$from" > "$work/log" 2>&1; then
			echo "ok      $image ($expected, from $from)"
		else
			echo "FAILED  $image ($expected, from $from)"
			tail -40 "$work/log"
			failed=yes
		fi
	done
done
[ -z "$failed" ]
