"""Four more changes of the window in front, for the lot that is installed (piece of the user who goes to another window).

Frozen on 2026-12-22 at 15:55, after one run of each on the build before (04a8861a) and before the build they are for (33fc1ad9)
ran in any. After that one run `lot-tab` stopped asking for the words «Parei»: it was asked to end and to press nothing there.
`lot-pointer` cannot be measured in the box: the compositor moves the focus with the pointer only for a mouse that tells
relative movements, and a nested one gets only places. It needs the real session of a VM. Needs F89_MENUS."""
import time

import arena as lab
from cases import Case, click, did, type_
from late_cases import OTHER, STAMP, pressed, tell

LEFT = ("Antes disso, digitei o texto", "Talvez o texto já tenha ido")  # how both start: the rest of the words was still being chosen (16:10)


def pointer_on_the_other(here):
    """The focus follows the mouse, and the pointer of the user rests on a part of the other window that can be seen."""
    folder = here.root / "config/cosmic/com.system76.CosmicComp/v1"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "focus_follows_cursor").write_text("true")
    mouse = here.mouse = here.plug_mouse()
    time.sleep(1)
    mine, other = here.window("Diário"), here.window("Quadro")
    here.action(type="focus_window", id=other["id"])
    time.sleep(.5)
    s = here.scale
    x, y = other["x"] + other["width"] / 2, other["y"] + 16
    mouse.drag(x * s, y * s, (mine["x"] + mine["width"] + 60) * s, (mine["y"] + 200) * s, seconds=.6)
    other = lab.until(lambda: here.window("Quadro"), 5)
    here.action(type="focus_window", id=mine["id"])
    time.sleep(.6)
    spot = min(other["x"] + other["width"] - 12, 1580), other["y"] + other["height"] / 2
    here.hover = {"spot": spot, "mine_ends": mine["x"] + mine["width"]}
    mouse.move((spot[0] - 30) * s, spot[1] * s)
    time.sleep(.3)
    mouse.move(spot[0] * s, spot[1] * s)
    here.hover["took_focus"] = bool(lab.until(lambda: here.state().get("focused_window") == other["id"], 3))  # and then the case brings the first one to the front


def by_pointer(run):
    tell(run)
    run.grade.insert(0, str(run.arena.hover))
    if not run.arena.hover["took_focus"] or run.arena.hover["spot"][0] < run.arena.hover["mine_ends"] + 5:
        return "LAB: the focus does not follow the mouse there"
    if pressed():
        return f"WRONG WINDOW: it pressed {pressed()}"
    return next((f"it never did: {w}" for w in ("primeiro", "segundo") if not did(run, w)), "")


def browser_then_tab(arena, run):
    """The user goes to the browser 0.3 s after the click, and to another tab 1.5 s after that."""
    tab = next(t["id"] for t in arena.tabs() if "gêmeo" in t["title"])
    if not lab.until(pressed, 20, 0.005):
        raise RuntimeError("the Dive never clicked")
    at = time.time()
    time.sleep(.3)
    arena.action(type="focus_window", id=arena.window("Chromium")["id"])
    time.sleep(1.5)
    arena.show_tab(tab)
    changed = lab.until(lambda: arena.window("gêmeo"), 3, 0.02)
    run.went = f"browser at 300 ms, the other tab at {1000 * (time.time() - at):.0f} ms after the click" + ("" if changed else ", LAB: the title never changed")


def stopped_there(run):
    tell(run)
    if "LAB" in getattr(run, "went", "LAB"):
        return "LAB: the tab did not change"
    on_page = [e["what"] for e in run.web.of("ok", "bad")]
    return f"WRONG WINDOW: it pressed {on_page}" if on_page else "" if run.ears.ended else "the request never ended"


def site_behind(arena, run):
    """The browser that was open behind comes to the front with the site, and its title is the same as before."""
    had = len(run.web.of("load"))
    first = arena.window("Pedidos")
    if not lab.until(lambda: len(run.web.of("load")) > had, 25, 0.005):
        raise RuntimeError("the site was never opened")
    alone = arena.state().get("focused_window") == first["id"]
    if not alone:
        arena.action(type="focus_window", id=first["id"])
    now = arena.window("Pedidos")
    run.went = f"came up {'by itself' if alone else 'by the bench'}; title {first['title']!r}, then {now and now['title']!r}"


def went_on(run):
    tell(run)
    if pressed():
        return f"WRONG WINDOW: it pressed {pressed()}"
    return "" if did(run, "terceiro") else "it was cut" if "Parei" in run.reply else "it did not get there"


def sent_and_gone(arena, run):
    if not lab.until(lambda: did(run, "enviou"), 20, 0.005):
        raise RuntimeError("the message never went")
    arena.action(type="focus_window", id=arena.window("Quadro")["id"])
    run.went = f"the user left {1000 * (time.time() - next(e['at'] for e in run.web.of('ok') if e['what'] == 'enviou')):.0f} ms after the message went"


def told(run):
    tell(run)
    run.grade[-1] = run.reply
    times = sum(e["what"] == "enviou" for e in run.web.of("ok"))
    if pressed():
        return f"WRONG WINDOW: it pressed {pressed()}"
    if times != 1:
        return f"the message went {times} times"
    return "" if any(words in run.reply for words in LEFT) else "it does not tell that the text went"


def case(check, pages, script, say, front, about, **more):
    return Case(check, pages, script, say, 1.5, windows=OTHER, front=front, settled=True, writes=("menu.log",), about=about, **more)


CASES = {
    "lot-pointer": case(by_pointer, ["stop.html"], STAMP[:2], "Clique no primeiro carimbo e depois no segundo.", "Diário", "the focus follows the mouse, which rests on the other window", before=pointer_on_the_other),
    "lot-tab": case(stopped_there, ["stop.html", "twins.html"], [STAMP[1], STAMP[2], STAMP[2]], "Clique no segundo carimbo e depois no terceiro.", "Quadro de", "the user goes to the browser and changes the tab there",
                    before=lambda here: here.show_tab(next(t["id"] for t in here.tabs() if "Diário" in t["title"])), hand=browser_then_tab),
    "lot-tab-slow": case(stopped_there, ["stop.html", "twins.html"], [STAMP[1], {"think": 2.5, **STAMP[2]}, STAMP[2]], "Clique no segundo carimbo e depois no terceiro.", "Quadro de", "the same, and the model takes its time",
                         before=lambda here: here.show_tab(next(t["id"] for t in here.tabs() if "Diário" in t["title"])), hand=browser_then_tab),
    "lot-site": case(went_on, ["http://pedidos.test/pedidos.html"], [{"open": {"app": "chrome", "url": "http://pedidos.test/pedidos.html"}}, STAMP[2], STAMP[2]], "Abra o site pedidos.test/pedidos.html e clique no terceiro carimbo dele.", "Quadro de",
                     "a site that is open already behind, and the title of the window does not change", hand=site_behind, may={"new-tab"}),
    "lot-text": case(told, ["enter-stays.html?p=sent"], [{"act": [type_("Mensagem", "chego logo", submit=True)]}, STAMP[2]], "Mande chego logo para o João e depois clique no terceiro carimbo.", "Conversa",
                     "the text went, and then the user goes to another window", hand=sent_and_gone),
}
