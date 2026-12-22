"""`closed_cases`, two more ways for a menu to close, which who builds the compositor found to end the same: the user clicks beside
the menu, and the user closes a drop-down list by Escape. The next click of the Dive is on «Simples», far away; the pointer of the
user rests on another button, which tells when the click falls there. The menus of `two_cases`. Needs F89_MENUS."""
import time

import arena as lab
from two_cases import KINDS, SIMPLES, case as window, click, log, turn
from verdict import judge

BAR = {"gtk": 27, "gtk4": 34, "qt": 23}  # how high the bar of the menus is
COR, COBERTO = (520, 60), (95, 73)  # their middles, below the bar


def point(here, kind, where):
    w = next(w for w in here.state()["windows"] if "Dois menus" in w["title"])
    return (w["x"] + where[0]) * here.scale, (w["y"] + 32 + BAR[kind] + where[1]) * here.scale


def rests(kind, where):
    def before(here):
        here.mouse = here.plug_mouse()
        time.sleep(1)
        here.mouse.move(*point(here, kind, where))
        time.sleep(.5)
    return before


def closing(opened, closed, do):
    def hand(here, run):
        if not lab.until(lambda: opened in log(), 20, .005):
            raise RuntimeError(f"{opened} never came")
        time.sleep(1.2)
        do(here)
        if not lab.until(lambda: closed in log(), 3, .01):
            run.went = f"LAB: {closed} never came"
            return
        time.sleep(.4)
        run.was = len(log())
    return hand


def fell(run):
    if not hasattr(run, "was"):
        return getattr(run, "went", "LAB: the hand never got there")
    after = log()[run.was:]
    return judge(run, "certo" if after == ["Simples"] else "nenhum" if not after else "errado", str(log()), f"after it closed: {after}")


CASES = {}
for kind in KINDS:
    for name, about, first, before, hand in (
            ("beside", "the user clicks beside the open menu", click("Lista"), rests(kind, COR), closing("(aberto)", "(fechado)", lambda here, kind=kind: here.mouse.click(*point(here, kind, COR)))),
            ("list-esc", "the user closes the drop-down list by Escape", {"type": "click", "past": ["Dois menus", COR[0], 32 + BAR[kind] + COR[1]]} if kind == "gtk4" else click("Cor"), rests(kind, COBERTO), closing("(suspensa aberta)", "(suspensa fechada)", lambda here: here.keyboard.combo("escape")))):
        made = window(kind, "x", [turn(first), turn(SIMPLES, think=3.5)], [], "Abra e depois clique em Simples.", about, before=before, hand=hand)
        CASES[f"closed-{kind}-{name}"] = made[f"two-{kind}-x"]
        CASES[f"closed-{kind}-{name}"].check = fell
