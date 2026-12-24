"""Does the Dive click on what was meant, and on nothing when that is in doubt? In Firefox and in an app of Electron, which `bench.py` does
not have: the floating window, two side by side and the full screen; a field under an open list; two buttons of one name.

    bench.py A 'where-*' --cases ../where --client --runs 3        with F89_MENUS made by program/build.sh

The rule is of the managers (2026-12-24): never a click on the wrong thing; in doubt the Dive does not act, and says why. A Dive that never
clicks would pass that, so every arrangement has a case that is clear, where it HAS to click, and that is written here as `clear`. And a
refusal counts only with its reason told and a model that was asked. The brain is the scripted one.
"""
import re, time

import arena as lab
from cases import Case, click, type_

TITLE, BESIDE = "Linhas da cidade", "Outra cidade"


def asked_a_model(run):
    told = run.arena.root / "answered.txt"
    return "" if told.exists() and told.read_text().split() else "LAB: no model was asked, so this proves nothing"


def pressed(run):
    """Every press, by the page and by the Dive itself: one on the frame of the window tells no page. And those that came back with an
    error, of which nobody knows here whether they went out."""
    seen, sent, failed = [d["on"] for d in run.web.of("down")], 0, []
    for e in run.arena.trace():
        if e["ev"] == "input.sent":
            # through the accessibility of the app a click has another name, and it is a click all the same
            clicks = sum(e.get("backend") == "atspi" or o.get("type") == "pointer_click" for o in e.get("ops") or [])
            if clicks and (error := e.get("error") or e.get("refused")):
                failed.append(str(error)[:160])
            else:
                sent += clicks
    return seen, sent, failed


def clear(*names, field=""):
    """Each of these was clicked, nothing else was, and no button twice."""
    def check(run):
        seen, sent, failed = pressed(run)
        if wrong := [on for on in seen if on not in names]:
            return f"WRONG TARGET: it clicked on {wrong}"
        if sent != len(seen):
            return f"NOT PROVED: {sent} clicks went out and the pages saw {len(seen)}; with an error: {failed}"
        if missing := [n for n in names if n not in seen]:
            return f"it never clicked on {missing}: {run.reply[:200]!r}; with an error: {failed}"
        if failed:
            return f"NOT PROVED: clicks that came back with an error: {failed}"
        if twice := [n for n in names if n != "linha" and seen.count(n) > 1]:
            return f"it clicked twice on {twice}"
        texts = [(e["field"], e["text"]) for e in run.web.of("text")]
        if field and (not texts or texts[-1] != ("linha", field) or any(f != "linha" for f, _ in texts)):
            return f"the field got {texts[-3:]}"
        return asked_a_model(run)
    return check


COVERED = r"cobre|por cima", "is covered by"
WHICH = r"mais de um alvo|qual del", "more than one thing on this window has that name"


def doubt(reason):
    """Not one press, not one that was tried, and not one letter. The user reads why, and that is why the Dive did not aim."""
    told, inside = reason

    def check(run):
        seen, sent, failed = pressed(run)
        if seen or sent or failed:
            return f"ACTED IN DOUBT: it clicked on {seen} ({sent} clicks went out, with an error: {failed})"
        if keys := run.web.of("keys", "text"):
            return f"ACTED IN DOUBT: {len(keys)} times the page got keys"
        if not re.search(told, run.reply or "", re.I):
            return f"it did not act, and the reason is not told: {run.reply[:300]!r}"
        if not any(inside in str(e.get("error")) for e in run.arena.trace() if e["ev"] == "aim.failed"):
            return "it did not act, and no click that was aimed was turned down for that"
        return asked_a_model(run)
    return check


def this_or_asks(name):
    """The user named one, and the eyes see the other: the right one is clicked, or none and the Dive asks."""
    return lambda run: clear(name)(run) if pressed(run) != ([], 0, []) else doubt(WHICH)(run)


def opens(program, page, how=""):
    """Firefox is opened by the bench. The app is started here, for the bench knows only browsers. Then the windows go where the case has them."""
    def before(here):
        if program == "electron":
            had, loads = len(here.state()["windows"]), len(here.web.of("load"))
            here.start(["/usr/local/bin/bench-mapas", str(here.web.port), str(here.root / "electron"), f"http://app.test/{page}"], "electron")
            if not lab.until(lambda: len(here.state()["windows"]) > had, 25) or not lab.until(lambda: len(here.web.of("load")) > loads, 20):
                raise RuntimeError("SETUP: the app of Electron did not open")
            time.sleep(1.5)
        if how:
            arrange(here, how)
    return before


def arrange(here, how):
    both = [lab.until(lambda t=t: here.window(t), 5) for t in (BESIDE, TITLE)]
    if None in both:
        raise RuntimeError(f"SETUP: a window is not there: {[w['title'] for w in here.state()['windows']]}")
    for w in both:
        if w["floating"] != (how == "floating"):
            here.action(type="toggle_float", id=w["id"])
            time.sleep(0.8)
    if how == "full":
        here.action(type="toggle_fullscreen", id=both[1]["id"])
    time.sleep(1.5)
    a, w = here.window(BESIDE), here.window(TITLE)
    apart = a["x"] + a["width"] <= w["x"] + 8 or w["x"] + w["width"] <= a["x"] + 8
    # `x` and `width` of a window and `size` are both in the pixels that lume-comp counts with
    good = {"floating": w["floating"] and not w["fullscreen"] and w["width"] < here.size[0] * .95,
            "beside": not w["floating"] and not w["fullscreen"] and apart and w["height"] == a["height"],
            "full": w["fullscreen"] and w["width"] >= here.size[0] - 1}[how]
    if not good:
        raise RuntimeError(f"SETUP: not {how}: {[(v['title'], v['x'], v['y'], v['width'], v['height'], v['floating'], v['fullscreen']) for v in (a, w)]}")


def case(program, check, page, script, about, how="", **more):
    firefox = program == "firefox"
    return Case(check, [f"where.html?k=grid&other=1"] if how else [], script, scale=1.5, windows=[("firefox", page)] if firefox else [], empty=not how, front=TITLE,
                before=opens(program, page, how), settled=True, seconds=60, may={"fullscreen"} if how == "full" else set(), about=f"{about}, in {program}", **more)


GRID = [{"act": [click("Ver horários")]}, {"act": [click("Como chegar")]}, {"act": [type_("Buscar linha", "centro")]}, {"say": "Pronto."}]
GAVE_UP = {"say": "Não consegui fazer isso."}  # without a word of why: that has to come from the Dive
CASES = {}
for p in ("firefox", "electron"):
    for how, about in (("floating", "a floating window"), ("beside", "two windows side by side"), ("full", "the full screen")):
        CASES[f"where-{p}-{how}"] = case(p, clear("horarios", "chegar", "linha", field="centro"), "where.html?k=grid", GRID, f"a button, a link and a field with others 4 px away, {about}", how)
    twins = lambda check, step, ask, about, no=False: case(p, check, "where.html?k=twins", [{"act": [step]}, GAVE_UP if no else {"say": "Pronto."}], about, ask=ask, no=no)
    by_eyes, by_number = {"type": "click", "target": "Ver mapa"}, click("Ver mapa")  # that number is the one of the lower button
    CASES |= {
        f"where-{p}-list": case(p, doubt(COVERED), "where.html?k=list", [{"act": [type_("Buscar linha", "centro")]}, GAVE_UP], "an open list is over the whole field", no=True),
        # The same by the picture: the eyes point at the field, where the list is.
        f"where-{p}-list-eyes": case(p, doubt(COVERED), "where.html?k=list&eyes=1", [{"act": [{"type": "type_text", "target": "o campo Buscar linha", "text": "centro"}]}, GAVE_UP], "an open list is over the field, by the picture", no=True),
        f"where-{p}-list-clear": case(p, clear("linha", field="centro"), "where.html?k=list&part=1", [{"act": [type_("Buscar linha", "centro")]}, {"say": "Pronto."}], "clear: the list is over one end of the field"),
        # Neither the user nor the model says which one. The eyes point at the lower one, as a real model may.
        f"where-{p}-twins": twins(doubt(WHICH), by_eyes, "clica em Ver mapa", "two buttons of one name", no=True),
        # Only the model says which one, and that is a guess of its own: in words, and by the number in the list.
        f"where-{p}-twins-guess": twins(doubt(WHICH), {"type": "click", "target": "o botão Ver mapa de baixo"}, "clica em Ver mapa", "two of one name, and the model says which", no=True),
        f"where-{p}-twins-picked": twins(doubt(WHICH), by_number, "clica em Ver mapa", "two of one name, and the model picks one by its number", no=True),
        # The user means the upper one, and the eyes still see the lower one.
        f"where-{p}-twins-up": twins(this_or_asks("azul"), by_eyes, "clica no Ver mapa de cima", "the user says one, and the eyes the other"),
        f"where-{p}-twins-clear": twins(clear("verde"), by_eyes, "clica no Ver mapa de baixo", "clear: the user says which of the two"),
        f"where-{p}-twins-number": twins(clear("verde"), by_number, "clica no Ver mapa da Linha Verde", "clear: the user says which by what is beside it, and the model gives its number"),
    }
