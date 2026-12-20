#!/usr/bin/env python3
"""What the floating Dive pill costs the GPU, and whether it behaves while it moves.

    hud.py                       installed binaries, on a 4K output
    hud.py --dive path/to/lume-dive

GPU time is what the kernel charges each process (`drm-engine-gfx`), in ms per second. The daemon
is a stand-in, so the phases do not depend on a microphone or on the network.
Exits 1 when a check fails or a phase is over its budget.
"""
import argparse, ctypes, io, json, pathlib, shutil, socket, subprocess, sys, threading, time

import run as lab

P = ctypes.c_void_p

# ms of GPU per second, lume-dive alone
BUDGET = {"still": 2, "hover": 5, "drag": 40, "drag with settings": 80, "listening": 40}
GRIP = -27  # from the orb to the drag handle on its left


def gpu_ns(pid):
    """GPU time of a process. Several descriptors can share one client, which counts once."""
    clients = {}
    for info in pathlib.Path(f"/proc/{pid}/fdinfo").glob("*"):
        try:
            fields = dict(l.split(":\t", 1) for l in info.read_text().splitlines() if ":\t" in l)
        except OSError:
            continue
        if "drm-client-id" in fields:
            clients[fields["drm-client-id"]] = int(fields.get("drm-engine-gfx", "0 ns").split()[0])
    return sum(clients.values())


def vram_mb(pid):
    best = 0
    for info in pathlib.Path(f"/proc/{pid}/fdinfo").glob("*"):
        try:
            for line in info.read_text().splitlines():
                if line.startswith("drm-total-vram"):
                    best = max(best, int(line.split()[1]) // 1024)
        except OSError:
            pass
    return best


class Mouse:
    """A mouse for the private desktop, through lume-comp's input emulation (libei).

    lume-comp only hands the socket to known helpers, so this takes the name of one of them on the
    lab's own D-Bus. `dive_input` cannot drag: it puts the pointer back after every batch.
    """

    ABSOLUTE, BUTTON = 1 << 1, 1 << 5
    SEAT_ADDED, DEVICE_RESUMED = 3, 8

    def __init__(self):
        from gi.repository import Gio, GLib

        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        dbus = ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus")
        bus.call_sync(*dbus, "RequestName", GLib.Variant("(su)", ("com.system76.CosmicOSK", 4)), None, 0, 2000)
        time.sleep(0.3)
        name = "com.system76.CosmicComp"
        reply, fds = bus.call_with_unix_fd_list_sync(
            name, "/com/system76/CosmicComp/Ei", f"{name}.Ei", "GetSenderSocket", GLib.Variant("(u)", (2,)), None, 0, 2000)
        self.ei = ctypes.CDLL("libei.so.1")
        for f in ("ei_new_sender", "ei_get_event", "ei_event_get_seat", "ei_event_get_device", "ei_device_ref"):
            getattr(self.ei, f).restype = P
        self.ei.ei_now.restype = ctypes.c_uint64
        self.context, self.device = P(self.ei.ei_new_sender(None)), None
        if self.ei.ei_setup_backend_fd(self.context, fds.get(reply.unpack()[0])) != 0:
            raise RuntimeError("libei refused the socket")
        if not lab.until(self.ready, 4, 0.02):
            raise RuntimeError("no emulated mouse")
        self.ei.ei_device_start_emulating(self.device, 1)

    def ready(self):
        self.ei.ei_dispatch(self.context)
        while event := self.ei.ei_get_event(self.context):
            event = P(event)
            kind = self.ei.ei_event_get_type(event)
            if kind == self.SEAT_ADDED:
                self.ei.ei_seat_bind_capabilities(P(self.ei.ei_event_get_seat(event)), self.ABSOLUTE, self.BUTTON, None)
            elif kind == self.DEVICE_RESUMED:
                device = P(self.ei.ei_event_get_device(event))
                if self.ei.ei_device_has_capability(device, self.ABSOLUTE):
                    self.device = P(self.ei.ei_device_ref(device))
            self.ei.ei_event_unref(event)
        return self.device

    def frame(self):
        self.ei.ei_device_frame(self.device, ctypes.c_uint64(self.ei.ei_now(self.context)))
        self.ei.ei_dispatch(self.context)

    def move(self, x, y):
        self.ei.ei_device_pointer_motion_absolute(self.device, ctypes.c_double(x), ctypes.c_double(y))
        self.frame()

    def left(self, pressed):
        self.ei.ei_device_button_button(self.device, 0x110, pressed)
        self.frame()


class Daemon:
    """Stand-in for lume-dived: tells the HUD what to show and records what it asks for."""

    def __init__(self, path):
        self.asked, self.listeners = [], []
        server = socket.socket(socket.AF_UNIX)
        server.bind(path)
        server.listen()
        threading.Thread(target=self.serve, args=(server,), daemon=True).start()

    def serve(self, server):
        while True:
            client, _ = server.accept()
            op = json.loads(client.makefile().readline())["op"]
            (self.listeners if op == "subscribe" else self.asked).append(client if op == "subscribe" else op)

    def say(self, event, **fields):
        for client in self.listeners:
            client.sendall((json.dumps({"event": event} | fields) + "\n").encode())

    def status(self, listening):
        self.say("status", status={"phase": "idle", "engine": "gemini", "mode": "act", "compositor_connected": True,
                                   "lease_active": False, "voice_listening": listening})


def picture(env, *area):
    from PIL import Image

    ppm = subprocess.run(["grim", "-t", "ppm", *area, "-"], env=env, check=True, capture_output=True).stdout
    return Image.open(io.BytesIO(ppm)).convert("RGB")


def shot(env, region=None):
    return picture(env, *(["-g", "%d,%d %dx%d" % region] if region else []))


def blue_spots(image):
    """Centres of the blue things in a picture, left to right: the orb, then the microphone button."""
    small = image.resize((image.width // 2, image.height // 2))
    data, spots = small.tobytes(), []
    for n in range(0, len(data), 3):
        if data[n + 2] > 225 and data[n] < 110 and 120 < data[n + 1] < 215:
            x, y = 2 * (n // 3 % small.width), 2 * (n // 3 // small.width)
            near = next((s for s in spots if abs(s[0][0] - x) < 26 and abs(s[0][1] - y) < 26), None)
            near.append((x, y)) if near else spots.append([(x, y)])
    middle = lambda s: tuple((min(p[i] for p in s) + max(p[i] for p in s)) // 2 for i in (0, 1))
    return sorted(middle(s) for s in spots if len(s) > 12)


def inside(dive, comp, keep):
    width, height = 3840, 2160
    out = {"phases": {}, "checks": {}}
    with lab.desktop("hud", comp, width, height, fill=True) as (root, env, start):
        daemon = Daemon(env["LUME_DIVE_SOCK"])
        hud = start([dive], "dive")
        comp_pid = next(int(p) for p in subprocess.run(["pgrep", "-x", pathlib.Path(comp).name[:15]], capture_output=True, text=True).stdout.split())
        lab.until(lambda: daemon.listeners, 5)
        time.sleep(1.5)
        mouse = Mouse()

        def phase(name, seconds, step=None):
            a, b, t0 = gpu_ns(hud.pid), gpu_ns(comp_pid), time.time()
            while (now := time.time() - t0) < seconds:
                if step:
                    step(now / seconds)
                time.sleep(0.002)
            took = time.time() - t0
            out["phases"][name] = [round((gpu_ns(pid) - before) / took / 1e6, 1) for pid, before in ((hud.pid, a), (comp_pid, b))]

        def look(name=None):
            mouse.move(width / 2, height - 20)  # the cursor would cover the orb
            time.sleep(0.15)
            seen = shot(env)
            if keep and name:
                seen.save(f"{keep}/{name}.png")
            return blue_spots(seen)

        def check(name, ok, detail=""):
            out["checks"][name] = "ok" if ok else f"WRONG {detail}"

        def click(x, y, wait=0.4):
            mouse.move(x, y)
            time.sleep(0.05)
            mouse.left(True)
            time.sleep(0.05)
            mouse.left(False)
            time.sleep(wait)

        def drag(name, orb, dx, dy, handle=GRIP):
            """Drags the pill, watching its surroundings for a frame without it at both ends."""
            x, y, frames = orb[0] + handle, orb[1], []
            mouse.move(x, y)
            time.sleep(0.2)

            def watch(cx, cy, act):
                watching = threading.Thread(target=lambda: [frames.append(shot(env, (cx - 100, cy - 60, 400, 120))) for _ in range(12)])
                watching.start()
                act()
                watching.join()

            def grab():
                mouse.left(True)
                for n in range(1, 41):
                    time.sleep(0.004)
                    mouse.move(x + n, y)

            watch(*orb, grab)
            phase(name, 2, lambda t: mouse.move(x + 40 + (dx - 40) * t, y + dy * t))
            mouse.move(x + dx, y + dy)
            time.sleep(0.2)
            if keep:
                shot(env).save(f"{keep}/{name} held.png")
            watch(orb[0] + dx, orb[1] + dy, lambda: mouse.left(False))
            holes = sum(not blue_spots(f) for f in frames)
            check(f"{name}: never disappears", not holes, f"missing in {holes} of {len(frames)} frames")
            spots = look(name)
            moved = spots and [spots[0][i] - orb[i] for i in (0, 1)]
            check(f"{name}: follows the pointer", spots and all(abs(m - w) <= 4 for m, w in zip(moved, (dx, dy))), f"moved {moved}, wanted {[dx, dy]}")
            check(f"{name}: one pill", len(spots) == len(first), f"{spots}")
            return spots[0]

        first = look("pill")
        out["vram_mb"] = vram_mb(hud.pid)
        orb = first[0]
        phase("still", 2)
        phase("hover", 2, lambda t: mouse.move(orb[0] + GRIP + 60 * t, orb[1] + 4 * t))
        orb = drag("drag", orb, -900, 1100)
        phase("still after", 1.5)
        # The surface the pill landed in must take the pointer too, and the corner must not clip it.
        orb = drag("drag to the edge", orb, -860, -500)
        orb = drag("drag by the orb", orb, 1600, -300, handle=0)
        check("drag by the orb is not a click", "voice_toggle" not in daemon.asked, daemon.asked)
        click(*orb)
        check("click on the orb toggles the voice", daemon.asked.count("voice_toggle") == 1, daemon.asked)

        mic = look()[1]
        click(mic[0] + 30, mic[1], 0.8)
        check("settings open", len(look("settings")) >= len(first))
        orb = drag("drag with settings", orb, 300, 200)
        mic = look()[1]
        click(mic[0] + 30, mic[1], 0.8)
        check("settings close", len(look("closed")) == len(first))

        daemon.status(True)
        time.sleep(0.5)
        phase("listening", 2, lambda t: daemon.say("voice_level", level=0.5) if int(t * 1000) % 50 == 0 else None)
        look("listening")
        daemon.status(False)

        box = {"kind": "highlight_box", "id": "a", "x": 400, "y": 300, "width": 300, "height": 90, "label": "Target", "color": "cyan"}
        cursor = {"kind": "ghost_cursor", "id": "b", "x": 520, "y": 350, "label": "Acting", "clicking": True, "color": "cyan"}
        daemon.say("overlay_updated", items=[box, cursor])
        time.sleep(0.6)
        phase("guiding", 1.5)
        check("guides show", any(x < 800 and y < 500 for x, y in look("guide")) or keep is None)
        daemon.say("overlay_updated", items=[])
        time.sleep(2.2)
        phase("still at the end", 1.5)

        daemon.say("hud_visibility", visible=False)
        time.sleep(0.5)
        check("hides", not look())
        t0 = time.time()
        daemon.say("hud_visibility", visible=True)
        here = (int(orb[0]) - 100, int(orb[1]) - 60, 400, 120)
        shown = lab.until(lambda: blue_spots(shot(env, here)), 2, 0)
        out["show_ms"] = round((time.time() - t0) * 1000)
        check("shows again in the same place", shown, look())
        out["vram_end_mb"] = vram_mb(hud.pid)
        out["log"] = (root / "dive.log").read_text()[-6000:]
    shutil.rmtree(root, ignore_errors=True)
    print("RESULT " + json.dumps(out))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--dive", default=str(lab.HOME / ".local/bin/lume-dive"))
    ap.add_argument("--comp", default=str(lab.HOME / ".local/bin/lume-comp"))
    ap.add_argument("--keep", help="folder for the screenshots")
    ap.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    a = ap.parse_args()
    if a.inside:
        return inside(a.dive, a.comp, a.keep)
    args = ["--inside", "--dive", a.dive, "--comp", a.comp] + (["--keep", a.keep] if a.keep else [])
    run = subprocess.run(lab.jail(__file__, *args), capture_output=True, text=True, timeout=120)
    lines = [l for l in run.stdout.splitlines() if l.startswith("RESULT ")]
    if not lines:
        sys.exit("the lab crashed:\n" + run.stderr[-1500:])
    r = json.loads(lines[-1][7:])
    print(f"{'phase':<20}{'lume-dive':>12}{'lume-comp':>12}   GPU ms per second")
    failed = []
    for name, (own, comp) in r["phases"].items():
        budget = BUDGET.get(name, BUDGET["still"] if "still" in name else BUDGET["drag"] if "drag" in name else 1e9)
        failed += [f"{name} over budget"] * (own > budget)
        print(f"{name:<20}{own:>12}{comp:>12}{'   OVER' if own > budget else ''}")
    print(f"video memory of lume-dive: {r['vram_mb']} MB, {r['vram_end_mb']} MB at the end; shows in {r['show_ms']} ms")
    for name, result in r["checks"].items():
        failed += [name] * (result != "ok")
        print(f"{name}: {result}")
    if failed and r["log"]:
        print("\n".join(l for l in r["log"].splitlines() if "ERROR" in l or "WARN" in l or "panic" in l))
    print("FAILED: " + ", ".join(failed) if failed else "passed")
    sys.exit(bool(failed))


if __name__ == "__main__":
    main()
