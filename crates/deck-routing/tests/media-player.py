#!/usr/bin/env python3
"""A media player for the tests: it plays a file with pw-cat and can be paused over MPRIS.

    media-player.py NAME LOG PW-CAT-ARGUMENT...

It writes "ready" to LOG once it is on the bus, and "Pause" for every request to pause, which it does
not follow. Run it only in the session of private-pipewire.sh. It needs PyGObject.
"""

import subprocess
import sys

from gi.repository import Gio, GLib, GLibUnix

INTERFACES = """
<node>
  <interface name="org.mpris.MediaPlayer2">
    <property name="Identity" type="s" access="read"/>
  </interface>
  <interface name="org.mpris.MediaPlayer2.Player">
    <method name="Pause"/>
    <property name="PlaybackStatus" type="s" access="read"/>
    <property name="CanPause" type="b" access="read"/>
  </interface>
</node>
"""

name, log, *arguments = sys.argv[1:]


def note(text):
    with open(log, "a") as file:
        print(text, file=file)


def on_call(_bus, _sender, _path, _interface, method, _parameters, invocation):
    note(method)
    invocation.return_value(None)


def on_get(_bus, _sender, _path, _interface, prop):
    return {
        "Identity": GLib.Variant("s", name),
        "PlaybackStatus": GLib.Variant("s", "Playing"),
        "CanPause": GLib.Variant("b", True),
    }[prop]


def on_bus(bus, _name):
    for interface in Gio.DBusNodeInfo.new_for_xml(INTERFACES).interfaces:
        bus.register_object("/org/mpris/MediaPlayer2", interface, on_call, on_get, None)


player = subprocess.Popen(["pw-cat", *arguments], stdin=subprocess.DEVNULL)
GLib.child_watch_add(GLib.PRIORITY_DEFAULT, player.pid, lambda *_: loop.quit())
Gio.bus_own_name(
    Gio.BusType.SESSION,
    f"org.mpris.MediaPlayer2.{name}",
    Gio.BusNameOwnerFlags.NONE,
    on_bus,
    lambda *_: note("ready"),
    lambda *_: sys.exit("the name on the bus is not to be had"),
)
loop = GLib.MainLoop()
# Killed together: its parent only knows this process.
GLibUnix.signal_add(GLib.PRIORITY_DEFAULT, 15, loop.quit)
try:
    loop.run()
finally:
    player.kill()
