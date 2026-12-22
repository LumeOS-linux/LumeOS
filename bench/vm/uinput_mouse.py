#!/usr/bin/env python3
"""bench/vm/uinput_mouse.py: persistent uinput pointer/wheel/tablet helper on the VM.

Run under sudo as a line-delimited JSON server:
  sudo python3 uinput_mouse.py --serve

Commands on stdin (one JSON object per line):
  {"op": "abs", "x": 0.72, "y": 0.96, "steps": 8, "step_ms": 12}
  {"op": "click", "button": "left", "hold_ms": 100}   (hold_ms optional: default 80-120 ms, 0 = instant)
  {"op": "btn", "button": "left", "down": true}
  {"op": "sweep", "dx": 1.0, "dy": 0.0, "speed": 420.0, "duration": 2.0, "hold_left": false}
  {"op": "drag_abs", "x0": 0.70, "y0": 0.50, "points": [[0.82, 0.50], [0.62, 0.50]], "duration": 1.4}
  {"op": "scroll", "steps": 24, "delta": -1, "interval_ms": 25, "reverse": true}
  {"op": "quit"}

Each command writes one JSON reply on stdout with `t_first_ms` (CLOCK_MONOTONIC ms
of the first injected input event) so frame latency is measured on the exact same clock.
"""

import fcntl
import json
import math
import os
import random
import struct
import sys
import time

UI_SET_EVBIT = 0x40045564
UI_SET_KEYBIT = 0x40045565
UI_SET_RELBIT = 0x40045566
UI_SET_ABSBIT = 0x40045567
UI_DEV_CREATE = 0x5501
UI_DEV_DESTROY = 0x5502

EV_SYN = 0
EV_KEY = 1
EV_REL = 2
EV_ABS = 3

REL_X = 0
REL_Y = 1
REL_WHEEL = 8
REL_WHEEL_HI_RES = 11

ABS_X = 0
ABS_Y = 1

BTN_LEFT = 272
BTN_RIGHT = 273
BTN_MIDDLE = 274

BUTTON_MAP = {"left": BTN_LEFT, "right": BTN_RIGHT, "middle": BTN_MIDDLE}


def now_ms() -> float:
    return time.monotonic() * 1000.0


def emit(fd: int, *events: tuple[int, int, int]) -> None:
    payload = b"".join(struct.pack("qqHHi", 0, 0, t, c, int(v)) for t, c, v in events)
    payload += struct.pack("qqHHi", 0, 0, EV_SYN, 0, 0)
    os.write(fd, payload)


def create_rel_mouse() -> int:
    fd = os.open("/dev/uinput", os.O_WRONLY)
    for ev in (EV_KEY, EV_REL):
        fcntl.ioctl(fd, UI_SET_EVBIT, ev)
    for k in (*range(1, 128), BTN_LEFT, BTN_RIGHT, BTN_MIDDLE):
        fcntl.ioctl(fd, UI_SET_KEYBIT, k)
    for r in (REL_X, REL_Y, REL_WHEEL, REL_WHEEL_HI_RES):
        fcntl.ioctl(fd, UI_SET_RELBIT, r)
    # Match Logitech MX Anywhere 3 BT IDs used by the original mouse.py
    dev = struct.pack("80sHHHHi64i64i64i64i", b"lume-bench-mouse", 3, 0x046D, 0xB025, 1, 0, *([0] * 256))
    os.write(fd, dev)
    fcntl.ioctl(fd, UI_DEV_CREATE)
    return fd


def create_abs_tablet() -> int:
    fd = os.open("/dev/uinput", os.O_WRONLY)
    for ev in (EV_KEY, EV_ABS):
        fcntl.ioctl(fd, UI_SET_EVBIT, ev)
    for k in (BTN_LEFT, BTN_RIGHT, BTN_MIDDLE):
        fcntl.ioctl(fd, UI_SET_KEYBIT, k)
    for a in (ABS_X, ABS_Y):
        fcntl.ioctl(fd, UI_SET_ABSBIT, a)
    absmax = [0] * 64
    absmin = [0] * 64
    absfuzz = [0] * 64
    absflat = [0] * 64
    absmax[ABS_X] = 32767
    absmax[ABS_Y] = 32767
    dev = struct.pack(
        "80sHHHHi64i64i64i64i",
        b"lume-bench-tablet",
        3,
        0x0627,
        0x0001,
        1,
        0,
        *absmax,
        *absmin,
        *absfuzz,
        *absflat,
    )
    os.write(fd, dev)
    fcntl.ioctl(fd, UI_DEV_CREATE)
    return fd


def clamp01(v: float) -> float:
    return 0.0 if v < 0.0 else (1.0 if v > 1.0 else v)


def serve() -> int:
    rel_fd = create_rel_mouse()
    abs_fd = create_abs_tablet()
    time.sleep(0.6)  # Allow udev/libinput to register both devices once.

    cur_x, cur_y = 0.5, 0.5
    sys.stdout.write(json.dumps({"ready": True}) + "\n")
    sys.stdout.flush()

    try:
        for line in sys.stdin:
            line = line.strip()
            if not line:
                continue
            req = json.loads(line)
            op = req.get("op")

            if op == "quit":
                sys.stdout.write(json.dumps({"ok": True}) + "\n")
                sys.stdout.flush()
                break

            if op == "abs":
                tx = clamp01(float(req["x"]))
                ty = clamp01(float(req["y"]))
                steps = max(1, int(req.get("steps", 6)))
                step_s = float(req.get("step_ms", 10.0)) / 1000.0
                sx, sy = cur_x, cur_y
                t_first = None
                for i in range(1, steps + 1):
                    px = sx + (tx - sx) * i / steps
                    py = sy + (ty - sy) * i / steps
                    if t_first is None:
                        t_first = now_ms()
                    emit(abs_fd, (EV_ABS, ABS_X, int(px * 32767)), (EV_ABS, ABS_Y, int(py * 32767)))
                    if i < steps and step_s > 0:
                        time.sleep(step_s)
                cur_x, cur_y = tx, ty
                sys.stdout.write(json.dumps({"ok": True, "t_first_ms": t_first}) + "\n")
                sys.stdout.flush()

            elif op == "rel":
                dx = int(req.get("dx", 0))
                dy = int(req.get("dy", 0))
                steps = max(1, int(req.get("steps", 10)))
                sx, sy = dx // steps, dy // steps
                t_first = None
                for _ in range(steps):
                    if t_first is None:
                        t_first = now_ms()
                    emit(rel_fd, (EV_REL, REL_X, sx), (EV_REL, REL_Y, sy))
                    time.sleep(0.01)
                sys.stdout.write(json.dumps({"ok": True, "t_first_ms": t_first}) + "\n")
                sys.stdout.flush()

            elif op == "btn":
                btn = BUTTON_MAP[req.get("button", "left")]
                down = 1 if req.get("down", True) else 0
                fd = abs_fd if req.get("device") == "abs" else rel_fd
                t_first = now_ms()
                emit(fd, (EV_KEY, btn, down))
                sys.stdout.write(json.dumps({"ok": True, "t_first_ms": t_first}) + "\n")
                sys.stdout.flush()

            elif op == "click":
                btn = BUTTON_MAP[req.get("button", "left")]
                # A person holds a click 80-120 ms; an instant click passed a menu that a person cannot use.
                # "hold_ms" fixes it (0 = instant); anything else than a number in [0, 5000] is refused before pressing.
                hold = req.get("hold_ms")
                if hold is not None and (isinstance(hold, bool) or not isinstance(hold, (int, float)) or not 0 <= hold <= 5000):
                    sys.stdout.write(json.dumps({"ok": False, "error": f"click: hold_ms must be a number in [0, 5000], got {hold!r}"}) + "\n")
                    sys.stdout.flush()
                    continue
                t_first = now_ms()
                emit(abs_fd, (EV_KEY, btn, 1))
                time.sleep(random.uniform(0.08, 0.12) if hold is None else hold / 1000.0)
                emit(abs_fd, (EV_KEY, btn, 0))
                sys.stdout.write(json.dumps({"ok": True, "t_first_ms": t_first}) + "\n")
                sys.stdout.flush()

            elif op == "sweep":
                dx = float(req.get("dx", 1.0))
                dy = float(req.get("dy", 0.0))
                speed = float(req.get("speed", 420.0))
                dur = float(req.get("duration", 2.0))
                hold_left = bool(req.get("hold_left", False))
                period = float(req.get("flip_period", 0.7))
                norm = math.hypot(dx, dy) or 1.0
                ux, uy = dx / norm, dy / norm
                if hold_left:
                    emit(rel_fd, (EV_KEY, BTN_LEFT, 1))
                    time.sleep(0.08)
                rng = random.Random(3)
                t0 = time.monotonic()
                end = t0 + dur
                n = 0
                rem_x = 0.0
                rem_y = 0.0
                t_first = None
                while time.monotonic() < end:
                    n += 1
                    dt = 0.00875  # ~114 Hz MX Anywhere 3 BT cadence
                    target = t0 + n * dt
                    d = rng.random()
                    direction = 1.0 if int((n * dt) // period) % 2 == 0 else -1.0
                    rem_x += ux * speed * dt * direction
                    rem_y += uy * speed * dt * direction
                    if d < 0.08:
                        continue
                    if d < 0.5:
                        target += rng.uniform(-0.0007, 0.001)
                    sleep_for = target - time.monotonic()
                    if sleep_for > 0:
                        time.sleep(sleep_for)
                    ix, iy = int(rem_x), int(rem_y)
                    rem_x -= ix
                    rem_y -= iy
                    if ix or iy:
                        if t_first is None:
                            t_first = now_ms()
                        emit(rel_fd, (EV_REL, REL_X, ix), (EV_REL, REL_Y, iy))
                if hold_left:
                    emit(rel_fd, (EV_KEY, BTN_LEFT, 0))
                sys.stdout.write(json.dumps({"ok": True, "t_first_ms": t_first}) + "\n")
                sys.stdout.flush()

            elif op == "drag_abs":
                x0 = clamp01(float(req["x0"]))
                y0 = clamp01(float(req["y0"]))
                pts = [(x0, y0)] + [(clamp01(float(p[0])), clamp01(float(p[1]))) for p in req["points"]]
                dur = float(req.get("duration", 1.4))
                # Approach starting point smoothly before pressing left button.
                for i in range(1, 7):
                    px = (x0 - 0.015) + 0.015 * i / 6
                    emit(abs_fd, (EV_ABS, ABS_X, int(clamp01(px) * 32767)), (EV_ABS, ABS_Y, int(y0 * 32767)))
                    time.sleep(0.015)
                time.sleep(0.1)
                emit(abs_fd, (EV_KEY, BTN_LEFT, 1))
                time.sleep(0.08)
                t0 = time.monotonic()
                t_first = None
                segs = len(pts) - 1
                while True:
                    elapsed = time.monotonic() - t0
                    if elapsed >= dur:
                        break
                    s = (elapsed / dur) * segs
                    idx = min(int(s), segs - 1)
                    frac = (1.0 - math.cos(math.pi * (s - idx))) / 2.0
                    px = pts[idx][0] + (pts[idx + 1][0] - pts[idx][0]) * frac
                    py = pts[idx][1] + (pts[idx + 1][1] - pts[idx][1]) * frac
                    if t_first is None:
                        t_first = now_ms()
                    emit(abs_fd, (EV_ABS, ABS_X, int(px * 32767)), (EV_ABS, ABS_Y, int(py * 32767)))
                    time.sleep(0.008)
                emit(abs_fd, (EV_ABS, ABS_X, int(pts[-1][0] * 32767)), (EV_ABS, ABS_Y, int(pts[-1][1] * 32767)))
                time.sleep(0.06)
                emit(abs_fd, (EV_KEY, BTN_LEFT, 0))
                cur_x, cur_y = pts[-1]
                sys.stdout.write(json.dumps({"ok": True, "t_first_ms": t_first}) + "\n")
                sys.stdout.flush()

            elif op == "type_keys":
                codes = [int(c) for c in req.get("codes", [])]
                hold_s = float(req.get("hold_ms", 12.0)) / 1000.0
                gap_s = float(req.get("gap_ms", 48.0)) / 1000.0
                t_first = None
                for code in codes:
                    if t_first is None:
                        t_first = now_ms()
                    emit(rel_fd, (EV_KEY, code, 1))
                    time.sleep(hold_s)
                    emit(rel_fd, (EV_KEY, code, 0))
                    if gap_s > 0:
                        time.sleep(gap_s)
                sys.stdout.write(json.dumps({"ok": True, "t_first_ms": t_first}) + "\n")
                sys.stdout.flush()

            elif op == "scroll":
                steps = int(req.get("steps", 20))
                delta = int(req.get("delta", -1))
                interval = float(req.get("interval_ms", 25.0)) / 1000.0
                reverse = bool(req.get("reverse", True))
                seq = [delta] * steps + ([-delta] * steps if reverse else [])
                t_first = None
                for d in seq:
                    if t_first is None:
                        t_first = now_ms()
                    emit(rel_fd, (EV_REL, REL_WHEEL, d), (EV_REL, REL_WHEEL_HI_RES, d * 120))
                    time.sleep(interval)
                sys.stdout.write(json.dumps({"ok": True, "t_first_ms": t_first}) + "\n")
                sys.stdout.flush()

            else:
                sys.stdout.write(json.dumps({"ok": False, "error": f"unknown op {op}"}) + "\n")
                sys.stdout.flush()
    finally:
        for fd in (rel_fd, abs_fd):
            try:
                fcntl.ioctl(fd, UI_DEV_DESTROY)
            except OSError:
                pass
            try:
                os.close(fd)
            except OSError:
                pass
    return 0


if __name__ == "__main__":
    if "--serve" in sys.argv:
        sys.exit(serve())
    print("usage: sudo python3 uinput_mouse.py --serve", file=sys.stderr)
    sys.exit(2)
