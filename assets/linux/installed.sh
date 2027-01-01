#!/bin/sh
# Runs after the package of a Linux system was installed or updated. One that was unpacked by hand is found first. Whoever
# installs is often somebody else by then, such as root, so the homes of all who log in are looked at.
look() {
	# The second name is that of before 0.2.0.
	for name in seiren killerwhale; do
		if [ -e "$1/bin/$name" ]; then
			echo "$name is also in $1/bin, unpacked by hand. That one starts instead of this one, and gets no updates."
			echo "To have only this one, delete seiren, killerwhale, sr, kw, and kw-computer there, and seiren.desktop and killerwhale.desktop in $1/share/applications."
			return
		fi
	done
}
look /usr/local
# Whoever has asked for it may have an account that is not in the file.
{
	cat /etc/passwd
	getent passwd "${SUDO_USER:-}"
	getent passwd "${PKEXEC_UID:-}"
} 2> /dev/null | sort -u | while IFS=: read -r _ _ id _ _ home _; do
	if [ "$id" -ge 1000 ] 2> /dev/null && [ "$id" -lt 60000 ] && [ -n "$home" ]; then look "$home/.local"; fi
done
exit 0
