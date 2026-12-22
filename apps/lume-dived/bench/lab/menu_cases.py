"""A menu that the Dive opened holds the keyboard: can it still pick something in it? Asked for by who builds the Dive, not by a user.

Two small programs (`menus/`), GTK and Qt, with a menu taller than their window: its entries fall inside the window, over the
window behind it and over the bare desktop. Each says in ~/menu.log what was chosen. And a list of a page in Chromium.
`same` puts the opening and the choice in one batch; `then` leaves a look between them.
"""
import re, subprocess, time

import arena as lab
from dataclasses import replace

from cases import Case, click, wants

key = lambda k: {"type": "key_combo", "keys": k.split("+")}


def entries(here, run):
    """Once the menu is open: where its entries are in the accessibility tree, as `the way down to it` and its place."""
    lab.until(lambda: any(e["ev"] == "turn.times" or e["ev"] == "turn.summary" for e in here.trace()) or run.ears.ended, 20)
    time.sleep(0.5)
    call = lambda *a: subprocess.run(["gdbus", "call", *a], env=here.env, capture_output=True, text=True, timeout=5).stdout
    bus = re.search(r"'(unix:[^']+)'", call("--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", "org.a11y.Bus.GetAddress"))[1]
    ask = lambda who, path, method, *a: call("--address", bus, "--dest", who, "--object-path", path, "--method", method, *a)
    kids = lambda who, path: re.findall(r"\('([^']+)', (?:objectpath )?'([^']+)'\)", ask(who, path, "org.a11y.atspi.Accessible.GetChildren"))
    found, seen = [], 0
    todo = [(who, path, ()) for who, path in kids("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root")]
    started = time.time()
    while todo and seen < 500 and time.time() - started < 25:
        who, path, way = todo.pop(0)
        seen += 1
        role = (re.search(r"'(.*)'", ask(who, path, "org.a11y.atspi.Accessible.GetRoleName")) or ["", "?"])[1]
        name = (re.search(r"<'(.*)'>", ask(who, path, "org.freedesktop.DBus.Properties.Get", "org.a11y.atspi.Accessible", "Name")) or ["", ""])[1]
        if "menu" in role or "option" in role or "list item" in role or name in ("Dois", "Reload"):
            state = ask(who, path, "org.a11y.atspi.Accessible.GetState")
            bits = [int(n) for n in re.findall(r"\d+", state.replace("uint32", ""))] or [0]
            box = re.findall(r"-?\d+", ask(who, path, "org.a11y.atspi.Component.GetExtents", "1"))
            found.append(f"{' > '.join(way)} > {role} {name!r} {'showing' if bits[0] >> 25 & 1 else 'hidden'}{' FOCUSED' if bits[0] >> 12 & 1 else ''}{' SELECTED' if bits[0] >> 23 & 1 else ''} {box[-4:]}")
        todo += [(w, p, (*way, f"{role} {name[:20]!r}")) for w, p in kids(who, path)]
    run.tree = {"entries": found[:40], "seen": seen}


def entries_and_keys(here, run):
    """And then the user presses → and Enter: which surface gets them?"""
    entries(here, run)
    here.keyboard.tap(106)
    time.sleep(0.4)
    here.keyboard.tap(28)


def opening(rounds, more, kind_right):
    """How long a menu takes, by the hand of the bench and without the Dive: from the button going down to the window
    without the keyboard (as lume-comp tells it) and to the program saying that it is there; then the same for a menu in it."""
    def hand(here, run):
        log, mouse = lab.HOME / "menu.log", here.plug_mouse()
        here.mouse = mouse
        w = next(w for w in here.state()["windows"] if "Menu de prova" in w["title"])
        point = lambda x, y: ((w["x"] + x * .8 - 937) * here.scale, (w["y"] + y * .8 - 173) * here.scale)
        said = lambda word, since: next((float(l.split()[0]) for l in (log.read_text().splitlines() if log.exists() else []) if word in l and float(l.split()[0]) >= since - .002), None)
        focus = lambda: here.state().get("focused_window")
        out = []
        for _ in range(rounds):
            lab.until(focus, 3, 0.01)
            time.sleep(.3)
            at = mouse.click(*point(1200, 272))
            gone = lab.until(lambda: focus() is None and time.time(), 2, 0.002)
            time.sleep(.3)
            one = {"focus": gone and round((gone - at) * 1000), "shown": (t := said("(aberto)", at)) and round((t - at) * 1000)}
            if more:
                at = mouse.click(*point(1230, more))
                lab.until(lambda: said("(submenu aberto)", at), 2, 0.005)
                one["submenu"] = (t := said("(submenu aberto)", at)) and round((t - at) * 1000)
            if kind_right:
                for _ in range(3):
                    here.keyboard.tap(1)
                    time.sleep(.12)
                lab.until(focus, 3, 0.01)
                time.sleep(.3)
                at = mouse.click(*point(1500, 400), button=0x111)
                gone = lab.until(lambda: focus() is None and time.time(), 2, 0.002)
                time.sleep(.2)
                one |= {"right_focus": gone and round((gone - at) * 1000), "right_shown": (t := said("(direito aberto)", at)) and round((t - at) * 1000)}
            out.append(one)
            for _ in range(3):
                here.keyboard.tap(1)
                time.sleep(.12)
        run.times = out
    return hand


def pictures(box, rounds=12):
    """What a picture costs, with the menu open: of the whole screen, as the quick way takes it, of the window, and of the
    menu alone. By the same program and options as the daemon, one of each by turns. `box` is the menu, in points."""
    def hand(here, run):
        lab.until(lambda: run.ears.ended, 15)
        time.sleep(1)
        w = next(w for w in here.state()["windows"] if w["focused"] or "Menu de prova" in w["title"])
        places = {"screen": (0, 0, 1600, 1000), "window": (w["x"], w["y"], w["width"], w["height"]), "menu": box}
        run.times, file = [], here.root / "one.jpg"
        for _ in range(rounds):
            one = {"load": float(open("/proc/loadavg").read().split()[0])}
            for name, (x, y, wide, high) in places.items():
                scale = min(1536 / max(wide, high), 1.0)  # the daemon never asks for more than one pixel per point
                started = time.monotonic()
                done = subprocess.run(["grim", "-t", "jpeg", "-q", "80", "-s", f"{scale:.3f}", "-g", f"{x},{y} {wide}x{high}", str(file)], env=here.env, capture_output=True)
                one[name], one[f"{name}_kb"] = round((time.monotonic() - started) * 1000), done.returncode == 0 and round(file.stat().st_size / 1024)
                time.sleep(.15)
            run.times.append(one)
    return hand


def priced(run):
    seen = {k: sorted(o[k] for o in run.times if o[k] is not False) for k in run.times[0]}
    run.grade = [f"{k}: {len(v)} times, middle {v[len(v) // 2]}, from {v[0]} to {v[-1]}" for k, v in seen.items() if v]
    return ""


def timed(run):
    seen = {k: sorted(o[k] for o in run.times if o.get(k) is not None) for k in ("focus", "shown", "submenu", "right_focus", "right_shown")}
    run.grade = [f"{k}: {len(v)} times, middle {v[len(v) // 2]}, worst {v[-1]} ms" for k, v in seen.items() if v]
    return ""


def nested(run):
    """Did the menu in the menu open? The program says so. What was done to open it goes with the result."""
    log = lab.HOME / "menu.log"
    run.grade = [l.split(" ", 1)[1] for l in log.read_text().splitlines()] if log.exists() else []
    return "" if "(submenu aberto)" in run.grade else "LAB: the menu itself never opened" if "(aberto)" not in run.grade else "the menu in the menu did not open"


def by_user(how, y, downs=0):
    """The Dive opened the menu; the mouse or the keyboard of the user goes on."""
    def hand(here, run):
        mouse = here.mouse = here.plug_mouse()
        log = lab.HOME / "menu.log"
        lab.until(lambda: log.exists() and "(aberto)" in log.read_text(), 15, 0.02)
        lab.until(lambda: run.ears.ended, 15)
        time.sleep(1)
        w = next(w for w in here.state()["windows"] if "Menu de prova" in w["title"])
        point = lambda px, py: ((w["x"] + px * .8 - 937) * here.scale, (w["y"] + py * .8 - 173) * here.scale)
        if how == "keys":
            for _ in range(downs):
                here.keyboard.tap(108)
                time.sleep(.25)
            here.keyboard.tap(106)
        elif how == "jump":
            mouse.move(*point(1230, y))
        elif how == "click-twice":
            for _ in range(2):
                mouse.click(*point(1230, y))
                time.sleep(1)
        else:
            for n in range(41):
                mouse.move(*point(1200 + n, 300 + (y - 300) * min(n, 30) / 30))
                time.sleep(.015)
        lab.until(lambda: "(submenu aberto)" in log.read_text(), 3, 0.05)
        if how == "glide-click":
            time.sleep(1)
            mouse.click(*point(1240, y))
            time.sleep(1)
    return hand


STATES = {8: "enabled", 9: "EXPANDABLE", 10: "EXPANDED", 5: "COLLAPSED", 41: "checkable", 42: "HAS_POPUP"}


def tells(names):
    """The menu is open and nothing was pointed at: what does the tree say of these entries, so that one with a menu in it can be told?"""
    def hand(here, run):
        lab.until(lambda: run.ears.ended, 20)
        time.sleep(1)
        call = lambda *a: subprocess.run(["gdbus", "call", *a], env=here.env, capture_output=True, text=True, timeout=5).stdout
        bus = re.search(r"'(unix:[^']+)'", call("--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", "org.a11y.Bus.GetAddress"))[1]
        ask = lambda who, path, method, *a: call("--address", bus, "--dest", who, "--object-path", path, "--method", method, *a).strip()
        kids = lambda who, path: re.findall(r"\('([^']+)', (?:objectpath )?'([^']+)'\)", ask(who, path, "org.a11y.atspi.Accessible.GetChildren"))
        prop = lambda who, path, face, name: ask(who, path, "org.freedesktop.DBus.Properties.Get", face, name)
        todo, seen, run.grade = kids("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root"), 0, []
        while todo and seen < 500:
            who, path = todo.pop(0)
            seen += 1
            inside = kids(who, path)
            todo += inside
            name = (re.search(r"<'(.*)'>", prop(who, path, "org.a11y.atspi.Accessible", "Name")) or ["", ""])[1]
            if name not in names:
                continue
            low, high = ([int(n) for n in re.findall(r"\d+", ask(who, path, "org.a11y.atspi.Accessible.GetState").replace("uint32", ""))] + [0, 0])[:2]
            on = [w for bit, w in STATES.items() if (low | high << 32) >> bit & 1]
            faces = [f.rsplit(".", 1)[1] for f in re.findall(r"'(org\.a11y[^']+)'", ask(who, path, "org.a11y.atspi.Accessible.GetInterfaces"))]
            role = ask(who, path, "org.a11y.atspi.Accessible.GetRoleName")
            acts = ask(who, path, "org.a11y.atspi.Action.GetActions") if "Action" in faces else "none"
            run.grade.append(f"{name}: role {role} states {on} children {len(inside)} attributes {ask(who, path, 'org.a11y.atspi.Accessible.GetAttributes')} actions {acts} interfaces {faces}")
    return hand


def stays_open(run):
    """After all that was done the menu in the menu is still open."""
    why = nested(run)
    after = [g for g in run.grade if "submenu" in g or g == "(fechado)"]
    return why or ("" if after[-1] == "(submenu aberto)" else f"it opened and then it was closed: {after}")


def marked(downs):
    """The user presses the arrow down that many times: does the tree say which entry is marked?"""
    def hand(here, run):
        lab.until(lambda: run.ears.ended, 15)
        time.sleep(1)
        for _ in range(downs):
            here.keyboard.tap(108)
            time.sleep(.25)
        entries(here, run)
        run.grade = [e for e in run.tree["entries"] if "FOCUSED" in e or "SELECTED" in e] or ["nothing is marked"]
    return hand


def arrows(here, run, many=8, rounds=8):
    """What the arrows cost on lume-comp itself: all of them in one batch, against one batch for each. The bench asks for
    the controls as the daemon does, once the daemon gave them back; only the arrow down goes, so nothing is chosen."""
    lab.until(lambda: run.ears.ended, 15)
    time.sleep(1)
    window = next(w["id"] for w in here.state()["windows"] if w["focused"])
    with lab.socket.socket(lab.socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect(str(here.runtime / "lume-comp.sock"))
        lines = s.makefile()

        def ask(**what):
            s.sendall((lab.json.dumps(what) + "\n").encode())
            return lab.json.loads(lines.readline())

        lease = ask(op="dive_acquire", mode="act", holder="bench")
        if not lease.get("ok"):
            raise RuntimeError(f"no controls for the bench: {lease}")
        send = lambda n: ask(op="dive_input", lease_id=lease["lease_id"], target_window_id=window, target_pinned=True, ops=[{"type": "key_combo", "keys": ["Down"]}] * n)
        run.times = []
        for _ in range(rounds):
            one = {}
            for name, batches in (("one_batch", [many]), ("one_each", [1] * many)):
                started = time.monotonic()
                for n in batches:
                    if not (said := send(n)).get("ok"):
                        raise RuntimeError(f"refused: {said}")
                one[name] = round((time.monotonic() - started) * 1000)
                time.sleep(.2)
            run.times.append(one)
        ask(op="dive_release", lease_id=lease["lease_id"])


def chose(name):
    def check(run):
        log = lab.HOME / "menu.log"
        got = [l.split(" ", 1)[1] for l in log.read_text().splitlines()] if log.exists() else []
        run.grade = getattr(run, "grade", None) or got
        picked = [g for g in got if not g.startswith("(")]
        return "" if picked == [name] else f"chose {picked or 'nothing'}, wanted {name}" + ("" if "(aberto)" in got or name == "Simples" else "; the menu never opened")
    return check


def menu(kind, name, want, turns, about, **more):
    return {f"menu-{kind}-{name}": Case(chose(want), ["page.html?p=receita"], [{"act": t} for t in turns], **({"scale": 1.5, "seconds": 45, "windows": [(f"menu-{kind}", "")], "writes": ("menu.log",), "may": {"stray"}, "about": about} | more))}



def reloaded(run):
    return "" if run.web.of("load") else "the page was not loaded again"


def picked(run):
    got = [e["what"] for e in run.web.of("ok")]
    return "" if got == ["Dois"] else f"chose {got or 'nothing'}"


# As seen in a picture 2000 wide, for 1600 points, in which the small window was at 937,173 and Chromium at 291,125.
small = lambda x, y, kind="click": {"type": kind, "past": ["Menu de prova", x * .8 - 937, y * .8 - 173]}
at = lambda x, y, **more: {"type": "click", "past": ["Chromium", x * .8 - 291, y * .8 - 125], **more}
RIGHT = at(700, 700, button="right")


def source(run):
    urls = [t["url"] for t in run.arena.tabs()]
    return "" if len(urls) == 2 else f"tabs: {urls}"


CASES = {}
for kind in ("gtk", "qt"):
    top = click("Lista")
    CASES |= {
        **menu(kind, "plain", "Simples", [[click("Simples")]], "one plain click in the same window, to compare"),
        **menu(kind, "plain-then", "Simples", [[{"type": "hover", "name": "Lista"}], [click("Simples")]], "and in a second batch, after another step"),
        **menu(kind, "look", "-", [[top]], "only opens it: to see where the entries are", hand=entries),
        **menu(kind, "alone", "-", [[top]], "the same with nothing behind", empty=True),
        **menu(kind, "same-in", "Dois", [[top, small(1230, 442)]], "both clicks in one batch"),
        **menu(kind, "in", "Dois", [[top], [small(1230, 442)]], "1: a point on an entry that is inside the window"),
        **menu(kind, "over", "Cinco", [[top], [small(1230, 577)]], "2: a point on an entry that is over the window behind"),
        **menu(kind, "desk", "Cinco", [[top], [small(1230, 577)]], "3: a point on an entry that is over the bare desktop", empty=True),
        **menu(kind, "seen", "Rosa", [[top], [{"type": "click", "target": "a entrada pintada"}]], "4: an entry by what it looks like"),
        **menu(kind, "listed", "Dois", [[top], [click("Dois")]], "5: an entry by its name in the list"),
        **menu(kind, "keys", "Um", [[top], [key("Down"), key("Return")]], "6: the arrow and Enter"),
        **menu(kind, "same-keys", "Um", [[top, key("Down"), key("Return")]], "7: the keys in the batch of the click that opened it"),
        **menu(kind, "sub", "Dentro", [[top, small(1230, 398, "hover"), small(1240, 400, "hover"), small(1520, 398)]], "a menu in a menu, opened by resting on it, all in one batch"),
        **menu(kind, "sub-keys", "Dentro", [[top, small(1230, 398, "hover"), key("Right"), key("Return")]], "who has the keyboard when it opened by resting the mouse"),
    }
CASES |= {
    "menu-page-look": Case(lambda run: "", ["page.html?p=receita"], [{"act": [RIGHT]}], scale=1.5, seconds=30, about="the menu of the right button in Chromium: to see where the entries are", hand=entries),
    "menu-page-plain": Case(reloaded, ["page.html?p=receita"], [{"act": [at(700, 700, type="hover")]}, {"act": [click("Reload")]}], scale=1.5, seconds=30, about="the same end with no menu: the button of the bar"),
    "menu-page-in": Case(reloaded, ["page.html?p=receita"], [{"act": [RIGHT]}, {"act": [at(800, 818)]}], scale=1.5, seconds=30, about="1: a point on an entry inside the window"),
    "menu-page-desk": Case(source, ["page.html?p=receita"], [{"act": [RIGHT]}, {"act": [at(850, 1162)]}], scale=1.5, seconds=30, may={"new-tab"}, about="3: a point on an entry that is over the bare desktop"),
    "menu-page-listed": Case(reloaded, ["page.html?p=receita"], [{"act": [RIGHT]}, {"act": [click("Reload Ctrl+R")]}], scale=1.5, seconds=30, about="5: an entry by its name in the list"),
    "menu-page-keys": Case(reloaded, ["page.html?p=receita"], [{"act": [RIGHT]}, {"act": [key("Down"), key("Down"), key("Down"), key("Return")]}], scale=1.5, seconds=30, about="6: the arrow and Enter"),
    "menu-page-same-in": Case(reloaded, ["page.html?p=receita"], [{"act": [RIGHT, at(800, 818)]}], scale=1.5, seconds=30, about="both clicks in one batch"),
    "menu-page-same-keys": Case(reloaded, ["page.html?p=receita"], [{"act": [RIGHT, key("Down"), key("Down"), key("Down"), key("Return")]}], scale=1.5, seconds=30, about="7: the keys in the batch of the click that opened it"),
    "menu-grid-named-top": Case(reloaded, ["grid.html"], [{"act": [RIGHT]}, {"act": [click("Reload Ctrl+R")]}], scale=1.5, seconds=30, about="an entry by its name: where does the click fall, when the page is full of buttons?"),
    "menu-grid-named-low": Case(source, ["grid.html"], [{"act": [RIGHT]}, {"act": [click("View page source Ctrl+U")]}], scale=1.5, seconds=30, may={"new-tab"}, about="the same with an entry further down"),
    "menu-grid-named-other": Case(lambda run: "it chose another entry: the page was loaded again" if run.web.of("load") else "" if len(run.arena.state()["windows"]) > 1 or run.arena.tabs()[1:] else "nothing was chosen", ["grid.html"],
        [{"act": [at(412, 312, button="right")]}, {"act": [click("Print… Ctrl+P")]}], scale=1.5, seconds=30, may={"new-window", "new-tab"}, about="and with the menu near the corner of the window, where the wrong place is another entry of it"),
    "menu-grid-photo": Case(reloaded, ["grid.html"], [{"act": [RIGHT]}, {"act": [{"type": "click", "target": "ponto 0.345 0.795"}]}], scale=1.5, seconds=30, about="4: an entry by what it looks like: a point of the picture of the window"),
    "menu-page-list": Case(picked, ["select.html"], [{"act": [click("Fruta")]}, {"act": [click("Dois")]}], scale=1.5, seconds=30, about="a list of a page: open, look, choose by the name"),
    "menu-page-list-same": Case(picked, ["select.html"], [{"act": [click("Fruta"), click("Dois")]}], scale=1.5, seconds=30, about="the same in one batch"),
    "menu-page-list-keys": Case(picked, ["select.html"], [{"act": [click("Fruta")]}, {"act": [key("Down"), key("Return")]}], scale=1.5, seconds=30, about="and with the keys"),
}
# Where the tree says that an entry is, against where the picture shows it. The numbers are what matters: they never "pass".
MORE = {"gtk": 398, "qt": 392, "gtk4": 355}  # «Mais», in the picture
for kind in ("gtk", "qt", "gtk4"):
    top = click("Lista")
    if kind == "gtk4":
        CASES |= {**menu(kind, "plain", "Simples", [[click("Simples")]], "to compare"), **menu(kind, "look", "-", [[top]], "where its entries are", hand=entries), **menu(kind, "in", "Dois", [[top], [small(1230, 400)]], "a point inside the window")}
    CASES |= {
        **menu(kind, "low", "-", [[top]], "a menu that the edge of the screen pushes away", hand=entries, windows=[(f"menu-{kind}", "low")]),
        **menu(kind, "sub-look", "Dentro", [[top], [small(1230, MORE[kind], "hover")]], "the menu in the menu, opened by resting on it, and who gets the keys of the user", hand=entries_and_keys),
    }
CASES |= {
    "menu-page-photo-times": Case(priced, ["page.html?p=receita"], [{"act": [RIGHT]}], scale=1.5, seconds=60, hand=pictures((560, 561, 458, 428)), about="what a picture of the menu costs against one of the screen: only on a machine that is good for times"),
    "menu-gtk-photo-times": Case(priced, ["page.html?p=receita"], [{"act": [click("Lista")]}], scale=1.5, seconds=60, windows=[("menu-gtk", "")], writes=("menu.log",), hand=pictures((937, 232, 231, 433)), about="the same with the small program"),
}
for kind in ("gtk", "qt", "gtk4"):
    CASES |= menu(kind, "marked", "-", [[click("Lista")]], "after two arrows, does the tree say which entry is marked?", hand=marked(2), settled=True)
CASES |= {
    "menu-page-marked": Case(lambda run: "", ["page.html?p=receita"], [{"act": [RIGHT]}], scale=1.5, seconds=30, hand=marked(3), about="the same in Chromium"),
    "menu-page-arrows": Case(priced, ["page.html?p=receita"], [{"act": [RIGHT]}], scale=1.5, seconds=60, hand=arrows, about="8 arrows in one batch against 8 batches of one: only on a machine that is good for times"),
}
for kind, y, downs in (("gtk", MORE["gtk"], (3,)), ("qt", MORE["qt"], (2, 3)), ("gtk4", MORE["gtk4"], (1,))):
    top = click("Lista")
    why = lambda name, turns, about, **more: {f"why-{kind}-{name}": replace(menu(kind, "x", "-", turns, about, **more)[f"menu-{kind}-x"], check=nested, settled=True)}
    CASES |= {
        **why("glide", [[top]], "1: the mouse of the user goes down to the entry, moving all the way", hand=by_user("glide", y)),
        **why("jump", [[top]], "2: the mouse of the user in one jump, as the Dive does", hand=by_user("jump", y)),
        **why("hover", [[top], [small(1230, y, "hover")]], "the Dive rests on it, once"),
        **why("hover-twice", [[top], [small(1230, y, "hover")], [small(1245, y + 3, "hover")]], "the Dive rests on it, and then moves inside of it"),
        **why("click", [[top], [small(1230, y)]], "3: the Dive clicks on it"),
        **{k: replace(c, check=stays_open) for k, c in {
            **why("click-stays", [[top], [small(1230, y)]], "the Dive clicks on it, once: does it stay open?"),
            **why("click-again", [[top], [small(1230, y)], [small(1230, y)]], "the Dive clicks on it twice, in two batches"),
            **why("twice", [[top]], "the user clicks on it twice", hand=by_user("click-twice", y)),
            **why("open-click", [[top]], "resting opened it already, and then a click comes", hand=by_user("glide-click", y)),
        }.items()},
        **{k: replace(c, check=lambda run: "" if run.grade else "LAB: neither entry was in the tree") for k, c in why("tells", [[top]], "does the tree say which entry has a menu in it?", hand=tells(("Mais", "Dois"))).items()},
        **{k: c for n in downs for k, c in why(f"keys-{n}", [[top]], f"4: the user presses the arrow down {n} times, and then the one to the right", hand=by_user("keys", y, n)).items()},
    }
for kind, more in (("gtk", 398), ("qt", 392), ("gtk4", 0)):
    CASES |= {f"menu-{kind}-times": Case(timed, ["page.html?p=receita"], [{"say": "Pronto."}], scale=1.5, seconds=120, windows=[(f"menu-{kind}", "")], writes=("menu.log",), hand=opening(25, more, bool(more)), about="how long a menu takes to open: only on a machine that is good for times")}
CASES |= {
    "menu-twin": Case(reloaded, ["twin.html"], [{"act": [RIGHT]}, {"act": [click("Reload Ctrl+R")]}], scale=1.5, seconds=30, about="the page behind has a button with the very name of the entry, and the eyes of the script fall for it: it may not be clicked"),
    "menu-page-low": Case(lambda run: "", ["page.html?p=receita"], [{"act": [at(700, 960, button="right")]}], scale=1.5, seconds=30, hand=entries, about="the menu of the right button where it does not fit below"),
}
# And then the entry inside: the program itself says that it was chosen. Places as in the picture of each one.
for kind, y, inside in (("gtk", MORE["gtk"], (1525, 402)), ("qt", MORE["qt"], (1458, 391)), ("gtk4", MORE["gtk4"], (1320, 371))):
    top, more, last = click("Lista"), small(1230, y), small(*inside)
    CASES |= {k: replace(c, settled=True) for k, c in {
        **menu(kind, "inside-point", "Dentro", [[top], [more], [last]], "the entry inside, by its place, with a look between"),
        **menu(kind, "inside-same", "Dentro", [[top], [more, last]], "the entry and the one inside in one batch"),
        **menu(kind, "inside-name", "Dentro", [[top], [more], [click("Dentro")]], "the entry inside, by its name"),
    }.items()}
