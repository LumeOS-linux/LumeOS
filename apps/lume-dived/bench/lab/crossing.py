#!/usr/bin/env python3
"""Esc twice around the moment a request is sent, on the hardware keyboard of a test VM.

    crossing.py <lume-dived> --plan 'think:8:0:100,text:8:0:100,ctrl:5:-120:-20,wait:10:200:2600' --keep <folder>

Each part of the plan is kind:shots:from:to, with the first Esc from..to ms after the request. The keys come from
the host, some 200 ms after `NOW esc`, so the request is sent that long later, less what is wanted: where each shot
really fell is read from the clocks, never from the plan. They are all of this machine:
  sent    `prompt.received` in the trace of the daemon;
  esc     the kernel's time of the key press, which lume-comp gets right after (it writes down none itself);
  lease   when the event stream of lume-comp told of it.
Kinds: `think` a model that takes 3 s, `text` and `scroll` one that answers at once, `reflex` no model at all,
`wait` a model that takes 4 s, `ctrl` like think, for keys that come before the request.
A shot fails when something of the request still happens after the second Esc, or the turn goes on.
"""
import argparse, json, os, pathlib, random, shutil, socket, statistics, subprocess, sys, tempfile, threading, time

import arena as lab
import jail
import out_of_use
import physical
from cases import LETTERS

EVDEV = r'''
import glob, os, select, struct, sys
files = {os.open(p, os.O_RDONLY | os.O_NONBLOCK): p for p in glob.glob("/dev/input/event*")}
print("ready", len(files), flush=True)
while True:
    for f in select.select(list(files), [], [])[0]:
        data = os.read(f, 24 * 64)
        for i in range(0, len(data), 24):
            sec, usec, kind, code, value = struct.unpack_from("qqHHi", data, i)
            if (kind, code, value) == (1, 1, 1):
                print(sec + usec / 1e6, flush=True)
'''
SCRIPTS = {
    "think": lambda n: [{"think": 3, "act": [{"type": "click", "name": "Segundo carimbo"}]}],
    "wait": lambda n: [{"think": 4, "act": [{"type": "click", "name": "Segundo carimbo"}]}],
    "ctrl": lambda n: [{"think": 3, "act": [{"type": "click", "name": "Segundo carimbo"}]}],
    "text": lambda n: [{"act": [{"type": "type_text", "name": "Anotação", "text": f"{n} " + LETTERS[:2100]}]}, {"act": [{"type": "click", "name": "Segundo carimbo"}]}],
    "scroll": lambda n: [{"act": [{"type": "scroll", "to": "end", "speed": "slow"}]}, {"act": [{"type": "click", "name": "Segundo carimbo"}]}],
    "reflex": lambda n: [],
}
LONG_PAGE = {"scroll", "reflex"}


class Room:
    """One browser and one daemon for many shots."""

    def __init__(self, dived, long):
        self.root = root = pathlib.Path(tempfile.mkdtemp(prefix="dive-crossing-"))
        self.settings = pathlib.Path.home() / ".config/lumeos/dive.json"
        self.before = self.settings.read_bytes() if self.settings.exists() else None
        self.started, self.leases = [], []
        self.env = os.environ | {"XDG_STATE_HOME": str(root / "state"), "LUME_DIVE_SOCK": str(root / "lume-dive.sock"), "RUST_LOG": "info"}
        (root / "state").mkdir()
        self.web = lab.Web(root)
        bin = lab.programs(root, self.web, False)
        keep = pathlib.Path.home() / ".cache/f89-keep"
        if not shutil.which("grim"):
            (bin / "grim").write_text(f"#!/bin/sh\nLD_LIBRARY_PATH={keep / 'libs'} exec {keep / 'tools/bin/grim'} \"$@\"\n")
            (bin / "grim").chmod(0o755)
        self.env["PATH"] = f"{bin}:{self.env['PATH']}"
        subprocess.run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set",
                        "org.a11y.Status", "IsEnabled", "<true>"], env=self.env, capture_output=True)
        stub = bin / "stub"
        stub.write_text(f"#!/bin/sh\nexport BENCH_SCRIPT={root / 'script.json'}\nexec python3 {physical.HERE / 'stub_claude.py'}\n")
        stub.chmod(0o755)
        self.script([])
        self.settings.parent.mkdir(parents=True, exist_ok=True)
        self.settings.write_text(json.dumps(jail.ON | {"engine": "claude", "claude_bin": str(stub)}))
        self.start([str(bin / "google-chrome-stable"), "http://app.test/stop.html" + ("?long=1" if long else "")], "chrome")
        if not lab.until(lambda: self.web.of("load"), 30):
            raise RuntimeError("the page did not open")
        time.sleep(2)
        self.start([dived], "dived")
        if not lab.until((root / "lume-dive.sock").exists, 8):
            raise RuntimeError("lume-dived did not start")
        time.sleep(3)
        self.ears = lab.Ears(root / "lume-dive.sock")
        self.comp = socket.socket(socket.AF_UNIX)
        self.comp.connect(os.environ.get("LUME_COMP_SOCK") or f"{os.environ['XDG_RUNTIME_DIR']}/lume-comp.sock")
        self.comp.sendall(b'{"op":"subscribe"}\n')
        threading.Thread(target=self.follow, daemon=True).start()

    def follow(self):
        try:
            for line in self.comp.makefile():
                if '"dive' in line:
                    self.leases.append((time.time(), json.loads(line)))
        except (OSError, ValueError):
            pass

    def start(self, cmd, log):
        out = open(self.root / f"{log}.log", "wb")
        self.started.append(subprocess.Popen(cmd, env=self.env, stdin=subprocess.DEVNULL, stdout=out, stderr=out, start_new_session=True))

    def script(self, turns):
        (self.root / "script.at").unlink(missing_ok=True)
        (self.root / "script.json").write_text(json.dumps(turns))

    def trace(self):
        return [json.loads(l) for f in sorted((self.root / "state").glob("lumeos/dive/trace-*.jsonl")) for l in open(f) if l.endswith("\n")]

    def close(self, keep):
        if keep:
            kept = pathlib.Path(keep) / f"{time.strftime('%m%d-%H%M%S')}-crossing"
            kept.mkdir(parents=True)
            for f in [*(self.root / "state").glob("lumeos/dive/trace-*.jsonl"), self.root / "dived.log"]:
                shutil.copy(f, kept)
            (kept / "page-events.json").write_text(json.dumps(self.web.events, ensure_ascii=False))
            (kept / "leases.json").write_text(json.dumps(self.leases))
        for p in reversed(self.started):
            p.terminate()
        time.sleep(1)
        subprocess.run(["pkill", "-f", str(self.root / "chrome")])
        self.comp.close()
        self.web.server.shutdown()
        self.settings.write_bytes(self.before) if self.before is not None else self.settings.unlink(missing_ok=True)
        shutil.rmtree(self.root, ignore_errors=True)


def clock(event):
    import datetime
    return datetime.datetime.fromisoformat(event["ts"]).timestamp()


def shoot(room, kind, number, wanted, lag, presses):
    room.script(SCRIPTS[kind](number))
    room.ears.ended = None
    room.web.events.clear()
    skip, had, leased = len(room.trace()), len(presses), len(room.leases)
    text = "rola devagar até o fim" if kind == "reflex" else "faça o roteiro"
    answer = {}

    def send():
        answer.update(lab.ask(room.root / "lume-dive.sock", op="prompt", text=text, mode="act"))

    now = time.time()
    if wanted <= lag:
        print("NOW esc", flush=True)
        time.sleep(max(0, now + (lag - wanted) / 1000 - time.time()))
        send()
    else:
        send()
        time.sleep(max(0, now + (wanted - lag) / 1000 - time.time()))
        now = time.time()
        print("NOW esc", flush=True)
    if not lab.until(lambda: len(presses) >= had + 2, 4, 0.002):
        return {"kind": kind, "result": "invalid", "why": f"the keyboard gave {len(presses) - had} Esc, not 2"}, None
    first, second = presses[had:had + 2]
    # Long enough for the slow model to answer and for its click to come, if nobody stopped it.
    lab.until(lambda: room.ears.ended, 7)
    left = {"think": 3.8, "ctrl": 3.8, "wait": 4.8}.get(kind, 2.5) - (time.time() - second)
    time.sleep(max(1.0, left))
    events = room.trace()[skip:]
    sent = next((clock(e) for e in events if e["ev"] == "prompt.received"), None)
    if sent is None:
        return {"kind": kind, "result": "invalid", "why": f"the daemon never got the request ({answer})"}, (first - now) * 1000
    ms = lambda at: None if at is None else round((at - sent) * 1000)
    over = room.ears.ended
    aborts = [(at, e.get("reason")) for at, e in room.leases[leased:] if "reason" in e]
    escaped = next((at for at, why in aborts if str(why).lower().replace("_", "") == "doubleescape"), None)
    lease = next((at for at, e in room.leases[leased:] if e.get("active")), None)
    codes = [c for e in room.web.of("keys") for c in e["codes"]]
    marks = [i for i, c in enumerate(codes) if "(Escape)" in c]
    clicks = [e for e in room.web.of("ok") if e["at"] > second]
    grown = [e["n"] for e in room.web.of("grow") if e["at"] > second + 0.6]
    more = clicks and f"clicked {clicks[0]['what']}" or len(marks) > 1 and codes[marks[1] + 1:] and f"{len(codes) - marks[1] - 1} keys after it" or grown and kind in LONG_PAGE and "it still scrolled" or ""
    row = {"kind": kind, "esc1_ms": ms(first), "esc2_ms": ms(second), "lease_ms": ms(lease), "abort_ms": ms(escaped), "over_ms": ms(over["at"]) if over else None,
           "over_ok": over["ok"] if over else None, "reply": (over["reply"] if over else "")[:90], "more": more}
    if over and over["at"] < second:
        row |= {"result": "invalid", "why": "the turn was over before the second Esc"}
    elif more or not over or over["ok"] or over["at"] > second + 1.5:
        row |= {"result": "FAILED", "why": more or ("the turn never ended" if not over else "it went on to its own end")}
    else:
        row |= {"result": "stopped", "why": ""}
    return row, (first - now) * 1000


def main():
    out_of_use.refuse("crossing.py", "client", "place")
    ap = argparse.ArgumentParser()
    ap.add_argument("dived")
    ap.add_argument("--plan", required=True)
    ap.add_argument("--keep")
    a = ap.parse_args()
    presses = []
    reader = subprocess.Popen(["sudo", "-n", "python3", "-c", EVDEV], stdout=subprocess.PIPE, text=True)
    if not reader.stdout.readline().startswith("ready"):
        sys.exit("cannot read the keyboard")
    threading.Thread(target=lambda: [presses.append(float(l)) for l in reader.stdout], daemon=True).start()
    plan = []
    for part in a.plan.split(","):
        kind, shots, low, high = part.split(":")
        # Evenly spread, in no order.
        spread = [float(low) + (float(high) - float(low)) * (i + 0.5) / int(shots) for i in range(int(shots))]
        random.shuffle(spread)
        plan += [(kind, w) for w in spread]
    lags, number, bad = [200.0], 0, 0
    try:
        for long in (False, True):
            part = [(k, w) for k, w in plan if (k in LONG_PAGE) == long]
            if not part:
                continue
            room = Room(a.dived, long)
            try:
                for kind, wanted in part:
                    number += 1
                    row, lag = shoot(room, kind, number, wanted, statistics.median(lags[-5:]), presses)
                    if lag:
                        lags = (lags if len(lags) > 1 or number > 1 else []) + [lag]
                    bad += row["result"] == "FAILED" and kind != "ctrl"
                    print("SHOT " + json.dumps({"n": number, "wanted": round(wanted), **row}, ensure_ascii=False), flush=True)
                    time.sleep(1)
            finally:
                room.close(a.keep)
    finally:
        reader.terminate()
        subprocess.run(["sudo", "-n", "pkill", "-f", "/dev/input/event"], capture_output=True)
    sys.exit(bool(bad))


if __name__ == "__main__":
    main()
