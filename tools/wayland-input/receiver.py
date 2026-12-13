"""Receive touch gestures in a private, undecorated Wayland test window."""
import socket
import sys
import time

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("GdkWayland", "4.0")
from gi.repository import GdkWayland, GLib, Gtk

assert socket.gethostname() == "tapshift-input-fixture"
app_id = "waydroid.io.github.pluseight8." + sys.argv[1]
GLib.set_prgname(app_id)
loop = GLib.MainLoop()
window = Gtk.Window()
window.set_default_size(720, 460)
window.set_decorated(False)
canvas = Gtk.DrawingArea()
window.set_child(canvas)


def emit(*fields):
    print(time.monotonic_ns(), *fields, flush=True)


def ready(win):
    GdkWayland.WaylandToplevel.set_application_id(win.get_surface(), app_id)


def resized(area, width, height):
    emit("size", width, height, window.is_fullscreen())


canvas.connect("resize", resized)
gesture = Gtk.GestureDrag()
gesture.set_touch_only(True)
for event in ("drag-begin", "drag-update", "drag-end"):
    gesture.connect(event, lambda g, x, y, e=event: emit(e, round(x, 3), round(y, 3)))
canvas.add_controller(gesture)
keys = Gtk.EventControllerKey()
keys.connect("key-pressed", lambda g, key, code, mods: emit("key", code))
keys.connect("key-released", lambda g, key, code, mods: emit("release", code))
window.add_controller(keys)
window.connect("notify::is-active", lambda win, prop: emit("focus", win.is_active()))
window.connect("realize", ready)
window.present()
GLib.timeout_add_seconds(55, loop.quit)
loop.run()
