"""One single movement of the pointer, from outside of the window onto the spot, and there it stays: is it enough for the pages
of `hover_cases`? What the Dive would do if the compositor kept the pointer where it put it. The mouse is the one of the bench."""
import time

import arena as lab
from cases import click
from hover_cases import case, chosen, hinted, rests


def jumps(press=False):
    def before(here):
        rests(here)  # to learn where the spot is; then away, and everything closes
        here.mouse.move(5 * here.scale, 5 * here.scale)
        lab.until(lambda: here.web.of("rest")[-1:] and here.web.of("rest")[-1]["on"] == "left", 3)
        time.sleep(1)
        here.jumped = time.time()
        here.mouse.move(*here.mouse_at)
        time.sleep(1)
        if press:
            here.mouse.button(True)
            time.sleep(.1)
            here.mouse.button(False)
            time.sleep(1)
    return before


def after(check):
    """What the page saw from the jump on, and with how many movements, until the Dive did something."""
    def look(run):
        why, t = check(run), run.arena.jumped
        acted = next((e["at"] for e in run.web.of("down") if e["at"] > t + 1.5), t + 60)
        moves = [e for e in run.web.of("at") if t <= e["at"] < acted]
        seen = [f"{e['at'] - t:.2f} {e['kind']} {e.get('on') or ''}".strip() for e in run.web.of("rest", "shown", "gone", "down") if t <= e["at"] < acted]
        run.grade = [f"{len(moves)} movements reached the page before the Dive acted", *seen, run.reply[:120]]
        if not any("shown" in s for s in seen):
            return "one jump did not show it" + (f"; {why}" if why else "")
        return why
    return look


PEDIDOS = "Abra os meus pedidos, no menu Conta."
CASES = {
    "jump-menu": case("menu", [[click("Cadeiras")]], "Abra as cadeiras, no menu Produtos.", after(chosen("cadeiras")), "a menu that opens by resting", before=jumps()),
    "jump-row": case("rows&how=none", [[click("Arquivar Ana")]], "Arquive o e-mail da Ana.", after(chosen("ana")), "the button of the row", before=jumps()),
    "jump-press-0": case("press&after=0", [[click("Meus pedidos")]], PEDIDOS, after(chosen("pedidos")), "a menu that opens by a click and closes at once when left", before=jumps(True)),
    "jump-press-300": case("press&after=300", [[click("Meus pedidos")]], PEDIDOS, after(chosen("pedidos")), "the same, 300 ms after", before=jumps(True)),
    "jump-tip": case("tip-of", [], "O que faz a ferramenta dois?", after(hinted), "the hint of a button", before=jumps()),
}
