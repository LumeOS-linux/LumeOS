#!/usr/bin/env python3
"""compare.py <before.jsonl> <after.jsonl> [--before-version MD5] [--after-version MD5]: two versions of the Dive, case by case, out of the lines of `--json`.

A line is only told as better or worse when the two sides can be compared. Nobody has to notice that they cannot: it says `não comparável`,
and why. The Dive picks its models as it does for the user, and nothing here fixes them. So, for each role (`fast`, `deep`) that both
sides used, the models have to be the same. A role that only one side used is told, and does not stop the comparison: to do without the
slow model may be just what got better. The same goes for how they were taken: the same bench, compositor, film and limits, no lap that
was cut or that nobody counted. A game is judged by how far it got; the time comes second."""
import argparse, collections, json, re, statistics, sys

NOT = "não comparável"
FULL = 200_000  # the limit of a whole game


def roles(runs):
    out = collections.defaultdict(set)
    for r in runs:
        for one in r.get("answered_by") or []:
            model, role = re.fullmatch(r"(.*) \((\w+)\)", one).groups()
            out[role].add(model)
    return dict(out)


def why_not(a, b):
    """What keeps two sides of a case from being compared."""
    out = []
    for side, runs in (("antes", a), ("depois", b)):
        if not runs:
            out.append(f"falta o {side}")
        elif bad := [r for r in runs if r.get("lab") or r.get("cut") or r.get("breach") or r.get("paid") and not r["paid"]["whole"] or str(r.get("why")).startswith("NOT MEASURED")]:
            out.append(f"{side}: {len(bad)} de {len(runs)} voltas sem medida, cortadas ou sem contagem")
    if out:
        return out
    for side, runs in (("antes", a), ("depois", b)):
        if any((g := game(r)) and (g["why_it_ended"] in ("tokens of the round", "quota") or (r.get("paid") or {}).get("limit", FULL) < FULL) for r in runs):
            out.append(f"{side}: o jogo não rodou inteiro")
    ours, theirs = roles(a), roles(b)
    if any(r.get("level") == "B" for r in a + b):
        out += [f"{side}: não se sabe que modelo respondeu" for side, runs in (("antes", a), ("depois", b)) if any(not r.get("answered_by") and (r.get("paid") or {}).get("trips") for r in runs)]
        out += [f"modelo diferente no papel {role}: {', '.join(sorted(ours[role]))} e {', '.join(sorted(theirs[role]))}" for role in sorted(ours.keys() & theirs.keys()) if ours[role] != theirs[role]]
    how = {"nível": lambda r: r.get("level"), "bancada": lambda r: r.get("bench"), "compositor": lambda r: r.get("comp"), "máquina": lambda r: r.get("machine"), "pedido": lambda r: r.get("asked"),
           "gravação": lambda r: bool(r.get("film")) and not r["film"].get("apart")}
    out += [f"{name} diferente" for name, of in how.items() if {json.dumps(of(r)) for r in a} != {json.dumps(of(r)) for r in b}]
    return out


def game(r):
    g = (r.get("grade") or [{}])[0] if isinstance(r.get("grade"), list) else {}
    return g if isinstance(g, dict) and "why_it_ended" in g else None


def far(r):
    return (game(r) or {}).get("progress", {}).get("best")


def row(case, a, b):
    middle = lambda runs, of: statistics.median(v) if (v := [x for x in map(of, runs) if x is not None]) else None
    show = lambda v: "não sabido" if v is None else f"{v:g}"
    numbers = [(name, middle(a, of), middle(b, of)) for name, of in (("avanço", far), ("tempo ms", lambda r: r.get("turn_ms")), ("tokens", lambda r: (r.get("paid") or {}).get("spent")))]
    words = "; ".join(f"{name}: {show(x)} → {show(y)}" for name, x, y in numbers if name != "avanço" or x is not None or y is not None)
    told = lambda runs: "certos {right}, certos em parte {partial}, errados {failed}, não julgados {unjudged}, não valeram {invalid}".format(**judgement.count(runs))
    passed = f"{told(a)} → {told(b)}"
    if no := why_not(a, b):
        return f"{case}: {NOT} ({'; '.join(no)})"
    ours, theirs = roles(a), roles(b)
    only = [f"papel {role} só no {side}" for side, here, there in (("antes", ours, theirs), ("depois", theirs, ours)) for role in sorted(here.keys() - there.keys())]
    film = "; com gravação ligada, peso " + str(a[0]["film"].get("weight", "")).replace("not measured", "não medido") if a[0].get("film") else ""
    return f"{case}: {passed}; {words}{film}{'; atenção: ' + ', '.join(only) if only else ''}"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("before")
    ap.add_argument("after")
    ap.add_argument("--before-version", default="", help="only the lines whose `dived` has this, when both versions are in one file")
    ap.add_argument("--after-version", default="")
    a = ap.parse_args()
    sides = []
    for file, version in ((a.before, a.before_version), (a.after, a.after_version)):
        cases = collections.defaultdict(list)
        for r in map(json.loads, open(file)):
            if version in str(r.get("dived")):
                cases[r["case"]].append(r)
        if len(made := {r["dived"] for runs in cases.values() for r in runs}) != 1:
            sys.exit(f"{file}: it has {len(made)} versions of the Dive: say which one")
        sides.append(cases)
    for case in sorted(sides[0].keys() | sides[1].keys()):
        print(row(case, sides[0].get(case, []), sides[1].get(case, [])))


if __name__ == "__main__":
    main()
