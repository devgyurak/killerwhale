"""A table with a cell that is being edited, which ends as soon as it loses the focus. Its title is the first argument."""

import sys

import gi

gi.require_version("Gtk", "3.0")
from gi.repository import GLib, Gtk

window = Gtk.Window(title=sys.argv[1], default_width=400, default_height=200)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
window.add(box)
said = Gtk.Label(label="nothing yet")
rows = Gtk.ListStore(str)
rows.append([""])
table = Gtk.TreeView(model=rows)
cell = Gtk.CellRendererText(editable=True)
cell.connect("edited", lambda _, __, text: said.set_text("wrote " + text))
cell.connect("editing-canceled", lambda _: said.set_text("the editing has ended"))
table.append_column(Gtk.TreeViewColumn("Name", cell, text=0))
box.add(said)
box.add(table)
window.connect("destroy", Gtk.main_quit)


def edit():
    if not window.is_active():
        return True
    table.set_cursor(Gtk.TreePath(0), table.get_column(0), True)
    said.set_text("editing")
    return False


GLib.timeout_add(50, edit)
window.show_all()
Gtk.main()
