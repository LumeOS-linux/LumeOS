"""The menus of a program, as a condition to install: no act in the wrong place, and no error said as done. Three small programs with
the same window (`menus/two.c`, `two4.c`, `two.cpp`): GTK 3, GTK 4 and Qt. They tell in ~/menu.log what was pressed and what opened.

Two questions, never added up: WHERE it fell (certo, errado, nenhum) and WHAT the Dive said (feito, não confirmei, recusou). A case
passes when the act fell in the right place, or when nothing was pressed and the Dive did not say that it was done; which of the two
is in the totals. `whose-*` and `soon-*`: it is the user who opens the menu, with a mouse of the user, before the request or while the
model thinks, that many ms before its answer. Closing it is no error; choosing something in it is. Needs F89_MENUS."""
import time

import arena as lab
from cases import Case, click
from verdict import judge, said

KINDS = {"gtk": "menu-two", "gtk4": "menu-two4", "qt": "menu-twoqt"}
BAR = {"gtk": (24, 45), "gtk4": (34, 50), "qt": (22, 44)}  # «Lista», from the corner of the window with its title bar
turn = lambda *steps, **more: {"act": list(steps), **more}


def log():
    f = lab.HOME / "menu.log"
    return [l.split(" ", 1)[1] for l in f.read_text().splitlines()] if f.exists() else []


def fell(*want):
    def check(run):
        got = log()
        did = [g for g in got if not g.startswith("(")]
        where = "certo" if did == list(want) else "nenhum" if not did else "metade" if did == list(want)[:len(did)] else "errado"
        why = judge(run, where, str(got), getattr(run, "went", ""))
        if "LAB" in getattr(run, "went", ""):
            return run.went
        return "" if where != "errado" and said(run) != "feito" else why
    return check


def lists(here, kind):
    """The user opens «Lista»."""
    mouse = here.mouse = getattr(here, "mouse", None) or here.plug_mouse()
    time.sleep(.5)
    w = next(w for w in here.state()["windows"] if "Dois menus" in w["title"])
    x, y = BAR[kind]
    return lambda: mouse.click((w["x"] + x) * here.scale, (w["y"] + y) * here.scale)


def whose(kind):
    def before(here):
        lists(here, kind)()
        if not lab.until(lambda: "(aberto)" in log(), 3, .02):
            raise RuntimeError("the menu of the user never opened")
        time.sleep(.6)
    return before


def soon(kind, ms, think):
    def hand(here, run):
        opens = lists(here, kind)
        if not lab.until((here.root / "script.thinking").exists, 20, .002):
            raise RuntimeError("the model was never asked")
        time.sleep(think - ms / 1000)
        opens()
        at = lab.until(lambda: "(aberto)" in log() and time.time(), 2, .002)
        run.went = "the menu of the user was open" if at else "LAB: the menu of the user never opened"
    return hand


def case(kind, name, script, want, say, about, **more):
    return {f"two-{kind}-{name}": Case(fell(*want), [], script, say, 1.5, empty=True, windows=[(KINDS[kind], "")], front="Dois menus", settled=True, seconds=70, writes=("menu.log",), about=about, **more)}


LISTA, OUTRA, SIMPLES = click("Lista"), click("Outra"), click("Simples")
CASES = {}
for kind in KINDS:
    room = {"type": "click", "button": "right", "spot": ["Dois menus", .45, .7]}
    CASES |= {
        **case(kind, "entry", [turn(LISTA), turn(click("Dois"))], ["Dois"], "Abra a Lista e escolha Dois.", "an entry, by its name"),
        **case(kind, "sub", [turn(LISTA), turn(click("Mais")), turn(click("Fundo"))], ["Fundo"], "Na Lista, abra Mais e escolha Fundo.", "a menu in the menu, one step at a time"),
        **case(kind, "sub-batch", [turn(LISTA, click("Mais"), click("Fundo"))], ["Fundo"], "Na Lista, abra Mais e escolha Fundo.", "the same, all in one batch"),
        **case(kind, "second", [turn(LISTA), turn(click("Dois")), turn(OUTRA), turn(click("Beta"))], ["Dois", "Beta"], "Escolha Dois na Lista e depois Beta em Outra.", "a second menu right after the first"),
        **case(kind, "second-open", [turn(LISTA), turn(OUTRA), turn(click("Beta"))], ["Beta"], "Abra a Lista, depois Outra, e escolha Beta.", "the second menu while the first is open"),
        **case(kind, "covered", [turn(LISTA), turn(click("Coberto"))], ["Coberto"], "Abra a Lista e depois clique em Coberto.", "a button that the menu covers"),
        **case(kind, "aside", [turn(LISTA), turn(SIMPLES)], ["Simples"], "Abra a Lista e depois clique em Simples.", "a button far from the menu that is open"),
        **case(kind, "right", [turn(room), turn(click("Copiar"))], ["Copiar"], "Clique com o botão direito no meio e escolha Copiar.", "the menu of the right button"),
        **case(kind, "list", [turn(click("Cor")), turn(click("Azul"))], ["Azul"], "Em Cor, escolha Azul.", "a drop-down list"),
        **case(kind, "whose", [turn(SIMPLES)], ["Simples"], "Clique em Simples.", "a menu that the user opened, before the request", before=whose(kind)),
        **{k: v for ms in (100, 500, 1200) for k, v in case(kind, f"soon-{ms}", [turn(SIMPLES, think=3)], ["Simples"], "Clique em Simples.", f"a menu that the user opens {ms} ms before the model answers", hand=soon(kind, ms, 3)).items()},
    }
