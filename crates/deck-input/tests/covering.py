"""A window that covers its screen in several ways, for the test of full-screen windows. Every line on the
input is what to do next."""

import sys

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402


def activate(app):
    window = Gtk.ApplicationWindow(
        application=app, title="small", default_width=400, default_height=200
    )
    screen = Gdk.Display.get_default().get_monitors()[0].get_geometry()

    def borderless(decorated):
        # A window keeps its size once it is open.
        window.set_visible(False)
        window.set_decorated(decorated)
        # KWin maximizes an X11 window of this size if it can be resized. Those of games cannot.
        window.set_resizable(decorated)
        size = (-1, -1) if decorated else (screen.width, screen.height)
        window.set_size_request(*size)
        window.present()

    steps = {
        "fullscreen": window.fullscreen,
        "unfullscreen": window.unfullscreen,
        "maximize": window.maximize,
        "unmaximize": window.unmaximize,
        "borderless": lambda: borderless(False),
        "small": lambda: borderless(True),
    }

    def step(channel, _):
        line = channel.readline().strip()
        if not line:
            app.quit()
            return False
        steps[line]()
        window.set_title(line)
        return True

    GLib.io_add_watch(sys.stdin, GLib.IO_IN | GLib.IO_HUP, step)
    window.present()


app = Gtk.Application(application_id="org.rizzydeck.Covering")
app.connect("activate", activate)
app.run()
