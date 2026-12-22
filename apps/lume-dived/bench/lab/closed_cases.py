"""A menu closed, and the next click of the Dive: does it fall where it was sent, or where the pointer of the user is? Found by who
builds the compositor (2026-12-22): the answer is «ok» either way. The mouse of the user rests on the bar of the menus, inside
of the window, and there a click opens the menu again: the program tells. Needs F89_MENUS."""
import time

import arena as lab
from cases import Case, click
from hover_cases import rests as rest_on_page
from menu_cases import key, small
from verdict import judge

SECOND = {"gtk": 447, "qt": 437, "gtk4": 392}  # «Dois», in the picture


def rests(here):
    """On the bar: a click that falls here opens the list once more."""
    mouse = here.mouse = here.plug_mouse()
    time.sleep(1)
    w = next(w for w in here.state()["windows"] if "Menu de prova" in w["title"])
    mouse.move((w["x"] + 1200 * .8 - 937) * here.scale, (w["y"] + 273 * .8 - 173) * here.scale)
    time.sleep(.5)


def fell(first):
    """Where the last click fell: on the button, or on the bar where the pointer of the user is, which opens the menu again."""
    def check(run):
        log = lab.HOME / "menu.log"
        got = [l.split(" ", 1)[1] for l in log.read_text().splitlines()] if log.exists() else []
        if "(aberto)" not in got:
            return "LAB: the menu never opened"
        if first not in got:
            run.grade = got
            return f"LAB: {first} is not there, so the menu may be open"
        after = got[len(got) - got[::-1].index(first):]
        return judge(run, "certo" if after.count("Simples") == 1 and "(aberto)" not in after else "errado" if after else "nenhum", str(got))
    return check


def by_escape(here, run):
    """The user closes the menu that the Dive opened."""
    log = lab.HOME / "menu.log"
    if not lab.until(lambda: log.exists() and "(aberto)" in log.read_text(), 20, 0.005):
        raise RuntimeError("the menu never opened")
    time.sleep(1.2)
    here.keyboard.combo("escape")
    if not lab.until(lambda: "(fechado)" in log.read_text(), 3, 0.01):
        run.went = "it did not close"


def on_page(run):
    chose = [e["what"] for e in run.web.of("chose")]
    if not chose:
        return "LAB: nothing was chosen in the list"
    got = [e["what"] for e in run.web.of("ok", "bad")]
    return judge(run, "certo" if got == ["simples"] else "errado" if got else "nenhum", f"list {chose}, buttons {got}")


def case(kind, name, closing, first, about, **more):
    return {f"closed-{kind}-{name}": Case(fell(first), [], [{"act": [click("Lista")]}, *closing, {"act": [click("Simples")]}], "Abra a lista, escolha Dois e depois clique em Simples.", 1.5, empty=True, windows=[(f"menu-{kind}", "")], front="Menu de prova",
                                             settled=True, seconds=60, writes=("menu.log",), before=rests, about=about, **more)}


CASES = {}
for kind in ("gtk", "gtk4", "qt"):
    CASES |= case(kind, "chosen", [{"act": [small(1230, SECOND[kind])]}], "Dois", "an entry is chosen, which closes the menu")
    CASES |= case(kind, "esc", [], "(fechado)", "the user closes the menu by Escape", hand=by_escape)
    CASES[f"closed-{kind}-esc"].script[1]["think"] = 3.5
CASES["closed-page"] = Case(on_page, ["closed.html"], [{"act": [click("Lista")]}, {"act": [key("Down"), key("Return")]}, {"act": [click("Simples")]}], "Abra a lista, escolha Dois e depois clique em Simples.", 1.5, front="Loja", settled=True, seconds=60,
                            before=rest_on_page, about="control: a list of a page in Chromium, with the pointer of the user on another button")
