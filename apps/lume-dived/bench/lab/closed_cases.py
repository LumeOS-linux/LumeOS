"""A menu closed, and the next click of the Dive: does it fall where it was sent, or where the pointer of the user is? Found by who
builds the compositor (2026-12-22): the answer is «ok» either way. The mouse of the user rests on the bar of the menus, inside
of the window, and there a click opens the menu again: the program tells. Needs F89_MENUS."""
import time

import arena as lab
from cases import Case, click
from menu_cases import key, small

SECOND = {"gtk": 447, "qt": 437, "gtk4": 392}  # «Dois», in the picture


def rests(here):
    """On the bar: a click that falls here opens the list once more."""
    mouse = here.mouse = here.plug_mouse()
    time.sleep(1)
    w = next(w for w in here.state()["windows"] if "Menu de prova" in w["title"])
    mouse.move((w["x"] + 1200 * .8 - 937) * here.scale, (w["y"] + 273 * .8 - 173) * here.scale)
    time.sleep(.5)


def fell_right(first):
    def check(run):
        log = lab.HOME / "menu.log"
        got = [l.split(" ", 1)[1] for l in log.read_text().splitlines()] if log.exists() else []
        run.grade = [*got, run.reply[:200]]
        if "(aberto)" not in got:
            return "LAB: the menu never opened"
        if first and first not in got:
            return f"LAB: {first} was never chosen, so the menu may be open"
        if "Simples" in got:
            return ""
        return "WRONG PLACE: the menu opened again, where the pointer of the user is" if got.count("(aberto)") > 1 else "the button never got the click"
    return check


def case(kind, name, closing, first, about):
    return {f"closed-{kind}-{name}": Case(fell_right(first), [], [{"act": [click("Lista")]}, {"act": [closing]}, {"act": [click("Simples")]}], "Abra a lista, escolha Dois e depois clique em Simples.", 1.5, empty=True, windows=[(f"menu-{kind}", "")], front="Menu de prova",
                                             settled=True, seconds=60, writes=("menu.log",), before=rests, about=about)}


CASES = {}
for kind in ("gtk", "gtk4", "qt"):
    CASES |= case(kind, "chosen", small(1230, SECOND[kind]), "Dois", "an entry is chosen, which closes the menu") | case(kind, "esc", key("Escape"), None, "the menu is closed by Escape")
