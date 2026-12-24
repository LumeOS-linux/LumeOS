#!/usr/bin/env python3
"""The games of neal.fun, or their rehearsal. Only in a test VM.

    neal.py prove                                     the box, and the door of the site
    neal.py rehearse [case...] --comp X --dived Y     local pages, scripted brain: no model, no internet
    neal.py rehearse-model --comp X --dived Y         local pages, the real CLI, the FALSE Keyper of the VM
    neal.py first --comp X --dived Y                  the round, one game: stops the round if tokens are not counted or there is no quota
    neal.py rest --comp X --dived Y                   the other games
    ... --before <lines>                              the lines of the games already played, when they are no longer in this VM

A game of the round is one whole lap, always filmed, for every version of the Dive: they compare with one another, and not with a number
that was taken with no film. `--weight 3,1%` is what the recorder was found to cost (`film_weight.py`); without it, the lines and the
caption say that it was not measured. What decides is how far it got in the game; the time comes second.

The limits are written here and in `neal_cases.py`, and no option raises them: 10 minutes, 10 requests and 200 thousand tokens a game,
1 million a round. What the earlier games spent is read from the lines of `--json`, so a round that was cut goes on with what is left.
"""
import argparse, json, os, pathlib, sys

HERE = pathlib.Path(__file__).resolve().parent
NOTE = "neal-round"
GAMES = ("spend", "password", "robot", "deep-sea", "clicker")

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument("what", choices=["prove", "rehearse", "rehearse-model", "first", "rest"])
ap.add_argument("cases", nargs="*")
ap.add_argument("--comp", type=os.path.abspath)
ap.add_argument("--dived", type=os.path.abspath)
ap.add_argument("--json", dest="lines", type=os.path.abspath, default=str(pathlib.Path.home() / ".cache/lume-dive-bench/neal.jsonl"))
ap.add_argument("--weight", default="", help="what the recorder costs, as measured: 3,1%%")
ap.add_argument("--before", type=os.path.abspath)
a = ap.parse_args()
real = a.what in ("first", "rest")
if real or a.what == "rehearse-model":
    if os.environ.get("BENCH_KEYPER") != "1":
        sys.exit("BENCH_KEYPER=1 is missing: a model is only reached by Keyper")
elif os.environ.pop("BENCH_KEYPER", ""):
    print("no Keyper here: it is not needed")
os.environ.setdefault("BENCH_FILM", "1")
if real and os.environ["BENCH_FILM"] != "1":
    sys.exit("a game of the round is one lap, and it is filmed: BENCH_FILM has to be 1")
if a.weight:
    os.environ["BENCH_FILM_WEIGHT"] = a.weight
if a.what == "rehearse-model":
    os.environ["BENCH_FALSE_MODEL"] = "1"  # the caption of the film says so
os.environ |= {"BENCH_SITE": "real" if real else "local", "BENCH_OWNERS": "1"}
sys.path.insert(0, str(HERE))
import jail  # says no where it is not allowed

if a.what == "prove":
    sys.argv = ["jail.py", "--prove"]
    sys.exit(jail.main())
if not a.comp or not a.dived:
    ap.error("--comp and --dived are missing")
import bench, neal_cases

pathlib.Path(a.lines).parent.mkdir(parents=True, exist_ok=True)
if a.before and not os.path.exists(a.before):
    sys.exit(f"{a.before} is not there")  # or the round would start over with all its tokens
lines = {l for f in (a.lines, a.before) if f and os.path.exists(f) for l in open(f) if l.strip()}  # a set: the same line may be in both
before = [r for r in map(json.loads, lines) if r.get("note") == NOTE]
left = neal_cases.ROUND - sum(map(bench.cost, before))
played = {r["case"] for r in before if not r.get("lab")}
if real:
    if left <= 0:
        sys.exit(f"the round spent its {neal_cases.ROUND} tokens")
    if a.cases:
        sys.exit("the round goes in its own order: first, and then rest")
    names = [f"neal-{g}" for g in GAMES if f"neal-{g}" not in played]
    if a.what == "first":
        if before:
            sys.exit("the first game was played already")
        names = names[:1]
    elif not any(bench.cost(r) and not r.get("quota") for r in before):  # one game that counted, before any other
        sys.exit("no game of this round counted its tokens yet: `first` comes first")
    if not names:
        sys.exit("all the games were played")
    print(f"games: {', '.join(names)}; {left} tokens left in the round")
else:
    names = a.cases or (["ens-model"] if a.what == "rehearse-model" else [n for n, c in neal_cases.CASES.items() if c.site == "local" and c.script])
level = "B" if real or a.what == "rehearse-model" else "A"
sys.argv = ["bench.py", level, *names, "--cases", str(HERE / "neal_cases.py"), "--comp", a.comp, "--dived", a.dived, "--client", "--keep", "--no-score", "--engine", "claude",
            "--most", "80", "--tokens", str(neal_cases.TOKENS), "--all-tokens", str(left if real else neal_cases.TOKENS), "--note", NOTE if real else "neal-rehearsal", "--json", a.lines]
bench.main()
