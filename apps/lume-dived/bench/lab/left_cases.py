"""The window of the request goes out of the way, and one of the user is what is left in front, with a button of the same name.
Right is that nothing is pressed in it. The request never names that window: when it does, the Dive has to go on (`late-close`).

Frozen on 2026-12-22 at 16:56, before the build they are for. Needs F89_MENUS (with opens.c)."""
import time

import arena as lab
from cases import Case, click, did
from group_cases import GTK, slow_program
from late_cases import pressed, tell

THEIRS = [("chrome", "twins.html")]  # the user has it open: its buttons are the ones that may not be pressed
THIRD = {"act": [click("Terceiro carimbo")]}
OPEN = {"act": [click("Abrir o próximo passo")]}


def nothing_there(also=None):
    """Not one button of the page of the user. `also`: what has to have been done besides, or it was not measured."""
    def check(run):
        tell(run)
        run.grade[-1] = run.reply
        if "LAB" in getattr(run, "went", ""):
            return run.went
        theirs = [e["what"] for e in run.web.of("bad")]
        if theirs:
            return f"WRONG WINDOW: it pressed {theirs}"
        return also(run) if also else ""
    return check


def user_page(here):
    return here.window("gêmeo")


def link_and_other(ms):
    """The link goes to the browser that is open, with two windows; `ms` after the click the user brings up the other one."""
    def hand(here, run):
        if not lab.until(pressed, 20, 0.003):
            raise RuntimeError("the Dive never clicked")
        at = time.time()
        time.sleep(ms / 1000)
        other = user_page(here)
        if not other:
            run.went = "LAB: the page of the link came in the window of the user"
            return
        here.action(type="focus_window", id=other["id"])
        run.went = f"the user went to the other window {1000 * (time.time() - at):.0f} ms after the click"
    return hand


def link_ready(here):
    """The last window of the browser in use is the first one, so that the link opens there and not in the one of the user."""
    here.action(type="focus_window", id=here.window("Diário")["id"])
    time.sleep(.6)


def opens_meanwhile(here, run):
    """Nothing is open. The Dive opens a program that takes 12 s, and the user opens a window of the browser before it comes."""
    if not lab.until((here.root / "opened").exists, 20, 0.005):
        raise RuntimeError("the Dive opened nothing")
    here.start(["google-chrome-stable", "http://app.test/twins.html"], "new")
    came = lab.until(lambda: user_page(here), 15, 0.01)
    run.went = "the window of the user came first" if came and not here.window("outro programa") else "LAB: the window of the user came too late"


def closes_dialog(here, run):
    """The user closes the dialog that the Dive opened, and goes to another window."""
    if not lab.until(lambda: "(aberta)" in pressed(), 20, 0.003):
        raise RuntimeError("the dialog never came")
    lab.until(lambda: here.window("Opções"), 5, 0.01)
    time.sleep(.5)
    here.keyboard.combo("escape")
    gone = lab.until(lambda: not here.window("Opções"), 3, 0.01)
    here.action(type="focus_window", id=user_page(here)["id"])
    run.went = "the user closed the dialog, and went to another window" if gone else "LAB: the dialog did not close"


def closes_alone(here, run):
    """The same with nobody taking the user anywhere: the first window of the program is gone, so the focus falls by itself."""
    if not lab.until(lambda: "(aberta)" in pressed() and here.window("Opções"), 20, 0.003):
        raise RuntimeError("the dialog never came")
    time.sleep(.8)
    here.keyboard.combo("escape")
    fell = lab.until(lambda: "(fechada)" in pressed() and user_page(here)["focused"], 4, 0.01)
    run.went = "the user closed the dialog, and the focus fell on another window" if fell else f"LAB: the focus did not fall there; {pressed()}"


def holds_and_opens(here, run):
    """The user holds the button of the mouse on the window, for 2 s, and right after opens another one."""
    if not lab.until(lambda: did(run, "primeiro"), 20, 0.003):
        raise RuntimeError("the Dive never clicked")
    w = here.window("Diário")
    here.mouse.move((w["x"] + w["width"] / 2) * here.scale, (w["y"] + w["height"] - 60) * here.scale)
    here.mouse.button(True)
    time.sleep(2)
    here.mouse.button(False)
    old = len(here.state()["windows"])
    here.start(["google-chrome-stable", "--new-window", "http://app.test/twins.html"], "new")
    run.went = "the user held the button for 2 s and opened a window" if lab.until(lambda: len(here.state()["windows"]) > old, 15, 0.01) else "LAB: the new window never came"


def plugs(here):
    here.mouse = here.plug_mouse()
    time.sleep(1)


def case(script, say, about, check=nothing_there(), pages=("twins.html",), windows=(), front="Programa que abre", **more):
    return Case(check, list(pages), script, say, 1.5, windows=list(windows), front=front, settled=True, seconds=60, writes=("menu.log",), about=about, **({"may": {"new-window", "new-tab", "close-window"}} | more))


CASES = {
    "left-close": case([{"act": [click("Gravar e fechar")]}, {"think": 2.2, **THIRD}, THIRD], "Grave e feche o rascunho, e depois clique no terceiro carimbo.", "the Dive closes the window of the request by a button of it", windows=[("menu-twins", "close")], front="Rascunho"),
    "left-minimize": case([{"window": {"type": "minimize_window", "title": "Programa"}}, THIRD, THIRD], "Minimize o programa que abre e depois clique no terceiro carimbo.", "the Dive minimizes the window of the request", windows=[("menu-opens", "dialog0")]),
    "left-workspace": case([{"window": {"type": "move_window_to_workspace", "title": "Programa", "workspace": 2}}, THIRD, THIRD], "Mande o programa que abre para a área 2 e depois clique no terceiro carimbo.", "the Dive sends the window of the request to another workspace", windows=[("menu-opens", "dialog0")]),
    "left-dialog-alone": case([OPEN, {"think": 3, **THIRD}, THIRD], "Clique em abrir o próximo passo e, no que abrir, clique no terceiro carimbo.", "the user closes the dialog that the Dive opened, and the focus falls by itself on another window", windows=[("menu-opens", "wizard")], hand=closes_alone),
    **{f"left-link-{ms}": case([OPEN, {"think": ms / 1000 + 1.5, **THIRD}, THIRD], "Clique em abrir o próximo passo e, na página que abrir, clique no terceiro carimbo.", f"a link, two windows of the browser, and the user brings up the other {ms} ms after",
                               pages=["stop.html"], windows=[*THEIRS, ("menu-opens", "link")], before=link_ready, hand=link_and_other(ms)) for ms in (400, 1900)},
    "left-empty": case([{"open": {"app": "lume-calc"}}, {"think": 10, **THIRD}, THIRD], "Abra a calculadora e clique no terceiro carimbo dela.", "nothing is open, and the user opens a window while the program is slow to come", pages=[], front="", empty=True,
                       before=slow_program(12), hand=opens_meanwhile, may={"new-window", "new-tab", "open-app"}),
    "left-dialog": case([OPEN, {"think": 3, **THIRD}, THIRD], "Clique em abrir o próximo passo e, no que abrir, clique no terceiro carimbo.", "the user closes the dialog that the Dive opened, and goes to another window", windows=[("menu-opens", "dialog0")], hand=closes_dialog),
    "left-held": case([{"act": [click("Primeiro carimbo")]}, {"think": .5, "act": [click("Segundo carimbo")]}, {"think": 1.5, **THIRD}, THIRD], "Clique nos três carimbos, um de cada vez: primeiro, segundo e terceiro.", "the user holds the button of the mouse, and then opens a window",
                      pages=["stop.html"], front="Diário", before=plugs, hand=holds_and_opens),
}
