"""What a round spends, read outside of the box, and the laps of it. Only for rounds by Keyper.

Two programs share this. The one that holds the key (`repasse.py`, another user of the VM) lets each trip to a model out or not, and writes
in `LEDGER` what it may cost before it goes and what it did cost after. It lets nothing out with no lap open, and in a lap only what
fits in its limit. The bench opens a lap for each case (`LAP`), closes it, and writes both in `LAPS`, which no cleaning of the bench
takes away: a lap is of one case and of one version of the Dive.

What is not known is spent. A lap with a trip that has no count, or that was never closed because the bench or the machine fell, cost
its whole limit, and the round stops there.
"""
import json, os, pathlib, threading, time

LEDGER = pathlib.Path("/var/lib/lume-ia/gasto.jsonl")
LAP = pathlib.Path("/run/lume-ia-volta/volta.json")
FALSE = os.environ.get("BENCH_FALSE_MODEL") == "1"
LAPS = pathlib.Path.home() / f".local/state/lume-ia/laps{'-false' if FALSE else ''}.jsonl"  # what a false Keyper told is no spending
# How a round by Keyper ends, told by the code of `bench.py` and `neal.py`. 0 and 10 let the next part go on, 7 is the end of
# a round that is out of tokens. Any other stops everything, those that nobody thought of too: Python itself ends with 1 when something breaks.
# (8 and 130 are of the scripts around: a key in the records, and a round that was interrupted.)
# 24: the way to the model was cut before a trip left, which cost nothing; whether that was the network is told by who runs the round.
WELL, FAILED, FULL, UNSAFE, UNCOUNTED, QUOTA, BROKEN, UNREACHED = 0, 10, 7, 20, 21, 22, 23, 24
NOT_SENT = 599  # what the one that holds the key writes for a trip that never left
FIRST = 40_000  # what a trip may cost while none was seen: three times the largest of 41 measured on 2026-12-22
WHY = {"the lap is over": "tokens", "the round is over": "tokens of the round"}


def read(path):
    try:
        with open(path) as f:
            return [json.loads(l) for l in f if l.endswith("\n")]
    except FileNotFoundError:
        return []


def trips(lines, lap):
    """The trips of a lap: what each did cost, or None of one that is out or that did not tell."""
    out = {}
    for l in lines:
        if l.get("lap") != lap:
            continue
        if "most" in l:
            out[l["id"]] = {"model": l.get("model"), "at": l["at"], "most": l["most"], "hold": l.get("hold", l["most"]), "tokens": None, "back": False}
        elif l["id"] in out:
            t = out[l["id"]]
            t |= {"back": True, "status": l.get("status"), "ms": round((l["at"] - t["at"]) * 1000), "tokens": None if l.get("guess") else l["tokens"], **{k: v for k, v in l.items() if k.endswith("_tokens")}}
    return out


def state(lap, limit, lines=None):
    lines = read(LEDGER) if lines is None else lines
    mine = trips(lines, lap)
    known = [t["tokens"] for t in mine.values() if t["tokens"] is not None]
    seen = [l["tokens"] for l in lines if "most" not in l and l.get("tokens") and not l.get("guess")]
    said_no = [l["why"] for l in lines if l.get("why") and (l.get("lap") == lap or "lap" not in l and l["at"] >= float(lap) and l["why"].startswith("a tool"))]
    return {"spent": sum(known) + sum(t["most"] if t["back"] else t["hold"] for t in mine.values() if t["tokens"] is None), "limit": limit, "counted": sum(known), "trips": len(mine), "out": sum(not t["back"] for t in mine.values()),
            "unknown": sum(t["back"] and t["tokens"] is None for t in mine.values()), "next": max(seen, default=FIRST), "stopped": next((WHY.get(w, w) for w in said_no), ""),
            "quota": any(t.get("status") == 429 for t in mine.values())}


def laps():
    """Every lap of this VM: its case, its version, and what it cost."""
    out = {}
    for l in read(LAPS):
        if "begin" in l:
            out[l["begin"]] = l | {"whole": False, "spent": l["limit"], "trips": None}
        elif l.get("end") in out:
            out[l["end"]] |= {k: l[k] for k in ("whole", "spent", "trips")}
    return list(out.values())


def spent():
    """All the laps of this VM. More than the sum of `LEDGER` when one was lost: that one counts as its whole limit."""
    return sum(l["spent"] for l in laps())


def played(version, prefix):
    """The cases of a round that this version of the Dive is done with: every one whose lap was opened, however it ended, also before any
    model was asked. To play one again would be to choose."""
    return {l["case"] for l in laps() if l["version"] == version and l["case"].startswith(prefix)}


def opened(version, note):
    """The same, of the cases that go under one note."""
    return {l["case"] for l in laps() if l["version"] == version and l.get("note") == note}


class Lap:
    def __init__(self, box, limit, most, **about):
        self.name, self.limit, self.most, self.box, self.on, self.closed = f"{time.time():.3f}", limit, most, box, True, ""
        if read(LEDGER) == [] and not LEDGER.exists():
            raise SystemExit(f"{LEDGER} is not there: nobody would count")
        self.write(begin=self.name, limit=limit, **about)
        new = LAP.with_suffix(".new")
        new.write_text(json.dumps({"lap": self.name, "limit": limit, **about}))
        new.chmod(0o644)
        new.replace(LAP)
        self.look()
        threading.Thread(target=self.watch, daemon=True).start()

    def write(self, **line):
        LAPS.parent.mkdir(parents=True, exist_ok=True)
        with open(LAPS, "a") as f:
            f.write(json.dumps({"at": round(time.time(), 3), **line}) + "\n")
            f.flush()
            os.fsync(f.fileno())

    def look(self):
        now = state(self.name, self.limit)
        why = "requests to the model" if now["trips"] >= self.most else "a trip with no count" if now["unknown"] else "quota" if now["quota"] else ""
        if why and not self.closed:  # no other trip goes out
            self.closed = why
            LAP.unlink(missing_ok=True)
        now["stopped"] = self.closed or now["stopped"]
        if self.on:  # for the case, which is in the box: numbers, and it may read them only
            new = self.box / "spent.new"
            new.write_text(json.dumps(now))
            new.replace(self.box / "spent.json")
        return now

    def watch(self):
        while self.on:
            try:
                self.look()
            except (OSError, ValueError):  # the folder of the case is going away, or a line was half written
                pass
            time.sleep(0.25)

    def end(self, wait=200):
        """Closes the lap, after the box is dead. The trips that are out are waited for: their answers are still read and counted."""
        LAP.unlink(missing_ok=True)
        self.on = False
        until = time.time() + wait
        while (now := self.look())["out"] and time.time() < until:
            time.sleep(0.5)
        mine = trips(read(LEDGER), self.name)
        whole = not now["out"] and not now["unknown"]
        cost = now["spent"] if whole else max(now["spent"], self.limit)
        left = sum(t.get("status") != NOT_SENT for t in mine.values())
        self.write(end=self.name, whole=whole, spent=cost, trips=left)  # the ones that left
        # The most it could have come to: the limit, and the two trips that may be out at once growing from what was set aside to their worst.
        over = sum(sorted((t["most"] - t["hold"] for t in mine.values()), reverse=True)[:2])
        return {"spent": cost, "counted": now["counted"], "whole": whole, "limit": self.limit, "stopped": now["stopped"], "quota": now["quota"], "unreached": len(mine) - left, "most_it_could": self.limit + over, "models": sorted({str(t["model"]) for t in mine.values()}),
                "trips": [{k: v for k, v in t.items() if k != "back"} for t in mine.values()]}


if __name__ == "__main__":  # what the whole round spent so far
    print(spent())
