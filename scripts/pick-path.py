#!/usr/bin/env python3
"""Pick a file or folder through the XDG Desktop Portal FileChooser.

LumeOS shell pickers use this helper so dialogs consistently match the active
portal implementation (~/.config/xdg-desktop-portal/hyprland-portals.conf).
The process stays alive on D-Bus while the dialog is open because portals
cancel pending requests when the caller disconnects.

    pick-path.py [--directory] [--multiple] [--title T] [--folder DIR] [--filter LABEL 'GLOB;GLOB']...

Prints the chosen path (with --multiple, one per line). Exit 1: cancelled. Exit 3: no file portal available.
"""
import argparse
import os
import sys

p = argparse.ArgumentParser()
p.add_argument("--directory", action="store_true", help="choose a folder, not a file")
p.add_argument("--multiple", action="store_true", help="allow choosing several")
p.add_argument("--title", default="")
p.add_argument("--folder", default="", help="folder the dialog opens in")
p.add_argument("--filter", nargs=2, action="append", default=[], metavar=("LABEL", "GLOBS"))
a = p.parse_args()

try:
    from gi.repository import Gio, GLib

    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    token = "lumepick%d" % os.getpid()
    request = "/org/freedesktop/portal/desktop/request/%s/%s" % (
        bus.get_unique_name()[1:].replace(".", "_"), token)
    loop = GLib.MainLoop()
    out = []

    def response(_c, _s, _p, _i, _n, params):
        code, res = params.unpack()
        if code == 0:
            out.extend(res.get("uris") or [])
        loop.quit()

    # Subscribed before the call, so even an instant answer can't be missed.
    bus.signal_subscribe("org.freedesktop.portal.Desktop", "org.freedesktop.portal.Request",
                         "Response", request, None, Gio.DBusSignalFlags.NONE, response)
    opts = {
        "handle_token": GLib.Variant("s", token),
        "directory": GLib.Variant("b", a.directory),
        "modal": GLib.Variant("b", False),
        "multiple": GLib.Variant("b", a.multiple),
    }
    if a.folder and os.path.isdir(a.folder):
        opts["current_folder"] = GLib.Variant("ay", os.fsencode(a.folder) + b"\0")
    if a.filter:
        filters = [(label, [(0, g.strip()) for g in globs.split(";") if g.strip()])
                   for label, globs in a.filter]
        opts["filters"] = GLib.Variant("a(sa(us))", filters)
    bus.call_sync("org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop",
                  "org.freedesktop.portal.FileChooser", "OpenFile",
                  GLib.Variant("(ssa{sv})", ("", a.title, opts)), None,
                  Gio.DBusCallFlags.NONE, -1, None)
except Exception as e:
    print("pick-path: %s" % e, file=sys.stderr)
    sys.exit(3)

loop.run()
if not out:
    sys.exit(1)
for uri in (out if a.multiple else out[:1]):
    print(Gio.File.new_for_uri(uri).get_path())
