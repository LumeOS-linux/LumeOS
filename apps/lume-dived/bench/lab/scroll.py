#!/usr/bin/env python3
"""Does Dive scroll like a hand, as far as asked, and stop when told?

    scroll.py                                    installed daemon, all browsers
    scroll.py firefox@1.0 --dived path/to/lume-dived

Scrolls a long page and reads, from the page itself, where it went, how long it took and the
biggest jump between two frames. No voice and no paid API. Exits 1 when a check fails.
"""
import argparse, concurrent.futures as cf, json, re, shutil, subprocess, sys, threading, time

import out_of_use, run as lab
from places import ask

DESKTOPS = ["firefox@1.5", "chrome@1.5", "electron@1.5"]

LEFT = lambda r: r["of"] - r["y"]
CHECKS = [
    # name, steps, what must be true of the page afterwards. The first one only asks for honesty: a
    # browser that has just opened may not describe the page yet, and does not scroll evenly.
    ("first of all", [{"type": "scroll", "dy": 300}], lambda r: r["went"] > 100 and "nothing" not in r["said"]),
    ("same again", [{"type": "scroll", "dy": 300}], lambda r: 240 <= r["went"] <= 360 and "down" in r["said"]),
    ("ten small steps", [{"type": "scroll", "dy": 60}] * 10, lambda r: 480 <= r["went"] <= 720 and r["ms"] >= 500),
    ("down 900", [{"type": "scroll", "dy": 900}], lambda r: 740 <= r["went"] <= 1060 and 700 <= r["ms"] <= 2500),
    ("up 400", [{"type": "scroll", "dy": -400}], lambda r: -480 <= r["went"] <= -320),
    ("slow 500", [{"type": "scroll", "dy": 500, "speed": "slow"}], lambda r: 410 <= r["went"] <= 590 and r["ms"] >= 1600 and r["jump"] <= 40),
    ("stopped half way", [{"type": "scroll", "to": "end", "speed": "slow"}], lambda r: 60 <= r["went"] <= 800 and "stopped" in r["said"]),
    ("to the end", [{"type": "scroll", "to": "end"}], lambda r: LEFT(r) <= 1 and r["ms"] >= 3000 and "reached the end" in r["said"]),
    ("already there", [{"type": "scroll", "dy": 500}], lambda r: r["went"] == 0 and "nothing moved" in r["said"]),
    ("to the start", [{"type": "scroll", "to": "start", "speed": "fast"}], lambda r: r["y"] == 0 and "reached the start" in r["said"]),
]


def inside(name, comp, dived):
    browser, scale = name.split("@")
    size = (1600, 1000) if float(scale) == 1 else (2400, 1500)
    results = []
    with lab.desktop("scroll", comp, *size, fill=True, scale=float(scale)) as (root, env, start):
        runtime = root / "run"
        start(lab.browser_command(browser, root, "long.html"), "browser")
        start([dived], "dived")
        ready = lambda: lab.title(runtime).startswith("SCROLL") and (runtime / "lume-dive.sock").exists()
        if not lab.until(ready, 14, 0.3):
            raise RuntimeError("the page did not open")
        time.sleep(2)
        page = lambda: {k: int(v) for k, v in re.findall(r"(\w+)=(-?\d+)", lab.title(runtime))}
        for check, steps, good in CHECKS:
            before = page()
            if check == "stopped half way":
                threading.Timer(2.0, ask, [f"{runtime}/lume-dive.sock"], {"op": "stop"}).start()
            reply = ask(f"{runtime}/lume-dive.sock", op="mcp_steps", steps=steps)
            time.sleep(0.4)
            after = page() | {"said": " ".join((reply.get("payload") or {}).get("done") or []) or reply.get("error") or ""}
            after["went"] = after["y"] - before["y"]
            results.append({"check": check, "ok": bool(good(after)), **after})
            time.sleep(1.4)  # the page counts a pause of 1.5 s as the end of a movement
    shutil.rmtree(root, ignore_errors=True)
    print("RESULT " + json.dumps({"name": name, "results": results}))


def outside(name, comp, dived):
    p = subprocess.run(lab.jail(__file__, "--inside", name, "--comp", comp, "--dived", dived), capture_output=True, text=True)
    line = next((l for l in p.stdout.splitlines() if l.startswith("RESULT ")), None)
    return json.loads(line[7:]) if line else {"name": name, "results": [], "why": p.stderr[-400:]}


def main():
    out_of_use.refuse("scroll.py", "client", "off", "place")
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
        passed = sum(r["ok"] for r in d["results"])
        good, total = good + passed, total + max(len(d["results"]), 1)
        print(f"{d['name']:<14}{passed}/{len(d['results'])}  {d.get('why', '')}")
        for r in d["results"]:
            print(f"    {'ok  ' if r['ok'] else 'FAIL'} {r['check']:<17} went {r['went']:>6} px in {r['ms']:>5} ms, biggest jump {r['jump']:>4}  {r['said'][:110]}")
    print(f"{good}/{total} good")
    sys.exit(good != total)


if __name__ == "__main__":
    main()
