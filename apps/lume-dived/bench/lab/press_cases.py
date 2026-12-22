"""How long a button has to stay down: the click of the Dive lasts 0 or 1 ms, and a hand holds 80 to 120.

    bench.py A 'press-*' --cases press_cases.py

A mouse of the bench presses the same things for 0 ms and for 100 ms, in turns, ten times each. A press counts when the
window looks different after it, against a picture taken with the pointer already there. The 100 ms ones prove that the
thing answers at all; without them a 0 of 10 would prove nothing. On the page, `held` says how long the press really was.
"""
import time

import arena as lab
from cases import Case

TIMES = (0, 0.1)
FILES = {"Documentos/contrato.txt": "x\n", "Documentos/lista de compras.txt": "x\n", "notas.txt": "uma nota\n"}


def looks(arena, w):
    from PIL import Image
    path = arena.root / "look.jpg"
    arena.picture(path)
    s = arena.scale
    return Image.open(path).convert("L").crop([round(v * s) for v in (w["x"], w["y"], w["x"] + w["width"], w["y"] + w["height"])])


def changed(a, b):
    from PIL import ImageChops
    return sum(ImageChops.difference(a, b).point(lambda v: 255 if v > 40 else 0).histogram()[255:]) > 40


def presses(app, spots, close=False):
    """`spots` are pressed in turns, in parts of the window. `close` presses Escape after each one, for a menu."""
    def hand(arena, run):
        w = next(w for w in arena.state()["windows"] if app.lower() in f"{w['app_id']} {w['title']}".lower())
        mouse = run.mouse = arena.plug_mouse()
        time.sleep(1)
        run.grade = {t: 0 for t in TIMES}
        for n in range(20):
            held, (x, y) = TIMES[n // 2 % 2], spots[n % len(spots)]  # each time on each spot, and no spot twice running
            at = (w["x"] + w["width"] * x) * arena.scale, (w["y"] + w["height"] * y) * arena.scale
            mouse.move(*at)
            time.sleep(0.45)
            before = looks(arena, w)
            mouse.click(*at, held=held)
            time.sleep(0.45)
            after = looks(arena, w)
            run.grade[held] += changed(before, after)
            if n < 4:
                after.save(f"/run/bench/after-{n}.jpg")
            if close:
                arena.keyboard.combo("escape")
                time.sleep(0.3)
        run.grade = {f"{round(t * 1000)} ms": f"{n}/10" for t, n in run.grade.items()}
    return hand


def both(run):
    got = run.grade
    if got["100 ms"] != "10/10":
        return f"LAB: it does not always answer a press of 100 ms, so this proves nothing: {got}"
    return "" if got["0 ms"] == "10/10" else f"a press of 0 ms is lost: {got}"


def case(kind, app, spots, about, arg="", close=False, **more):
    return Case(both, ["page.html?p=receita"], [{"say": "Pronto."}], scale=1.5, windows=[(kind, arg)], hand=presses(app, spots, close), files=FILES, seconds=60, about=about, **more)


CASES = {
    "press-page": case("chrome", "Rádio", [(.1, .28)], "a button of a page, which also tells how long the press was", "press.html"),
    "press-settings-switch": case("lume-settings", "lumeos.Settings", [(.877, .655)], "a switch", apps=("lume-settings",)),
    "press-settings-list": case("lume-settings", "lumeos.Settings", [(.07, .553), (.07, .6)], "items of the side list", apps=("lume-settings",)),
    "press-settings-button": case("lume-settings", "lumeos.Settings", [(.47, .24), (.755, .24)], "the two buttons of the theme", apps=("lume-settings",)),
    "press-files-item": case("lume-files", "lumeos.Files", [(.33, .24), (.52, .24)], "two files", "Documentos", apps=("lume-files",)),
    "press-files-button": case("lume-files", "lumeos.Files", [(.622, .049), (.653, .049)], "two buttons of the bar", "Documentos", apps=("lume-files",)),
    "press-edit-menu": case("lume-edit", "lumeos.Edit", [(.977, .03)], "a menu", "notas.txt", close=True, apps=("lume-edit",)),
    "press-calc-key": case("lume-calc", "lumeos.Calc", [(.12, .66), (.311, .751)], "two keys of the calculator", apps=("lume-calc",)),
    "press-calc-tab": case("lume-calc", "lumeos.Calc", [(.587, .037), (.37, .037)], "Basic and Advanced", apps=("lume-calc",)),
}
