"""A window with one of everything, for the tests of computer use. Its title is the first argument."""

import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, Gtk

window = Gtk.Window(title=sys.argv[1])
window.set_default_size(500, 600)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
window.add(box)


def add(widget):
    box.pack_start(widget, False, False, 0)
    return widget


said = add(Gtk.Label(label="nothing yet"))

name = add(Gtk.Entry(text="hello"))
name.get_accessible().set_name("Name")
name.connect("activate", lambda entry: said.set_text("entered " + entry.get_text()))
add(Gtk.Entry(text="hunter2", visibility=False))

add(Gtk.Button(label="Press me")).connect("clicked", lambda _: said.set_text("pressed"))
add(Gtk.Button(label="Not now", sensitive=False))
add(Gtk.CheckButton(label="Agree"))
add(Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 100, 1))

rows = Gtk.ListBox()
for number in range(60):
    rows.add(Gtk.Label(label=f"Row {number}"))
scrolled = add(Gtk.ScrolledWindow())
scrolled.set_size_request(-1, 200)
scrolled.add(rows)

heard = []
canvas = add(Gtk.DrawingArea(can_focus=True))
canvas.set_size_request(-1, 60)
canvas.add_events(Gdk.EventMask.KEY_PRESS_MASK | Gdk.EventMask.BUTTON_PRESS_MASK | Gdk.EventMask.SCROLL_MASK)


def on_key(_, event):
    if event.keyval == Gdk.KEY_v and event.state & Gdk.ModifierType.CONTROL_MASK:
        said.set_text("pasted " + Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).wait_for_text())
        return True
    code = Gdk.keyval_to_unicode(event.keyval)
    if code:
        heard.append(chr(code))
        said.set_text("heard " + "".join(heard))
    return True


def on_press(area, event):
    area.grab_focus()
    said.set_text(f"button {event.button} at {event.x:.0f},{event.y:.0f}")


canvas.connect("key-press-event", on_key)
canvas.connect("button-press-event", on_press)
canvas.connect("scroll-event", lambda _, event: said.set_text("scrolled " + event.direction.value_nick))

window.connect("destroy", Gtk.main_quit)
window.show_all()
Gtk.main()
