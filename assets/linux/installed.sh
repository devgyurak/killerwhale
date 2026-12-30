#!/bin/sh
# Runs after the package of a Linux system was installed or updated. One that was unpacked by hand is found first. Whoever
# installs is often somebody else by then, such as root, so the homes of all who log in are looked at.
look() {
	if [ -e "$1/bin/killerwhale" ]; then
		echo "killerwhale is also in $1/bin, unpacked by hand. That one starts instead of this one, and gets no updates."
		echo "To have only this one, delete killerwhale, sr, kw, and kw-computer there, and $1/share/applications/killerwhale.desktop."
	fi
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
