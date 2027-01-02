"""Drive the isolated Xvfb screen created by check-ssh.sh."""
import ctypes
import os
from pathlib import Path
import time

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkX11", "3.0")
from gi.repository import Gdk, GdkX11, GLib, Gtk

fixture = Path("/tmp/fixture")
if os.getuid() != 65534 or not Path("/run/helper-response.py").exists():
    raise SystemExit("Requires the isolated SSH test namespace")

deadline = time.monotonic() + 90
while not (fixture / "gestures").exists():
    if time.monotonic() > deadline:
        raise SystemExit("Missing terminal fixture")
    time.sleep(0.1)

x11 = ctypes.CDLL("libX11.so.6")
xtest = ctypes.CDLL("libXtst.so.6")
x11.XOpenDisplay.restype = ctypes.c_void_p
display = ctypes.c_void_p(x11.XOpenDisplay(None))
if not display:
    raise SystemExit("Missing Xvfb display")

x11.XDefaultRootWindow.restype = ctypes.c_ulong
root = ctypes.c_ulong(x11.XDefaultRootWindow(display))
parent = ctypes.c_ulong()
children = ctypes.POINTER(ctypes.c_ulong)()
count = ctypes.c_uint()
if not x11.XQueryTree(display, root, ctypes.byref(root), ctypes.byref(parent),
                      ctypes.byref(children), ctypes.byref(count)):
    raise SystemExit("Cannot read Xvfb windows")
windows = []
for xid in children[:count.value]:
    w = GdkX11.X11Window.foreign_new_for_display(Gdk.Display.get_default(), xid)
    if w and w.is_visible() and w.get_width() >= 400 and w.get_height() >= 300:
        windows.append(w)
x11.XFree(children)
if len(windows) != 1:
    raise SystemExit("Expected one desktop window")
desktop = windows[0]
_, left, top = desktop.get_origin()
x11.XSetInputFocus(display, ctypes.c_ulong(desktop.get_xid()), 2, 0)
x11.XFlush(display)
time.sleep(0.2)
for key, down in [(Gdk.KEY_Control_L, 1), (Gdk.KEY_v, 1),
                  (Gdk.KEY_v, 0), (Gdk.KEY_Control_L, 0)]:
    code = x11.XKeysymToKeycode(display, key)
    xtest.XTestFakeKeyEvent(display, code, down, 0)
x11.XFlush(display)

while not (fixture / "drag").exists():
    if time.monotonic() > deadline:
        raise SystemExit("Missing paste acknowledgement")
    time.sleep(0.1)

source = Gtk.Window(type=Gtk.WindowType.POPUP)
source.move(10, 10)
source.set_default_size(110, 75)
source.drag_source_set(Gdk.ModifierType.BUTTON1_MASK,
                       [Gtk.TargetEntry.new("text/uri-list", 0, 0)], Gdk.DragAction.COPY)
source.connect("drag-data-get", lambda widget, context, data, info, stamp:
               data.set_uris([(fixture / "sample.png").as_uri()]))
source.connect("drag-end", lambda *_: Gtk.main_quit())
source.show_all()


def drag():
    x = left + desktop.get_width() // 2
    y = top + desktop.get_height() // 2
    xtest.XTestFakeMotionEvent(display, 0, 45, 45, 0)
    xtest.XTestFakeButtonEvent(display, 1, 1, 100)
    for step in range(1, 16):
        xtest.XTestFakeMotionEvent(display, 0, 45 + (x - 45) * step // 15,
                                   45 + (y - 45) * step // 15, 40)
    xtest.XTestFakeButtonEvent(display, 1, 0, 300)
    x11.XFlush(display)
    return False


GLib.timeout_add(200, drag)
GLib.timeout_add_seconds(8, Gtk.main_quit)
Gtk.main()
