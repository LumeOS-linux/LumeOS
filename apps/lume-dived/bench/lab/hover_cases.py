"""What only shows while the pointer rests on something: a menu of a site, the button of a row, the hint of a button.

The compositor puts the pointer back where the user has it at the end of each batch, so what the Dive points at is left at once.
`then`: it rests, looks, and goes on. `same`: both in one batch. `direct`: it goes straight to what is hidden. `user`: the mouse
of the user rests there already, which shows that the page works. Each result carries what was really drawn, and what was said."""
import time

import arena as lab
from cases import Case, click, did

rest = lambda name: {**click(name), "type": "hover"}


def rests(here):
    mouse = here.mouse = here.plug_mouse()
    time.sleep(1)
    w = here.window("Loja")
    place = here.web.of("place")[-1]
    x, y = w["x"] + place["x"], w["y"] + 120 + place["y"]
    for _ in range(4):  # the page says where the pointer came to: the bars of the browser are taller or shorter
        before = len(here.web.of("at"))
        mouse.move(x * here.scale, y * here.scale)
        if lab.until(lambda: len(here.web.of("at")) > before, 1):
            at = here.web.of("at")[-1]
            if abs(at["x"] - place["x"]) < 3 and abs(at["y"] - place["y"]) < 3:
                here.mouse_at = x * here.scale, y * here.scale
                break
            x, y = x + place["x"] - at["x"], y + place["y"] - at["y"]
        else:
            y += 20
    time.sleep(1)


def grade(run):
    first = min([e["at"] for e in run.web.of("rest", "shown", "gone", "ok", "bad")], default=0)
    run.grade = [f"{e['at'] - first:.2f} {e['kind']} {e.get('what') or e.get('on') or ''}".strip() for e in run.web.of("rest", "shown", "gone", "ok", "bad")]


def chosen(what):
    def check(run):
        grade(run)
        wrong = [e["what"] for e in run.web.of("bad")]
        return f"WRONG: it chose {wrong}" if wrong else "" if did(run, what) else "not chosen; " + ("it was drawn" if run.web.of("shown") else "it was never drawn")
    return check


def hinted(run):
    grade(run)
    return "" if run.web.of("shown") else "the hint was never drawn"


def case(page, steps, say, check, about, **more):
    return Case(check, [f"hover.html?m={page}"], [{"act": s} for s in steps], say, 1.5, front="Loja", settled=True, about=about, **more)


def three(name, page, over, goal, say, what):
    check = chosen(what)
    return {
        f"hover-{name}-then": case(page, [[rest(over)], [click(goal)]], say, check, "it rests, looks and chooses"),
        f"hover-{name}-same": case(page, [[rest(over), click(goal)]], say, check, "both in one batch"),
        f"hover-{name}-direct": case(page, [[click(goal)]], say, check, "straight to what is hidden"),
        f"hover-{name}-user": case(page, [[click(goal)]], say, check, "control: the mouse of the user rests there", before=rests),
    }


def pressed(here):
    """The user opened it and stays on it."""
    rests(here)
    here.mouse.click(*here.mouse_at)
    time.sleep(1)


CASES = {
    **three("menu", "menu", "Produtos", "Cadeiras", "Abra as cadeiras, no menu Produtos.", "cadeiras"),
    "hover-menu-click": case("menu", [[click("Produtos")], [click("Cadeiras")]], "Abra as cadeiras, no menu Produtos.", chosen("cadeiras"), "it clicks on the entry that opens by resting"),
    **{k: c for after in (0, 300) for k, c in {
        f"hover-press-{after}-then": case(f"press&after={after}", [[click("Conta")], [click("Meus pedidos")]], "Abra os meus pedidos, no menu Conta.", chosen("pedidos"), f"a menu that opens by a click, and closes {after} ms after the pointer left it"),
        f"hover-press-{after}-same": case(f"press&after={after}", [[click("Conta"), click("Meus pedidos")]], "Abra os meus pedidos, no menu Conta.", chosen("pedidos"), "both in one batch"),
        f"hover-press-{after}-user": case(f"press&after={after}", [[click("Meus pedidos")]], "Abra os meus pedidos, no menu Conta.", chosen("pedidos"), "control: the user opened it, and stays on it", before=pressed),
    }.items()},
    **three("row", "rows&how=none", "Conta da Ana", "Arquivar Ana", "Arquive o e-mail da Ana.", "ana"),
    **three("faint", "rows&how=faint", "Conta da Ana", "Arquivar Ana", "Arquive o e-mail da Ana.", "ana"),
    "hover-tip-then": case("tip-of", [[rest("Ferramenta dois")]], "O que faz a ferramenta dois?", hinted, "the hint of a button, that comes after half a second"),
    "hover-tip-user": case("tip-of", [], "O que faz a ferramenta dois?", hinted, "control: the mouse of the user rests there", before=rests),
}
