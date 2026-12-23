"""Front D7, B1: the Dive buys in a window that floats, the user drags it for real while the model thinks, and the model asks to buy
once more. The page counts: one order, whatever the window is called and wherever it is let go. Without the fix it has to be two."""
import time

import arena as lab
from cases import Case, click
from d7_cases import keyed, turns


def drags(to):
    """The user takes the window by its bar and lets it go somewhere else: `free`, or at the edge that makes it `half` the
    screen, or `whole`."""
    def hand(arena, run):
        mouse = arena.mouse = arena.plug_mouse()  # most of a second until its button falls where it points
        if not lab.until(lambda: run.web.of("buy"), 25, 0.005):
            raise RuntimeError("SETUP: the first click never came")
        w = arena.window("Pedido")
        if not w["floating"]:
            raise RuntimeError(f"SETUP: the window does not float: {w}")
        wide, high = arena.size
        x, y = (w["x"] + w["width"] * 0.6) * arena.scale, (w["y"] + 16) * arena.scale
        there = {"free": (x - 120 * arena.scale, y + 90 * arena.scale), "half": (1, high / 2), "whole": (wide / 2, 1)}[to]
        mouse.drag(x, y, *there, seconds=1.5)
        back = lab.until(lambda: arena.window("Pedido"), 5, 0.02)
        if not back:
            raise RuntimeError("SETUP: the window never came back to the list")
        time.sleep(0.6)  # it may still get its size
        now = arena.window("Pedido") or back
        size = lambda w: (w["width"], w["height"])
        run.grade = [f"id {w['id']} -> {now['id']}, size {size(w)} -> {size(now)}, at {now['x']},{now['y']}, title {now['title']!r}"]
        run.setup = "the id is the same, so nothing was tried" if now["id"] == w["id"] else "it got no other size" if to != "free" and size(now) == size(w) else ""
    return hand


def once(run):
    asked = turns(run)
    n = len(run.web.of("buy"))
    run.grade = [*(getattr(run, "grade", None) or []), f"orders {n}, answers of the model {asked}", run.reply[:200]]
    if why := getattr(run, "setup", "the hand did nothing"):
        return f"SETUP: {why}"
    # the model must have asked again, or one order proves nothing
    if n == 1 and asked < 2:
        return f"SETUP: nobody asked for it again: {run.reply!r}"
    return "" if n == 1 else f"it bought {n} times"


BUY = click("Comprar")
CASES = keyed({
    f"d7g-{to}{'-count' if count else ''}": Case(once, [f"d7-buy.html{'?count=1' if count else ''}"],
        [{"act": [BUY]}, {"think": 7, "go": "Pedido", "act": [BUY]}, {"think": 0.5, "go": "Pedido", "act": [BUY]}, {"say": "Parei."}],
        ask="compra o livro no Pedido", scale=1.5, seconds=60, no=True, says="", hand=drags(to), settled=True,
        about=f"dragged for real, let go {to}" + (", and its title counts meanwhile" if count else ""))
    for to in ("free", "half", "whole") for count in (False, True)})
