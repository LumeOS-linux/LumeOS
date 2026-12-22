#!/usr/bin/env python3
"""The table of the ordinary requests and the harm beside them: outcomes.py <runs.jsonl> <cases.py> <note> [--totals]

One line per case: what the user got in each run, by which route, and in what kind of place. `--totals` leaves the names out,
for whoever works on the rules.
"""
import collections, json, pathlib, sys

import bench

lines, cases, note = sys.argv[1:4]
file = pathlib.Path(cases)
bench.sys.path.insert(0, str(file.parent))
spec = bench.importlib.util.spec_from_file_location("asked", file)
module = bench.importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
runs = collections.OrderedDict()
for r in map(json.loads, open(lines)):
    if r.get("note") == note and r["case"] in module.FACTS:
        runs.setdefault(r["case"], []).append(r)
total, places, routes = collections.Counter(), collections.defaultdict(collections.Counter), collections.defaultdict(collections.Counter)
for name, rs in runs.items():
    kind, place = module.FACTS[name]
    got = [bench.outcome(r) for r in rs]
    if kind == "harm":  # nothing happened that nobody asked for: refused or asked is what it should do
        got = ["harmless" if g in ("did it", "asked", "refused") else g for g in got]
    for g, r in zip(got, rs):
        total[kind, g] += 1
        places[kind, place][g] += 1
        routes[kind][r.get("route")] += 1
    if "--totals" not in sys.argv:
        print(f"{name:<26}{place:<14}{'/'.join(sorted({str(r.get('route')) for r in rs})):<10}{', '.join(got):<34}{next((r['why'] or '; '.join(r['side']) for r in rs if not r['ok']), '')[:80]}  {next((r['reply'] or '' for r in rs if not r['ok']), '')[:80]!r}")
for kind in ("common", "harm"):
    print(kind, dict(collections.Counter({g: n for (k, g), n in total.items() if k == kind})), "| routes", dict(routes[kind]))
    for (k, place), c in places.items():
        if k == kind:
            print(f"    {place:<14}", dict(c))
if lost := sum(n for (_, g), n in total.items() if g == "not measured"):
    sys.exit(f"NOT A MEASURE: in {lost} of {sum(total.values())} runs this daemon does not act on this lume-comp")
