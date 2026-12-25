"""Takes the keyboard for itself, as an open menu does, and then makes the file that is its first argument."""

import pathlib
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk

# The window manager has nothing to do with it, so the window in front keeps the focus.
window = Gtk.Window(type=Gtk.WindowType.POPUP)
window.set_default_size(20, 20)
window.move(0, 0)


def hold():
    seat = Gdk.Display.get_default().get_default_seat()
    status = seat.grab(window.get_window(), Gdk.SeatCapabilities.KEYBOARD, True, None, None, None)
    if status == Gdk.GrabStatus.SUCCESS:
        pathlib.Path(sys.argv[1]).touch()
        return False
    return True


window.show_all()
GLib.timeout_add(50, hold)
# Whoever has started it may be gone, and nobody could type any more.
GLib.timeout_add_seconds(30, Gtk.main_quit)
Gtk.main()
