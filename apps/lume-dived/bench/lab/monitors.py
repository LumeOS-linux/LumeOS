#!/usr/bin/env python3
"""Drags the Dive pill from one monitor to the other and back, on a private two monitor desktop.

    monitors.py --dive path/to/lume-dive

A nested lume-comp has a single output, so this one runs on a headless sway: a 1920x1200 output
and, on its right, a 4K one at scale 1.5. It uses the installed sway, or one unpacked in
~/.cache/lume-dive-bench/sway/root. Exits 1 when the pill is lost, left behind or doubled.
"""
import argparse, json, os, pathlib, shutil, socket, struct, subprocess, sys, tempfile, time

import hud
import run as lab

MONITORS = {"HEADLESS-1": (0, 1), "HEADLESS-2": (1920, 1.5)}  # left edge and scale
CONFIG = """
output HEADLESS-1 mode 1920x1200@60Hz position 0 0 scale 1 bg #2a2b2c solid_color
output HEADLESS-2 mode 3840x2160@60Hz position 1920 0 scale 1.5 bg #2a2b2c solid_color
xwayland disable
"""


class Mouse:
    """A virtual mouse (zwlr_virtual_pointer_v1), written straight on the Wayland socket."""

    def __init__(self, path):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(path)
        self.send(1, 1, struct.pack("<I", 2))  # wl_display.get_registry
        self.send(1, 0, struct.pack("<I", 3))  # wl_display.sync
        data, names, done = b"", {}, False
        while not done:
            data += self.s.recv(65536)
            while len(data) >= 8 and len(data) >= (size := struct.unpack_from("<I", data, 4)[0] >> 16):
                who, op, body = *struct.unpack_from("<IH", data), data[8:size]
                data = data[size:]
                if who == 2 and op == 0:
                    name, length = struct.unpack_from("<II", body)
                    names[body[8:8 + length - 1].decode()] = name
                done |= who == 3
        manager = b"zwlr_virtual_pointer_manager_v1\0"
        self.send(2, 0, struct.pack("<II", names[manager[:-1].decode()], len(manager)) + manager + struct.pack("<II", 1, 4))
        self.send(4, 0, struct.pack("<II", 0, 5))  # create_virtual_pointer

    def send(self, who, op, body=b""):
        self.s.sendall(struct.pack("<IHH", who, op, 8 + len(body)) + body)

    def move(self, x, y):
        """To a place of the whole desktop, 4480 x 1440."""
        now = int(time.time() * 1000) & 0xFFFFFFFF
        self.send(5, 1, struct.pack("<IIIII", now, round(x * 16), round(y * 16), 4480 * 16, 1440 * 16))
        self.send(5, 4)

    def left(self, pressed):
        self.send(5, 2, struct.pack("<III", int(time.time() * 1000) & 0xFFFFFFFF, 0x110, pressed))
        self.send(5, 4)


def drags(dive, keep, root, env, start, check):
    local = lab.CACHE / "sway/root/usr"
    sway = shutil.which("sway") or str(local / "bin/sway")
    (root / "sway.conf").write_text(CONFIG)
    start([sway, "-c", str(root / "sway.conf")], "sway", WLR_BACKENDS="headless", WLR_HEADLESS_OUTPUTS="2",
          WLR_LIBINPUT_NO_DEVICES="1", LD_LIBRARY_PATH=str(local / "lib"))
    if not lab.until(lambda: [p for p in root.glob("wayland-*") if p.suffix != ".lock"], 8):
        raise RuntimeError("sway did not start")
    env["WAYLAND_DISPLAY"] = next(p.name for p in root.glob("wayland-*") if p.suffix != ".lock")
    time.sleep(0.5)
    daemon = hud.Daemon(env["LUME_DIVE_SOCK"])
    start([dive], "dive", WAYLAND_DEBUG="client")
    lab.until(lambda: daemon.listeners, 5)
    time.sleep(1.5)
    mouse = Mouse(f"{root}/{env['WAYLAND_DISPLAY']}")

    def look(name=None):
        """Blue spots of the whole desktop, in its logical coordinates."""
        spots = []
        for output, (left, scale) in MONITORS.items():
            seen = hud.picture(env, "-o", output)
            if keep and name:
                seen.save(f"{keep}/{name} {output}.png")
            spots += [(left + x / scale, y / scale) for x, y in hud.blue_spots(seen)]
        return spots

    def drag(name, orb, dx, dy):
        x, y = orb[0] + hud.GRIP, orb[1]
        mouse.move(x, y)
        time.sleep(0.2)
        mouse.left(True)
        time.sleep(0.05)
        steps = 250
        for n in range(1, steps + 1):
            mouse.move(x + dx * n / steps, y + dy * n / steps)
            time.sleep(0.003)
        time.sleep(0.25)
        held = look(f"{name} held")
        mouse.left(False)
        time.sleep(0.3)
        mouse.move(2000, 1000)  # the cursor would cover the pill
        time.sleep(0.2)
        spots = look(name)
        moved = spots and [round(spots[0][i] - orb[i]) for i in (0, 1)]
        check(f"{name}: one pill while held", len(held) == 2, held)
        check(f"{name}: one pill at the end", len(spots) == 2, spots)
        check(f"{name}: lands under the pointer", spots and all(abs(m - w) <= 4 for m, w in zip(moved, (dx, dy))), f"moved {moved}, wanted {[dx, dy]}")
        return spots[0]

    first = look("start")
    check("one pill at the start", len(first) == 2, first)
    away = 1 if first[0][0] < 1920 else -1
    orb = drag("to the other monitor", first[0], 1500 * away, 400)
    orb = drag("and back", orb, -1500 * away, -200)
    drag("across again", orb, 1500 * away, 100)
    time.sleep(0.2)
    log = (root / "dive.log").read_text(errors="replace")
    alive = log.count(".get_layer_surface(") - len([l for l in log.splitlines() if "zwlr_layer_surface" in l and ".destroy()" in l])
    check("no surface left behind", alive == 1, f"{alive} alive")


def inside(dive, keep):
    root, started, checks, logs = pathlib.Path(tempfile.mkdtemp(prefix="dive-lab-monitors-")), [], {}, {}
    env = {k: v for k, v in lab.os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY", "LUME_COMP_SOCK", "SWAYSOCK")}
    env |= {"XDG_RUNTIME_DIR": str(root), "XDG_CONFIG_HOME": str(root), "LUME_DIVE_SOCK": f"{root}/lume-dive.sock"}

    def start(cmd, log, **extra):
        out = open(root / f"{log}.log", "wb")
        started.append(subprocess.Popen(cmd, env=env | extra, stdin=subprocess.DEVNULL, stdout=out, stderr=out))

    def check(name, ok, detail=""):
        checks[name] = "ok" if ok else f"WRONG {detail}"

    try:
        drags(dive, keep, root, env, start, check)
    except Exception as err:  # reported as a failed check
        checks["lab"] = f"WRONG {err!r}"
        logs = {p.name: p.read_text(errors="replace")[-900:] for p in root.glob("*.log")}
    finally:
        for p in reversed(started):
            p.terminate()
        time.sleep(0.4)
        for p in started:
            if p.poll() is None:
                p.kill()
    if keep:
        shutil.copy(root / "dive.log", keep)
    shutil.rmtree(root, ignore_errors=True)
    print("RESULT " + json.dumps({"checks": checks, "logs": logs}))


def main():
    if not os.uname().nodename.startswith("lumeos-"):
        sys.exit("refused: only on a test VM")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--dive", default=str(lab.HOME / ".local/bin/lume-dive"))
    ap.add_argument("--keep", help="folder for the screenshots and the Wayland log")
    ap.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    a = ap.parse_args()
    if a.inside:
        return inside(a.dive, a.keep)
    args = ["--inside", "--dive", a.dive] + (["--keep", a.keep] if a.keep else [])
    run = subprocess.run(lab.jail(__file__, *args), capture_output=True, text=True, timeout=70)
    lines = [l for l in run.stdout.splitlines() if l.startswith("RESULT ")]
    if not lines:
        sys.exit("the lab crashed:\n" + run.stderr[-1500:])
    r = json.loads(lines[-1][7:])
    for name, result in r["checks"].items():
        print(f"{name}: {result}")
    for name, text in r["logs"].items():
        print(f"--- {name}\n{text}")
    sys.exit(any(v != "ok" for v in r["checks"].values()))


if __name__ == "__main__":
    main()
