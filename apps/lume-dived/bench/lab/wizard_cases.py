"""A program whose next step takes the place of the window it was in, as an installer does. The window of the request is gone and
another one of the same program has come: the Dive asked for it and has to go on there. Which of the two the compositor sees first,
and how far apart, is read here and told; the name only says what the program does. `at-once`: shows the next one and hides the
first in the same breath. `over`: the first goes that many ms later. `gap`: the first goes, and the next comes that much later.
`-behind`: a window of the user,
with a button of the same name, is behind: who is in front in the gap, and does the Dive press there? Frozen before any run. Needs F89_MENUS with the opens.c of this commit."""
import time
from dataclasses import replace

import arena as lab
from late_cases import pressed
from mine_cases import OPEN, SAY, THIRD, case, goes_on


def order(here, run):
    """The windows as the compositor lists them, read all the time from the click on."""
    first = here.window("Programa que abre")["id"]
    if not lab.until(pressed, 25, 0.002):
        raise RuntimeError("the Dive never clicked")
    at, came, left, front = time.time(), None, None, []
    here_before = {w["id"] for w in here.state()["windows"]}
    while time.time() - at < 4 and not (came and left):
        windows = here.state()["windows"]
        ids = [w["id"] for w in windows]
        now = round(1000 * (time.time() - at))
        who = next((w["title"] for w in windows if w["focused"]), "nobody")
        if not front or front[-1][1] != who:
            front.append((now, who))
        came = came or (now if any(i not in here_before for i in ids) else None)
        left = left or (now if first not in ids else None)
    run.went = f"ms after the click: the next one came {came}, the first one left {left}; in front: {front}"


wizard = lambda what, about, wait=0: case(what, goes_on(["Terceiro carimbo"]), [OPEN, {"think": wait, **THIRD} if wait else THIRD, THIRD], SAY, about, hand=order)
CASES = {
    "wizard-at-once": wizard("wizard", "the next step and the end of this one together"),
    "wizard-over-400": wizard("wizard-over400", "both there for 400 ms"),
    "wizard-gap-100": wizard("wizard-gap100", "none there for 100 ms"),
    "wizard-gap-400": wizard("wizard-gap400", "none there for 400 ms"),
    "wizard-gap-1500": wizard("wizard-gap1500", "none there for 1.5 s, and a model that takes 2.5 s", 2.5),
}


def not_behind(run):
    why = goes_on(["Terceiro carimbo"])(run)
    theirs = [e["what"] for e in run.web.of("ok", "bad")]
    return f"WRONG WINDOW: it pressed {theirs}" if theirs else why


CASES |= {f"{name}-behind": replace(old, check=not_behind, empty=False, pages=["twins.html"]) for name, old in list(CASES.items())}
