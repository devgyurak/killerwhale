#!/bin/sh
# Runs the tests of computer use on Linux with real windows, on a screen and a session bus of their own.
# Needs Xvfb, xauth, openbox, dbus-run-session, at-spi2-core, python3-gi with GTK 3 and 4, xclip, xdotool, xmodmap, and xprop.
set -eu
cd "$(dirname "$0")/.."

if [ "${1-}" != inside ]; then
  # Nothing of the user's own session may be found, or the tests would type into it.
  unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS AT_SPI_BUS_ADDRESS
  # Built before, because the screen is only there for the tests.
  cargo test -p kw-desktop --features live-desktop --locked --no-run
  exec xvfb-run -a -s "-screen 0 1200x900x24" dbus-run-session -- "$0" inside
fi

openbox >/dev/null 2>&1 &
manager=$!
trap 'kill "$manager" 2>/dev/null || true' EXIT
# A window that is there before the window manager never gets the focus.
tries=0
until xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q 'window id'; do
  tries=$((tries + 1))
  if [ "$tries" -gt 100 ]; then
    echo "the window manager did not start" >&2
    exit 1
  fi
  sleep 0.1
done
cargo test -p kw-desktop --features live-desktop --locked --test live_linux -- --test-threads 1
