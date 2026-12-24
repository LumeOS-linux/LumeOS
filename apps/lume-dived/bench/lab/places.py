#!/usr/bin/env python3
"""Do clicks land on the right thing, in every kind of window and at every scale?

    places.py                                    installed daemon, all browsers and scales
    places.py firefox@1.5 --dived path/to/lume-dived

Each desktop opens the test shop, then clicks a button and a link and fills the search field with
the window floating, tiled and full screen. The page itself says what was really hit. No voice and
no paid API. Exits 1 when anything lands in the wrong place.
"""
import argparse, concurrent.futures as cf, json, pathlib, shutil, socket, subprocess, sys, time

import out_of_use, run as lab

DESKTOPS = [f"{b}@{s}" for b in ("firefox", "chrome", "electron") for s in ("1.0", "1.5")]
STEPS = [
    ({"type": "click", "target": "+ Nova nota"}, "CLICK:nota"),
    ({"type": "click", "target": "Crie a sua conta"}, "CLICK:conta"),
    ({"type": "type_text", "target": "Buscar produtos, marcas e muito mais...", "text": "webcam", "submit": True}, "SEARCH:webcam"),
]


def ask(path, **request):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(60)
        s.connect(path)
        s.sendall((json.dumps(request) + "\n").encode())
        return json.loads(s.makefile().readline())


def inside(name, comp, dived):
    browser, scale = name.split("@")
    out = {"name": name, "results": []}
    size = (1600, 1000) if float(scale) == 1 else (2400, 1500)
    with lab.desktop("places", comp, *size, fill=True, scale=float(scale)) as (root, env, start):
        runtime = root / "run"
        start(lab.browser_command(browser, root), "browser")
        start([dived], "dived")
        ready = lambda: lab.title(runtime).startswith("Loja Teste") and (runtime / "lume-dive.sock").exists()
        if not lab.until(ready, 14, 0.3):
            raise RuntimeError("the page did not open")
        time.sleep(2)
        window = lambda: ask(f"{runtime}/lume-comp.sock", op="snapshot")["state"]["windows"][0]
        act = lambda kind: ask(f"{runtime}/lume-comp.sock", op="action", action={"type": kind, "id": window()["id"]})
        for state, change in (("floating", None), ("tiled", "toggle_float"), ("full screen", "toggle_fullscreen")):
            if change:
                act(change)
                time.sleep(1.2)
            w = window()
            for step, expected in STEPS:
                reply = ask(f"{runtime}/lume-dive.sock", op="mcp_steps", steps=[step])
                lab.until(lambda: lab.title(runtime).startswith(expected), 1.5, 0.05)
                title = lab.title(runtime)
                out["results"].append({
                    "state": state, "window": [w["x"], w["y"], w["width"], w["height"]], "want": expected,
                    "ok": title.startswith(expected), "got": title[:40], "error": reply.get("error")})
        events = [json.loads(l) for f in (root / "state").glob("lumeos/dive/trace-*.jsonl") for l in open(f)]
        out["units"] = [e for e in events if e["ev"] == "hit_scale.measured"][:1]
        out["aims"] = [(e["method"], e["hit_test"]) for e in events if e["ev"] == "aim.resolved"]
    shutil.rmtree(root, ignore_errors=True)
    print("RESULT " + json.dumps(out))


def outside(name, comp, dived):
    cmd = lab.jail(__file__, "--inside", name, "--comp", comp, "--dived", dived)
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=75)
        return json.loads(next(l for l in p.stdout.splitlines() if l.startswith("RESULT "))[7:])
    except (subprocess.TimeoutExpired, StopIteration) as err:
        why = getattr(err, "stderr", None) or (p.stderr[-400:] if "p" in locals() else "timed out")
        return {"name": name, "results": [], "why": str(why)}


def main():
    out_of_use.refuse("places.py", "client", "off", "place")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("desktops", nargs="*", metavar="browser@scale", help=", ".join(DESKTOPS))
    ap.add_argument("--comp", default=str(lab.HOME / ".local/bin/lume-comp"))
    ap.add_argument("--dived", default=str(lab.HOME / ".local/bin/lume-dived"))
    ap.add_argument("--inside", help=argparse.SUPPRESS)
    a = ap.parse_args()
    if a.inside:
        return inside(a.inside, a.comp, a.dived)
    names = a.desktops or [d for d in DESKTOPS if lab.ELECTRON or "electron" not in d]
    with cf.ThreadPoolExecutor(3) as pool:
        desktops = list(pool.map(lambda n: outside(n, a.comp, a.dived), names))
    good = total = 0
    for d in desktops:
        hits = sum(r["ok"] for r in d["results"])
        good, total = good + hits, total + max(len(d["results"]), 1)
        unit = d["units"][0]["unit"] if d.get("units") else 1
        print(f"{d['name']:<14}{hits}/{len(d['results'])}  hit-test unit {unit}  {d.get('why', '')}")
        for r in d["results"]:
            if not r["ok"]:
                print(f"    {r['state']} {r['window']}: wanted {r['want']}, got {r['got']!r} {r['error'] or ''}")
    print(f"{good}/{total} landed")
    sys.exit(good != total)


if __name__ == "__main__":
    main()
