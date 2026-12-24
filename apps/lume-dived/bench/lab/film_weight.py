#!/usr/bin/env python3
"""film_weight.py <pairs> <arguments of bench.py>: what the recorder costs. The same case, with and without it, in turns.

The film goes in the measured lap only if neither the median time of the request nor the median processor time of lume-comp moves
more than 5% (either way; fixed on 2026-12-24, before any measure). It prints also how much the laps without it differ among
themselves (first half against second half): when that is over 5%, the test cannot tell, and the film is a lap apart as well."""
import json, os, pathlib, statistics, subprocess, sys, tempfile

LIMIT, pairs = 5, int(sys.argv[1])
got = {"0": [], "1": []}
with tempfile.TemporaryDirectory() as folder:
    for n in range(pairs):
        for film in ("0", "1") if n % 2 else ("1", "0"):  # the first of a pair is not always the same one
            log = pathlib.Path(folder) / f"{n}-{film}.jsonl"
            subprocess.run([sys.executable, str(pathlib.Path(__file__).with_name("bench.py")), *sys.argv[2:], "--no-score", "--json", str(log)], env=os.environ | {"BENCH_FILM": film}, capture_output=True)
            for r in map(json.loads, open(log) if log.exists() else ()):
                whole = film == "0" or (r.get("film") or {}).get("whole")
                if r["ok"] and whole:
                    got[film].append((r["turn_ms"], r["comp_cpu_ms"]))
                print("film" if film == "1" else "none", "ok" if r["ok"] and whole else f"NOT COUNTED ({r['why'] or r.get('film')})", r.get("turn_ms"), "ms,", r.get("comp_cpu_ms"), "ms of lume-comp", flush=True)
if min(map(len, got.values())) < max(4, pairs - 1):
    sys.exit("too few good laps: this measures nothing")
apart = False
for i, name in enumerate(("time of the request", "processor of lume-comp")):
    none, film = ([lap[i] for lap in got[k]] for k in "01")
    middle, half = statistics.median(none), len(none) // 2
    moved = 100 * (statistics.median(film) / middle - 1)
    noise = 100 * abs(statistics.median(none[:half]) - statistics.median(none[half:])) / middle
    apart |= abs(moved) > LIMIT or noise > LIMIT
    print(f"{name}: {middle:.0f} ms without, {statistics.median(film):.0f} ms with, {moved:+.1f}%; without it alone: {noise:.1f}% apart")
print("THE FILM IS A LAP APART (BENCH_FILM=apart)" if apart else "the film may go in the measured lap (BENCH_FILM=1)")
sys.exit(apart)
