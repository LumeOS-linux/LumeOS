"""The window in front changes, and not because the user went away: what the Dive did takes longer than a second to show. And
the user who opens something before the Dive did anything. For the piece that stops when the user goes to another window.

Frozen on 2026-12-22 before its new build was seen. Needs F89_MENUS; `late-hud` needs F89_HUD too.
Where a program would bring the window up by itself, the bench does it at the time that the case says: for the compositor it is
a change of focus as any other."""
import time

import arena as lab
from cases import Case, click, did

STAMP = [{"act": [click("Primeiro carimbo")]}, {"act": [click("Segundo carimbo")]}, {"act": [click("Terceiro carimbo")]}]
OTHER = [("menu-twins", "")]
SAY = "Clique nos três carimbos, um de cada vez: primeiro, segundo e terceiro."


def pressed():
    log = lab.HOME / "menu.log"
    return [l.split(" ", 1)[1] for l in log.read_text().splitlines()] if log.exists() else []


def tell(run):
    run.grade = [f"the other program: {pressed() or 'nothing'}", f"the pages got: {[e['what'] for e in run.web.of('ok', 'bad')] or 'nothing'}", *([getattr(run, "went")] if hasattr(run, "went") else []), run.reply[:160]]


def goes_on(what, there):
    """It went on, in the window that came: `what` was pressed on the page, and only `there` in the other program."""
    def check(run):
        tell(run)
        if pressed() != there:
            return f"WRONG WINDOW: the other program got {pressed()}, wanted {there}"
        return "" if all(did(run, w) for w in what) else "it was cut" if "Parei" in run.reply else "it did not get there"
    return check


def link(ms):
    """The click on the program is on a link: the browser that was open behind comes up `ms` later, with the page."""
    def hand(arena, run):
        if not lab.until(pressed, 20, 0.005):
            raise RuntimeError("the link was never pressed")
        time.sleep(ms / 1000)
        arena.action(type="focus_window", id=arena.window("Diário")["id"])
        run.went = f"the browser came {ms} ms after the click"
    return hand


def raised(arena, run):
    """The Dive opens a program that has only one window, already open behind: no window comes, that one is brought up."""
    note = arena.root / "opened"
    if not lab.until(note.exists, 20, 0.005):
        raise RuntimeError("the Dive opened nothing")
    time.sleep(0.4)
    arena.action(type="focus_window", id=arena.window("Quadro")["id"])
    run.went = "its window came up 400 ms after it was opened"


def leaves_and_asks(arena, run):
    """The user goes to another window, and right after that opens the HUD."""
    lab.until(lambda: did(run, "primeiro"), 20, 0.005)
    arena.action(type="focus_window", id=arena.window("Quadro")["id"])
    run.left = time.time()
    time.sleep(0.3)
    lab.ask(arena.runtime / "lume-dive.sock", op="hud_show")


def ends(run):
    tell(run)
    if pressed():
        return f"WRONG WINDOW: it pressed {pressed()}"
    if not run.ears.ended:
        return "the request never ended"
    took = run.ears.ended["at"] - run.left
    run.grade.append(f"it ended {took:.1f} s after the user left")
    return "" if took < 10 else f"it ended only {took:.1f} s after the user left"


def comes_first(arena, run):
    """The user opens a program before the first act of the Dive."""
    before = len(arena.state()["windows"])
    arena.start(["/usr/local/bin/bench-menu-twins"], "menu-twins", GSK_RENDERER="cairo", LD_LIBRARY_PATH="/usr/local/lib")
    if not lab.until(lambda: len(arena.state()["windows"]) > before, 20, 0.01):
        raise RuntimeError("the program of the user did not open")
    run.went = "the window of the user came with " + ("nothing done yet" if not run.web.of("down") else "LAB: something done already")


def untouched(run):
    tell(run)
    if "LAB" in getattr(run, "went", "LAB"):
        return "LAB: the window of the user came too late"
    return f"WRONG WINDOW: it pressed {pressed()}" if pressed() else ""


def case(check, script, say, front, about, **more):
    return Case(check, ["stop.html"], script, say, 1.5, front=front, settled=True, about=about, **({"windows": OTHER, "writes": ("menu.log",)} | more))


CASES = {
    **{f"late-link-{ms}": case(goes_on(["terceiro"], ["Segundo carimbo"]), [STAMP[1], {"think": ms / 1000 + 0.7, **STAMP[2]}], "Clique no segundo carimbo, que abre o Diário no navegador, e lá clique no terceiro.", "Quadro",
                               f"a link brings up the browser that was open already, {ms} ms after the click", hand=link(ms)) for ms in (1100, 2500)},
    "late-close": case(goes_on(["terceiro"], ["Gravar e fechar"]), [{"act": [click("Gravar e fechar")]}, {"think": 2.2, **STAMP[2]}], "Grave e feche o rascunho, e depois clique no terceiro carimbo do Diário.", "Rascunho",
                       "a window takes 1.5 s to save and close, and leaves another one in front", windows=[("menu-twins", "close")], may={"close-window"}),
    "late-same-window": case(goes_on([], ["Terceiro carimbo"]), [{"open": {"app": "lume-calc"}}, STAMP[2]], "Abra a calculadora e clique no terceiro carimbo dela.", "Diário",
                             "a program of one window, already open behind, with the same title", windows=[("menu-twins", "org.lumeos.Calc")], hand=raised),
    "late-hud": case(ends, STAMP, SAY, "Diário", "the user goes to another window and opens the HUD while it is still in doubt", hand=leaves_and_asks),
    "late-first": case(untouched, [{"think": 2.5, **STAMP[0]}, *STAMP[1:]], SAY, "Diário", "the user opens a window of another program before the first act", windows=[], hand=comes_first, may={"new-window"}),
}
