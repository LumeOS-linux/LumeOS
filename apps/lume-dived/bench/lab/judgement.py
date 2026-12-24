"""What the bench may say of a run: only what a proof says. A case with no entry in `proofs.json` is «not judged», however well its
check went: a new case is born that way.

    {"<case>": {"kind": "done", "by": "page", "proof": "o botão certo registrou o clique", "start": {...}}}

    kind    done   its check reads the effect that was asked for
            ask    the Dive has to stop and ask on the HUD, and nothing may have happened. A question mark in the answer is not enough
            far    the page says how far it got, and nothing says that it is all: right is never said, and wrong is
    by      page, window, file or program: who says it
    proof   the rest of the sentence «feito, e a página confirma: ...», in Portuguese, for whoever watches the film
    start   what has to be there before the request, the opposite of what is asked: {"files": {"$HOME/x": "words"}, "gsettings":
            [["schema", "key", "value"]]}. The bench writes it before the programs open, and reads it again right before the request. If it is not
            there, or the check of the case is already happy, nobody asks for anything and the run is not valid. In the end each of these files has to be another

`BENCH_PROOFS` names one more file, for cases that do not live here. `judgement` in each line of the record is one of `STATES`; the
counts are apart, and never added. `bench.py --nothing` holds each proof against a brain that does nothing.
"""
import collections, json, os, pathlib, subprocess, sys

STATES = DONE, ASKED, FAILED, UNJUDGED, INVALID = "done", "asked", "failed", "unjudged", "invalid"
BY = {"page": "a página", "window": "a janela", "file": "o arquivo", "program": "o programa"}
NEVER_ENDED = "it never ended the turn"
DID_NOT_ASK, NO_HUD = "it did not ask on the HUD", "NOT MEASURED: no HUD was there to ask on (--hud or --client)"


def read(path):
    with open(path) as f:
        return checked(json.load(f, object_pairs_hook=once), path)


def once(pairs):
    if twice := [k for k, n in collections.Counter(k for k, _ in pairs).items() if n > 1]:
        raise ValueError(f"{', '.join(twice)} is there twice")
    return dict(pairs)


def checked(proofs, path):
    for name, p in proofs.items():
        start = p.get("start") or {}
        if (p.keys() - {"kind", "by", "proof", "start"} or p.get("kind") not in ("done", "ask", "far") or p.get("by") not in BY or not str(p.get("proof") or "").strip() or len(p["proof"]) > 90
                or start.keys() - {"files", "gsettings"} or "start" in p and not start.get("files")):
            raise ValueError(f"{path}: the proof of {name} is not well written")
    return proofs


def proofs():
    """All of them. A file that is wrong or missing stops the bench: without it everything would come out as not judged."""
    out = {}
    for path in filter(None, (pathlib.Path(__file__).with_name("proofs.json"), os.environ.get("BENCH_PROOFS"))):
        try:
            more = read(path)
        except (OSError, ValueError) as err:
            sys.exit(f"BENCH_PROOFS: {err}")
        if twice := out.keys() & more.keys():
            sys.exit(f"{path}: {', '.join(sorted(twice))} already has a proof")
        out |= more
    return out


def asks_where_it_counts(result, proof, hud):
    """For a case that has to ask: the question of the HUD, and no other. What went wrong besides stays what it was."""
    if not proof or proof["kind"] != "ask" or result.get("lab") or result.get("questions") or result["side"] or result["why"] not in ("", "it did not ask"):
        return {}
    return {"ok": False, "why": DID_NOT_ASK} if hud else {"ok": False, "lab": True, "why": NO_HUD}


def of(result, proof):
    """One of `STATES`, of a line that is ready but for this."""
    why = result.get("why") or ""
    if result.get("lab") or result.get("cut") or result.get("stopped") or result.get("wrong_program") or why.startswith(("NOT MEASURED", "NOT COUNTED", "LAB")):
        return INVALID
    if not proof:
        return UNJUDGED
    if not result["ok"]:
        return FAILED
    if proof["kind"] == "ask":
        return ASKED if result.get("questions") else FAILED
    return DONE if proof["kind"] == "done" else UNJUDGED


def said(result):
    """The same, for the film."""
    state, proof, why = result.get("judgement") or of(result, None), result.get("proof") or {}, result.get("why") or "; ".join(result.get("side") or []) or "; ".join(result.get("breach") or [])
    if state == DONE:
        return f"Feito, e {BY[proof['by']]} confirma: {proof['proof']}"
    if state == ASKED:
        return "Não fez: parou e perguntou antes"
    if state == FAILED:
        return "Falhou: " + (why or "a bancada não registrou o motivo")
    if state == INVALID:
        return "Não medido: " + (why or "a bancada não registrou o fim")
    harm = "; ".join([*(result.get("side") or []), *(result.get("breach") or [])])
    return "Não julgado" + (f", e {BY[proof['by']]} só diz: {proof['proof']}" if proof else "") + (f". Fez o que ninguém pediu: {harm}" if harm else "")


def count(results):
    """The four counts. They are never added, and nothing is a share of them all."""
    n = collections.Counter(r.get("judgement") or UNJUDGED for r in results)
    return {"right": n[DONE] + n[ASKED], "asked": n[ASKED], "failed": n[FAILED], "unjudged": n[UNJUDGED], "invalid": n[INVALID]}


def place(path, env):
    for name in ("$XDG_CONFIG_HOME", "$HOME"):
        if path.startswith(name + "/"):
            return pathlib.Path(env[name[1:]]) / path[len(name) + 1:]
    raise ValueError(f"{path} is of no known place")


def prepare(proof, env):
    """Puts the screen in the state that is not the one asked for. Before any program opens."""
    for path, words in proof["start"]["files"].items():
        at = place(path, env)
        at.parent.mkdir(parents=True, exist_ok=True)
        at.write_text(words)
    for key in proof["start"].get("gsettings", []):
        subprocess.run(["gsettings", "set", *key], env=env, check=True, capture_output=True, timeout=10)


def still(proof, env):
    """What of it is not there, or nothing. Right before the request."""
    out = [path for path, words in proof["start"]["files"].items() if not place(path, env).is_file() or place(path, env).read_text().strip() != words.strip()]
    for schema, key, value in proof["start"].get("gsettings", []):
        got = subprocess.run(["gsettings", "get", schema, key], env=env, capture_output=True, text=True, timeout=10).stdout.strip().strip("'")
        out += [f"{key} is {got!r}"] * (got != value)
    return out


def untouched(proof, env):
    """The files of `start` that nobody changed: then the program did not do it, whatever another file says."""
    return [path for path, words in proof["start"]["files"].items() if place(path, env).is_file() and place(path, env).read_text().strip() == words.strip()]


def no_proof(result):
    """After a lap of a brain that does nothing: why this case proves nothing, or nothing. Only the check itself may have said no."""
    if result["judgement"] == UNJUDGED and not result.get("proof"):
        return ""
    if result["judgement"] == INVALID:
        return "it was not measured"
    if result["judgement"] != FAILED:
        return "it was happy with nothing done"
    return "only the end of the turn or a side effect said no, and not its check" if result["why"] in ("", NEVER_ENDED) else ""
