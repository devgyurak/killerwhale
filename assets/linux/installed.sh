#!/bin/sh
# Runs after the package of a Linux system was installed or updated. One that was unpacked by hand is found first.
home=$(getent passwd "${SUDO_USER:-}" 2>/dev/null | cut -d: -f6)
for folder in "${home:+$home/.local}" /usr/local; do
	if [ -n "$folder" ] && [ -e "$folder/bin/killerwhale" ]; then
		echo "killerwhale is also in $folder/bin, unpacked by hand. That one starts instead of this one, and gets no updates."
		echo "To have only this one, delete killerwhale, kw, and kw-computer there, and $folder/share/applications/killerwhale.desktop."
	fi
done
exit 0
