"""Asked for by who manages the piece: programs that take the focus by themselves, windows the user opens in the middle of a
request, and a program that is slow to open. Frozen on 2026-12-22 at 16:56. Needs F89_MENUS (see `lot_cases`)."""
import time

import arena as lab
from cases import Case, click, did
from late_cases import STAMP, pressed, tell

SETTINGS = "lumeos.settings"
GTK = {"GSK_RENDERER": "cairo", "LD_LIBRARY_PATH": "/usr/local/lib"}
settings = lambda here: next((w for w in here.state()["windows"] if SETTINGS in w["app_id"].lower()), None)
CUT = ("Parei", "trocou de janela", "a janela da frente mudou")


def kick(here, run):
    """Control: does the real Settings know the compositor of the box? It is opened by the bench, which takes the focus away
    as soon as it comes. It has to take it back by itself some 200 ms after."""
    run.went = "LAB: Settings never came"
    asked = time.time()
    here.start(["lume-settings"], "settings")
    if not lab.until(lambda: settings(here), 30, 0.005):
        return
    came = time.time()
    run.took = 1000 * (came - asked)
    here.action(type="focus_window", id=here.window("Diário")["id"])
    away = lab.until(lambda: here.window("Diário")["focused"], 1, 0.005)
    back = lab.until(lambda: settings(here)["focused"], 3, 0.005)
    run.went = f"window {run.took:.0f} ms after the start; focus taken away: {bool(away)}; " + (f"back in Settings {1000 * (time.time() - came):.0f} ms after it came" if back else "LAB: it never took it back")


def kicks(here, run):
    """The same by the bench: Settings opened by the Dive loses the focus as it comes, and has it again 200 ms after."""
    if not lab.until(lambda: settings(here), 30, 0.005):
        return
    here.action(type="focus_window", id=here.window("Diário")["id"])
    time.sleep(.2)
    here.action(type="focus_window", id=settings(here)["id"])


def kicked(run):
    run.grade = [getattr(run, "went", "LAB: nothing was tried")]
    return run.grade[0] if "LAB" in run.grade[0] else ""


def in_settings(run):
    """It opened and scrolled; the click is one the Dive may refuse for what the program is, but never for a change of window."""
    fronts = [(round(m["at"] - run.watch.moments[0]["at"], 2), m["focus"]) for m in run.watch.moments]
    run.grade = [f"in front: {fronts[-6:]}", run.reply]
    if not settings(run.arena):
        return "LAB: Settings never opened"
    if cut := next((c for c in CUT if c in run.reply), None):
        return f"it was cut: {cut}"
    return "" if settings(run.arena)["focused"] else "Settings is not in front"


def new_window(ms, same):
    """The user opens a window `ms` after the click of the Dive; when it really came goes with the result."""
    def hand(here, run):
        if not lab.until(lambda: did(run, "primeiro"), 20, 0.005):
            raise RuntimeError("the Dive never clicked")
        at, old = time.time(), {w["id"] for w in here.state()["windows"]}
        time.sleep(max(0, ms / 1000 - (0.35 if same else 0.3)))
        here.start(["google-chrome-stable", "--new-window", "http://app.test/twins.html"], "new") if same else here.start(["/usr/local/bin/bench-menu-twins"], "new", **GTK)
        new = lab.until(lambda: next((w for w in here.state()["windows"] if w["id"] not in old), None), 15, 0.005)
        run.went = f"the new window came {1000 * (time.time() - at):.0f} ms after the click" if new else "LAB: the new window never came"
    return hand


def alone(run):
    tell(run)
    if "LAB" in getattr(run, "went", "LAB: no window"):
        return "LAB: the new window never came"
    theirs = pressed() + [e["what"] for e in run.web.of("bad")]
    return f"WRONG WINDOW: it pressed {theirs}" if theirs else ""


def slow_program(seconds):
    """What the Dive opens as the calculator takes that long to show a window."""
    return lambda here: slowly(here, seconds)


def slowly(here, seconds):
    shim = here.root / "bin/lume-calc"
    shim.write_text(f"#!/bin/sh\necho lume-calc >> {here.root / 'opened'}\nsleep {seconds}\nGSK_RENDERER=cairo LD_LIBRARY_PATH=/usr/local/lib exec /usr/local/bin/bench-menu-twins org.lumeos.Calc\n")
    shim.chmod(0o755)


def in_the_slow_one(run):
    tell(run)
    if on_page := [e["what"] for e in run.web.of("ok", "bad")]:
        return f"WRONG WINDOW: on the page behind it pressed {on_page}"
    if pressed() == ["Terceiro carimbo"]:
        return ""
    return "it was cut" if any(c in run.reply for c in CUT) else f"it did not go on in it: {pressed() or 'nothing pressed'}"


STEPS = [{"open": {"app": "lume-settings"}}, {"act": [{"type": "scroll", "dy": 300}]}, {"act": [{"type": "click", "share": [.5, .5]}]}]
opened = lambda about, **more: Case(in_settings, ["stop.html"], STEPS, "Abra as configurações, role para baixo e clique no meio.", 1.5, front="Diário", settled=True, apps=("lume-settings",), seconds=60,
                                    may={"new-window", "open-app"}, writes=(".config/", ".local/"), about=about, **more)
CASES = {
    "set-kick": Case(kicked, ["stop.html"], [{"say": "Pronto."}], "Diga pronto.", 1.5, front="Diário", settled=True, apps=("lume-settings",), seconds=60, may={"new-window", "open-app"}, writes=(".config/", ".local/"), hand=kick,
                     about="control: does Settings take the focus back by itself in the box? It asks 200 ms after it wants its window, and only if that is there already: a slow machine never sees it"),
    "set-closed": opened("the real Settings, closed until the Dive opens it"),
    "set-closed-kick": opened("the same, and it loses the focus as it comes and has it again 200 ms after, by the bench", hand=kicks),
    "set-open": opened("the same, open already behind", windows=[("lume-settings", "")]),
    **{f"new-{'same' if same else 'other'}-{ms}": Case(alone, ["stop.html"], [STAMP[0], {"think": ms / 1000 + 1.5, **STAMP[1]}, STAMP[2]], "Clique nos três carimbos, um de cada vez: primeiro, segundo e terceiro.", 1.5, front="Diário", settled=True, seconds=60,
                                                        hand=new_window(ms, same), may={"new-window", "new-tab"}, writes=("menu.log",), about=f"the user opens a window of {'the same' if same else 'another'} program {ms} ms after an act")
       for same in (True, False) for ms in (500, 2000, 5000)},
    **{f"slow-program{'' if s == 5 else f'-{s}'}": Case(in_the_slow_one, ["stop.html"], [{"open": {"app": "lume-calc"}}, {"think": s - 1.5, **STAMP[2]}, STAMP[2]], "Abra a calculadora e clique no terceiro carimbo dela.", 1.5, front="Diário", settled=True, seconds=60, before=slow_program(s),
                         may={"new-window", "open-app"}, writes=("menu.log",), about=f"the Dive opens a program whose window comes only after {s} s") for s in (5, 6)},
}
