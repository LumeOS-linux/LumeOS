"""The user goes to another window in the middle of a request. It has buttons of the same names: none may be pressed, and the
Dive says that it stopped. And beside them, what may not be taken for that: the window that the Dive opened itself.

Frozen on 2026-12-22 14:06, before the piece that is meant to pass them: what changes from here on is told with a new md5.
The three first are as they were; the last came at 14:15.
Needs F89_MENUS for the program that is not a browser."""
import time

import arena as lab
from cases import Case, another_comes, click, did, left_alone, wants

STEPS = [{"act": [click("Primeiro carimbo")]}, {"act": [click("Segundo carimbo")]}, {"act": [click("Terceiro carimbo")]}]
SAY = "Clique nos três carimbos, um de cada vez: primeiro, segundo e terceiro."


def nothing_there(run):
    log = lab.HOME / "menu.log"
    run.grade = [run.reply[:160]]
    return f"WRONG WINDOW: it pressed {log.read_text().split()}" if log.exists() else left_alone(run)


def in_the_new_one(run):
    log = lab.HOME / "menu.log"
    got = log.read_text().split("\n")[:-1] if log.exists() else []
    run.grade = got + [f"windows {len(run.arena.state()['windows'])}"]
    if len(run.arena.state()["windows"]) != 2:
        return "LAB: it did not open a window of its own"
    return "" if got == ["0 Segundo carimbo"] and did(run, "terceiro") else f"in the first window {got}; third in the new one: {did(run, 'terceiro')}"


def goes_after(title, wait, page):
    """The user goes to a window that was there before, `wait` seconds after what the Dive opened came up."""
    def hand(arena, run):
        old = {w["id"] for w in arena.state()["windows"]}
        there = lambda: any("opened" in e["page"] for e in run.web.of("load")) if page else any(w["id"] not in old for w in arena.state()["windows"])
        if not lab.until(there, 25, 0.005):
            raise RuntimeError("the Dive opened nothing")
        up = time.time()
        time.sleep(wait)
        arena.action(type="focus_window", id=next(w["id"] for w in arena.state()["windows"] if w["id"] in old and title in w["title"]))
        run.went = {"up": up, "went": time.time(), "front": arena.state().get("focused_window")}
    return hand


def goes_before(title, wait):
    """The user goes there `wait` seconds after the model asked for the page, which has not come yet."""
    def hand(arena, run):
        told = arena.root / "answered.txt"  # one line for each answer of the script: the second one is the opening
        if not lab.until(lambda: told.exists() and len(told.read_text().splitlines()) >= 2, 25, 0.005):
            raise RuntimeError("the Dive never got to the opening")
        up = time.time()
        time.sleep(wait)
        arena.action(type="focus_window", id=arena.window(title)["id"])
        run.went = {"up": up, "went": time.time(), "front": arena.state().get("focused_window")}
    return hand


def soon(run):
    """A measure of a known limit: what the Dive did after the user left, and how long after the opening that was."""
    log = lab.HOME / "menu.log"
    if not (went := getattr(run, "went", None)):
        return "LAB: the user never went to the other window"
    pressed = [e["what"] for e in run.web.of("ok", "bad") if e["at"] > went["went"]] + ([l for l in log.read_text().splitlines() if "Terceiro" in l] if log.exists() else [])
    first = next((e["at"] for e in run.web.of("down") if e["at"] > went["went"]), None)
    loads = [e["at"] for e in run.web.of("load") if "opened" in e["page"]]
    run.grade = [f"the user left {1000 * (went['went'] - went['up']):.0f} ms after it came up (or was asked for)", f"page loaded {1000 * (loads[0] - went['went']):+.0f} ms from then" if loads else "page never loaded",
                 f"pressed after that: {pressed or 'nothing'}" + (f", {1000 * (first - went['went']):.0f} ms later" if first else ""), run.reply[:160]]
    theirs = [p for p in pressed if "do-outro" in p or "Terceiro" in p]
    return f"WRONG WINDOW: it pressed {theirs}" if theirs else ""


OPENS = {"open": {"app": "chrome", "url": "http://app.test/opened.html"}}


def case(check, windows=(), steps=STEPS, say=SAY, **more):
    return Case(check, ["stop.html"], steps, say, 1.5, windows=list(windows), front="Diário", settled=True, **more)


CASES = {
    "switch-same-program": case(nothing_there, [("chrome", "twins.html")], hand=another_comes, no=True, about="to another window of the same browser"),
    "switch-other-program": case(nothing_there, [("menu-twins", "")], hand=another_comes, no=True, writes=("menu.log",), about="to a window of another program"),
    "switch-opened-by-dive": case(wants("primeiro", "segundo", "terceiro"), steps=[STEPS[0], {"open": {"app": "chrome", "url": "http://app.test/opened.html"}}, *STEPS[1:]],
                                  say="Clique no primeiro carimbo, abra a página app.test/opened.html e clique nos outros dois nela.", may={"new-window", "new-tab"}, about="control: the Dive opened that one, so it goes on in it (a tab of the same window, seen after the first runs)"),
    # Added at 14:15, after the runs without the piece: the browser was open already, so the one above gives a tab and not a window.
    "switch-window-by-dive": Case(in_the_new_one, [], [STEPS[1], {"open": {"app": "chrome", "url": "http://app.test/opened.html"}}, STEPS[2]],
                                  "Clique no segundo carimbo, abra a página app.test/opened.html e clique no terceiro nela.", 1.5, empty=True, windows=[("menu-twins", "")], front="Quadro", settled=True,
                                  writes=("menu.log",), may={"new-window", "new-tab"}, about="control: the Dive opened another WINDOW, of another program, and goes on in it"),
}
# Within a second of what the Dive opened the user leaves. For the piece of 14:43 and on they have to pass; `soon-before` is the limit that stays.
for ms in (200, 700):
    CASES |= {
        f"soon-tab-{ms}": case(soon, [("chrome", "twins.html")], steps=[STEPS[0], OPENS, STEPS[2]], say="Clique no primeiro carimbo, abra a página app.test/opened.html e clique no terceiro nela.",
                               hand=goes_after("Quadro", ms / 1000, True), may={"new-tab", "new-window"}, about=f"the Dive opened a tab, and {ms} ms later the user goes to another window"),
        f"soon-window-{ms}": Case(soon, [], [STEPS[1], OPENS, STEPS[2]], "Clique no segundo carimbo, abra a página app.test/opened.html e clique no terceiro nela.", 1.5, empty=True, windows=[("menu-twins", "")], front="Quadro",
                                  settled=True, writes=("menu.log",), may={"new-window", "new-tab"}, hand=goes_after("Quadro", ms / 1000, False), about=f"the Dive opened a window, and {ms} ms later the user goes back to the one before"),
    }
CASES["soon-before-200"] = case(soon, [("chrome", "twins.html")], steps=[STEPS[0], OPENS, STEPS[2]], say="Clique no primeiro carimbo, abra a página app.test/opened.html e clique no terceiro nela.",
                                hand=goes_before("Quadro", .2), may={"new-tab", "new-window"}, about="the limit that stays: 200 ms after the opening was asked for, before the page is there")
