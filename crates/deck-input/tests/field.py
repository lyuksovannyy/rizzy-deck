"""A window with a text field, for the typing tests. Prints its whole text as JSON on every change."""

import json

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402


def activate(app):
    view = Gtk.TextView()
    buffer = view.get_buffer()

    def changed(_):
        text = buffer.get_text(buffer.get_start_iter(), buffer.get_end_iter(), True)
        print(json.dumps(text), flush=True)

    buffer.connect("changed", changed)
    window = Gtk.ApplicationWindow(
        application=app, title="rizzy-deck typing test", default_width=400, default_height=200
    )
    window.set_child(view)
    window.present()
    view.grab_focus()


app = Gtk.Application(application_id="org.rizzydeck.Field")
app.connect("activate", activate)
app.run()
