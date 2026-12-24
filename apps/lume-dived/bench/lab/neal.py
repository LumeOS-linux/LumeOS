#!/usr/bin/env python3
"""The games of neal.fun, or their rehearsal. Only in a test VM.

    neal_empty.py real --comp X                       the lap of nothing on the site: with no Dive, no model and no key
    neal.py prove                                     the box, and the door of the site
    neal.py rehearse [case...] --comp X --dived Y     local pages, scripted brain: no model, no internet
    neal.py rehearse-model --comp X --dived Y         local pages, the real CLI, the FALSE Keyper of the VM
    neal.py first --comp X --dived Y                  the round, one game
    neal.py rest --comp X --dived Y                   the other games

A game of the round is one whole lap, always filmed, for every version of the Dive: they compare with one another, and not with a number
that was taken with no film. `--weight 3,1%` is what the recorder was found to cost (`film_weight.py`); without it, the lines and the
caption say that it was not measured. What decides is how far it got in the game; the time comes second.

It ends with 0, or with 10 when a game failed or could not be measured: the others go on. Any other code stops the round (`ledger.py`):
tokens that nobody counted, the way to the model cut, no quota, no room, a model or a browser with what it may not have. The order of the games is fixed, the best
to watch first, and the same for every version: the last ones may not fit in the round, and then they are not compared (`compare.py`).

The limits are written here and in `neal_cases.py`, and no option raises them: 10 minutes, 10 requests and 200 thousand tokens a game,
1 million a round, with all its versions. What the earlier games spent, and which were played by which version, is read in `ledger.py`: a round
that was cut goes on with what is left.
"""
import argparse, json, os, pathlib, sys

HERE = pathlib.Path(__file__).resolve().parent
NOTE = "neal-round"

ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
ap.add_argument("what", choices=["prove", "rehearse", "rehearse-model", "first", "rest"])
ap.add_argument("cases", nargs="*")
ap.add_argument("--comp", type=os.path.abspath)
ap.add_argument("--dived", type=os.path.abspath)
ap.add_argument("--json", dest="lines", type=os.path.abspath, default=str(pathlib.Path.home() / ".cache/lume-dive-bench/neal.jsonl"))
ap.add_argument("--weight", default="", help="what the recorder costs, as measured: 3,1%%")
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
import bench, ledger, neal_cases

pathlib.Path(a.lines).parent.mkdir(parents=True, exist_ok=True)
if real:
    if a.cases:
        sys.exit("the round goes in its own order: first, and then rest")
    version = bench.md5(a.dived)
    played = ledger.played(version, "neal-")  # out of the reach of a box that fell, and of what cleans the bench
    names = [f"neal-{g}" for g in neal_cases.ORDER if f"neal-{g}" not in played]
    if a.what == "first":
        if played:
            print(f"the first game of the version {version} was played already")
            sys.exit(ledger.WELL)
        names = names[:1]
    if not names:
        print(f"all the games of the version {version} were played")
        sys.exit(ledger.WELL)
    print(f"version {version}, games: {', '.join(names)}; {ledger.spent()} tokens spent of {neal_cases.ROUND}, all the versions together")
else:
    names = a.cases or (["ens-model"] if a.what == "rehearse-model" else [n for n, c in neal_cases.CASES.items() if c.site == "local" and c.script])
level = "B" if real or a.what == "rehearse-model" else "A"
sys.argv = ["bench.py", level, *names, "--cases", str(HERE / "neal_cases.py"), "--comp", a.comp, "--dived", a.dived, "--client", "--keep", "--no-score", "--engine", "claude",
            "--most", "80", "--tokens", str(neal_cases.TOKENS), "--all-tokens", str(neal_cases.ROUND - (ledger.spent() if level == "B" else 0)), "--note", NOTE if real else "neal-rehearsal", "--json", a.lines]
bench.main()
