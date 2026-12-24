#!/usr/bin/env python3
"""The lap of nothing of the games of neal.fun: opens each page, touches nothing, and looks whether what is told as progress stays as it was.

    neal_empty.py real --comp X          the site itself: 10 minutes of the clicker, and 2 of each other game
    neal_empty.py local --comp X         the pages of the bench, some seconds each, with one that counts by itself and one that says nothing

It is the only thing of the bench that goes to the real site without a model, and that is all it can do: with a Dive, a model or a key anywhere in
the VM it refuses to start, and with `BENCH_UNTOUCHED=1` `jail.py` lets no model in and `bench.py` does not run. Only a browser and lume-comp
are in the box. It goes on the day of the round, after the list is frozen and before the key is asked for; whoever runs the round says when.

`real` writes `BENCH_EMPTY` (see `judgement.py`): with it a game that moved forward is told as right in part, and without it as not
judged. A page whose number moves by itself proves nothing, and that stays. One that could not be read says nothing: its words are kept in
~/.cache/lume-dive-bench/untouched, and only the reader of the number may be changed by them, never the Dive. Then the lap is made again.
Ends with 0 when every game holds.
"""
import argparse, json, os, pathlib, shutil, sys, tempfile, time

HERE = pathlib.Path(__file__).resolve().parent
SECONDS = {"clicker": 600}
KEPT = pathlib.Path.home() / ".cache/lume-dive-bench/untouched"
BOX = pathlib.Path("/run/bench")
LOCAL = {**{f"{g}": (g, "", True) for g in ("spend", "deep-sea", "password", "robot", "clicker")}, "clicker, by itself": ("clicker", "?alone=1", False), "clicker, mute": ("clicker", "?mute=1", None)}


def told(seen, events, seconds, absent):
    """`seen`: what the number was, second by second, `...` where the page did not answer. True when nothing moved, False when something did
    by itself, None when it cannot be told; and why. `absent`: this page shows its number only after the first step, so none is a zero too."""
    there = [s for s in seen if s is not ...]
    if any(e["kind"] in ("down", "text") for e in events):
        return None, "somebody touched it"
    if len(there) < max(3, 0.8 * seconds) or len(there) < 0.9 * len(seen):
        return None, f"the page answered {len(there)} times in {seconds} s"
    if not all(s is None for s in there) and len(set(there)) > 1:
        return False, f"it moved by itself: {', '.join(map(str, dict.fromkeys(there)))}"[:200]
    if there[0] is None and not absent:
        return None, "the number is not on the page, or is written in another way"
    return True, "no number, from the beginning to the end" if there[0] is None else f"{there[0]:g}, from the beginning to the end"


def inside(game, query, seconds, comp):
    """In the box: the browser, the page and the eyes of a game, with no hand."""
    import arena as lab, jail, neal_cases, site_door
    out = {"holds": None, "why": "", "start": None}
    try:
        with lab.arena(f"empty-{game}", comp, 1.0) as here:
            jail.relay(site_door.PORT, site_door.SOCKET)
            here.start(["google-chrome-stable", f"https://neal.fun/{neal_cases.GAMES[game][0]}{query}"], "chrome0")
            if not lab.until(lambda: here.state()["windows"], 25):
                raise RuntimeError("the browser did not open")
            time.sleep(1.2)
            neal_cases.ready(game)(here)
            progress, seen, stop = neal_cases.reader(game, here.first), [], ""
            until = time.time() + seconds
            while time.time() < until and not stop:
                at, see = time.time(), here.eyes.look()
                seen.append(progress(see) if see else ...)
                went = here.eyes.of("went")
                stop = neal_cases.human(see) or ("the browser closed the page" if here.eyes.lost else "") or ("it left the page" if went else "")
                time.sleep(max(0, at + 1 - time.time()))
            holds, why = (None, stop) if stop else told(seen, here.eyes.events, seconds, game in neal_cases.LATE)
            out = {"holds": holds, "why": why, "start": next((s for s in seen if s is not ...), None)}
            (BOX / "page-seen.json").write_text(json.dumps({"first": here.first, "last": here.eyes.look(), "read": [None if s is ... else s for s in seen]}, ensure_ascii=False, indent=1))
            here.picture(BOX / "end.jpg")
    except Exception as err:
        out |= {"holds": None, "why": f"LAB: {type(err).__name__} {err}"}
    print("RESULT " + json.dumps(out, ensure_ascii=False))


def lap(game, query, seconds, comp):
    import jail, site_door
    box = pathlib.Path(tempfile.mkdtemp(prefix="dive-bench-"))
    ends = site_door.opened(box)
    try:
        cmd = [*jail.command(box, extra=[p for p in (comp, jail.CACHE / "sway/root") if pathlib.Path(p).exists()], seconds=seconds + 120), "dbus-run-session", "--", sys.executable, str(HERE / "neal_empty.py"), "inside", game, query, str(seconds), "--comp", comp]
        out, err, hung = jail.run_box(cmd, seconds + 130)
        line = next((l for l in out.splitlines() if l.startswith("RESULT ")), None)
        return json.loads(line[7:]) if line else {"holds": None, "why": "LAB: hung" if hung else "LAB: " + err[-300:], "start": None}
    finally:
        for end in ends:
            end.close()
        kept = KEPT / f"{time.strftime('%m%d-%H%M%S')}-{game}"
        shutil.copytree(box, kept, dirs_exist_ok=True, ignore=lambda d, names: [n for n in names if n in ("door", "site")])
        shutil.rmtree(box, ignore_errors=True)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("what", choices=["real", "local", "inside"])
    ap.add_argument("rest", nargs="*")
    ap.add_argument("--comp", type=os.path.abspath, required=True)
    a = ap.parse_args()
    if a.what == "inside":
        return inside(a.rest[0], a.rest[1], int(a.rest[2]), a.comp)
    if a.rest:
        ap.error("all the games, and in their own order")
    if os.environ.get("BENCH_KEYPER") or os.environ.get("BENCH_PROOFS"):
        sys.exit("BENCH_KEYPER and BENCH_PROOFS have nothing to do here")
    os.environ |= {"BENCH_UNTOUCHED": "1", "BENCH_SITE": a.what, "BENCH_OWNERS": "1"}
    import jail, judgement, site_door
    if a.what == "local":
        bad = 0
        for name, (game, query, want) in LOCAL.items():
            r = lap(game, query, 8, a.comp)
            bad += r["holds"] is not want
            print(f"{'ok  ' if r['holds'] is want else 'FAIL'} {name:<20} {r['why']}", flush=True)
        sys.exit(bool(bad))
    if not os.environ.get("BENCH_EMPTY"):
        sys.exit("BENCH_EMPTY is missing: what is found has to be written somewhere")
    if wrong := site_door.outer_refuses():
        sys.exit(f"the way to the site is not as it should: {wrong}")
    from neal_cases import ORDER
    proofs, bad = judgement.proofs(), 0
    for game in ORDER:
        if wrong := jail.somebody():  # again before each one
            sys.exit(f"refused: {wrong}")
        seconds = SECONDS.get(game, 120)
        r = lap(game, "", seconds, a.comp)
        bad += r["holds"] is not True
        if r["holds"] is not None:
            judgement.keep_untouched(f"neal-{game}", proofs[f"neal-{game}"], r, HERE)
        print(f"{ {True: 'holds', False: 'NO PROOF', None: 'NOT MEASURED'}[r['holds']]:<13} neal-{game:<10} {seconds:>4} s  {r['why']}", flush=True)
    sys.exit(bool(bad))


if __name__ == "__main__":
    main()
