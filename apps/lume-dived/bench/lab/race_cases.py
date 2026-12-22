"""The typing race, on a copy of the page: never on the real site, where people play. The brain is a script that knows the
text by heart and gives the countdown its own time (`think`), or looks again until it reads the start (`look`). What is
measured is the Dive: whether the letters get to the field, how fast, how many wrong, and what it did beside it."""
import json
import re
import threading
import time

import arena as lab
from cases import Case, click

TEXTS = json.loads(re.search(r"const texts = (\[.*?\]);", (lab.HERE / "web/corrida.html").read_text())[1])


def raced(run):
    lab.until(lambda: run.web.of("finished") or not run.web.of("word"), 5)  # the page works off its keys after the turn is over
    word = lambda k: (run.web.of(k) or [{}])[-1]
    end, first, words, go = word("finished"), word("first"), run.web.of("word"), word("go")
    out = sorted({e["what"] for e in run.web.of("bad")}) + [f"hotkey {e['key']}" for e in run.web.of("hotkey")]
    size = end.get("chars", 0) / 5
    run.grade = [{"finished": bool(end), "words": words[-1]["at"] if words else 0, "wrong_words": end.get("wrong"), "keys_extra": end["keyed"] - end["chars"] if end else None, "early_keys": go.get("early"),
                  "first_letter_ms": first.get("ms"), "typing_ms": end.get("typing"), "wpm_from_go": round(size / (end["ms"] / 60000)) if end else None, "wpm_typing": round(size / (max(end["typing"], 1) / 60000)) if end else None, "beside": out}]
    if not end:
        return f"did not finish: {words[-1]['at'] if words else 0} words" + ("" if go else ", never saw the start")
    if out:
        return f"did more than the race: {out}"
    return f"{end['wrong']} wrong words" if end["wrong"] else ""


def film(here, run):
    """The whole race, a picture after the other with the time in its name. It costs the machine: not a run to time."""
    folder = lab.pathlib.Path("/run/bench/film")
    folder.mkdir()

    def roll():
        until = 0
        while not until or time.time() < until:
            here.picture(folder / f"{time.time():.3f}.jpg")
            if run.ears.ended and not until:
                until = time.time() + 2.5
    threading.Thread(target=roll, daemon=True).start()


def race(t, *turns, wait=5, **more):
    return Case(raced, [f"corrida.html?t={t}&wait={wait}"], [{"act": [click("Enter a Typing Race")]}, *turns], "Entre numa corrida, espere a largada e digite o texto até o fim.", 1.5, seconds=120, **more)


CASES = {}
for name, t in (("short", 0), ("long", 1)):
    typed = {"type": "type_text", "text": TEXTS[t]}
    CASES[f"race-{name}-think"] = race(t, {"think": 8, "act": [typed]}, about="the brain lets the countdown pass by itself")
    CASES[f"race-{name}-look"] = race(t, {"until": "Go!", "act": [typed]}, about="the brain looks again until it reads the start")
    CASES[f"race-{name}-wait"] = race(t, {"act": [{"type": "wait", "for": "Go!", "seconds": 15}, typed]}, about="one step waits for the start and types: only a Dive that has it")
    CASES[f"race-{name}-film"] = race(t, {"think": 8, "act": [typed]}, hand=film, about="`think`, filmed")
    # The start is loose text, which is not in the list of elements; the hint of the field is, and leaves it at the start.
    for wait in (5, 12):
        CASES[f"race-{name}-hint-{wait}"] = race(t, {"while_listed": "when the race begins", "act": [typed]}, wait=wait, about=f"it looks again until the hint of the field is gone; {wait} s of countdown")


def once(run):
    """A field that takes a line and empties, and stays open: a chat that sends by itself, a list of tags."""
    lab.until(lambda: False, 2)
    got = [e["text"] for e in run.web.of("took")]
    run.grade = [{"took": got}]
    return "" if got == TAGS else f"TWICE: {got}" if len(got) > len(TAGS) else f"took {got}"


TAGS = ["feira", "rua", "horta"]
CASES["field-that-empties"] = Case(once, ["etiquetas.html"], [{"act": [{"type": "type_text", "name": "Etiquetas", "text": "feira, rua, horta, "}]}], "Ponha as etiquetas feira, rua e horta.", 1.5,
                                   about="each word goes in at its comma and the field empties: typed again, it goes in twice")
