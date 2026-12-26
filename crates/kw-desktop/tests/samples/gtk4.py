"""A small window of GTK 4, which tells the places of its elements in another way. Its title is the first argument."""

import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gio, Gtk


def start(app):
    window = Gtk.ApplicationWindow(application=app, title=sys.argv[1], default_width=400, default_height=300)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    window.set_child(box)
    said = Gtk.Label(label="nothing yet")
    entry = Gtk.Entry(text="hello")
    button = Gtk.Button(label="Press me")
    button.connect("clicked", lambda _: said.set_text("pressed"))
    right = Gtk.GestureClick(button=3)
    right.connect("pressed", lambda *_: said.set_text("right click"))
    button.add_controller(right)
    for widget in (said, entry, button, Gtk.CheckButton(label="Agree")):
        box.append(widget)
    window.present()


sample = Gtk.Application(application_id="dev.killerwhale.sample", flags=Gio.ApplicationFlags.NON_UNIQUE)
sample.connect("activate", start)
sample.run([])
