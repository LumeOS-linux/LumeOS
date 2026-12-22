"""What tells one new window from another? Nothing passes or fails here. As soon as the compositor lists a new window, this reads
what the compositor says of it and what its accessibility tree has above the page, over and over for three seconds: which
roles, and how many ms after it was listed each could first be read. Reading costs time too, and that is told.

Each comes by a click of the Dive, or by the user: who did it is in the name."""
import json, re, subprocess, time

import arena as lab
from cases import Case, click
from group_cases import GTK


def reader(here, raw=False):
    call = lambda *a: subprocess.run(["gdbus", "call", *a], env=here.env, capture_output=True, text=True, timeout=5).stdout
    bus = re.search(r"'(unix:[^']+)'", call("--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", "org.a11y.Bus.GetAddress"))[1]
    ask = lambda who, path, method, *a: call("--address", bus, "--dest", who, "--object-path", path, "--method", method, *a)
    if raw:
        return ask
    kids = lambda who, path: re.findall(r"\('([^']+)', (?:objectpath )?'([^']+)'\)", ask(who, path, "org.a11y.atspi.Accessible.GetChildren"))
    role = lambda who, path: (re.search(r"'(.*)'", ask(who, path, "org.a11y.atspi.Accessible.GetRoleName")) or ["", "?"])[1]
    name = lambda who, path: (re.search(r"<'(.*)'>", ask(who, path, "org.freedesktop.DBus.Properties.Get", "org.a11y.atspi.Accessible", "Name")) or ["", ""])[1]
    state = lambda who, path: sum(int(n) << 32 * i for i, n in enumerate(re.findall(r"\d+", ask(who, path, "org.a11y.atspi.Accessible.GetState").replace("uint32", ""))[:2]))
    return kids, role, name, state


def look(here, run, old):
    """The window that was not among `old`, from the instant the compositor lists it."""
    new = lab.until(lambda: next((w for w in here.state()["windows"] if w["id"] not in old), None), 20, 0.003)
    if not new:
        run.grade = ["LAB: no new window"]
        return
    at = time.time()
    kids, role, name, state = reader(here)
    known = {}
    title = new["title"]
    while time.time() - at < 3:
        title = next((w["title"] for w in here.state()["windows"] if w["id"] == new["id"]), title)
        began = time.time()
        for who, app in kids("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root"):
            for who, frame in kids(who, app):
                called = name(who, frame)
                if not called or called.split(" - ")[0] not in title and title.split(" - ")[0] not in called:
                    continue
                known.setdefault(f"window: {role(who, frame)}, modal {state(who, frame) >> 16 & 1}", round(1000 * (time.time() - at)))
                level, n = [(who, frame, ())], 0
                while level and n < 160:
                    who_, path, way = level.pop(0)
                    n += 1
                    for w, p in kids(who_, path):
                        r = role(w, p)
                        if any(k in r for k in ("tab", "tool", "menu bar", "entry", "document")):
                            known.setdefault(f"{r}{' ' + repr(name(w, p)[:24]) if 'tab' in r or r == 'entry' else ''}, showing {state(w, p) >> 25 & 1}", round(1000 * (time.time() - at)))
                        if not any(k in r for k in ("document", "button", "entry", "image", "label")) and len(way) < 12:
                            level.append((w, p, (*way, r)))
        known.setdefault("(one whole reading took)", round(1000 * (time.time() - began)))
    now = next((w for w in here.state()["windows"] if w["id"] == new["id"]), new)
    run.grade = [{k: v for k, v in now.items() if k not in ("x", "y", "geometry", "output", "workspace_id")}, *[f"{ms} ms: {what}" for what, ms in known.items()]]


def after(do, first="primeiro", wait=.4):
    """The Dive clicks, and then `do` is what the user does."""
    def hand(here, run):
        old = {w["id"] for w in here.state()["windows"]}
        clicked = lambda: any(e["what"] == first for e in run.web.of("ok")) or (lab.HOME / "menu.log").exists()
        if not lab.until(clicked, 25, 0.003):
            raise RuntimeError("the Dive never clicked")
        if do:
            time.sleep(wait)
            do(here)
        look(here, run, old)
    return hand


def chord(*names):
    def press(here):
        here.keyboard.combo(*names)
    return press


def firefox(url):
    """With accessibility from its start: it looks for it only then."""
    def before(here):
        here.start(["firefox", f"http://app.test/{url}"], "firefox", GNOME_ACCESSIBILITY="1")
        if not lab.until(lambda: here.web.of("load"), 30):
            raise RuntimeError("Firefox did not open")
        time.sleep(2)
    return before


chrome = lambda *flags: lambda here: here.start(["google-chrome-stable", *flags], "new")


def by_mouse(here):
    """The user presses the button of the page that opens a window: the very thing the Dive does elsewhere."""
    w = here.window("Loja")
    mouse = here.mouse = here.plug_mouse()
    time.sleep(1)
    old = len(here.web.of("ok"))
    for dy in range(150, 330, 12):
        mouse.click((w["x"] + 110) * here.scale, (w["y"] + dy) * here.scale)
        time.sleep(.12)
        if len(here.web.of("ok")) > old:
            return


def told(run):
    return (run.grade[0] if getattr(run, "grade", None) and "LAB" in str(run.grade[0]) else "") if getattr(run, "grade", None) else "LAB: nothing was read"


STAMP, CHOOSE, OPEN = [{"act": [click("Primeiro carimbo")]}], [{"act": [click("Escolher endereço")]}], [{"act": [click("Abrir o próximo passo")]}]
any_ = {"new-window", "new-tab", "stray"}
page = lambda pages, script, about, do=None, first="primeiro", **more: Case(told, pages, script, "Clique no botão.", 1.5, settled=True, seconds=60, may=any_, writes=("menu.log",), hand=after(do, first), about=about, **more)
program = lambda name, arg, about, script=OPEN: Case(told, [], script, "Clique em abrir o próximo passo.", 1.5, empty=True, windows=[(name, arg)], front="Programa que abre", settled=True, seconds=60, may=any_, writes=("menu.log",), hand=after(None), about=about)
CASES = {
    "look-dive-popup": page(["popup.html"], CHOOSE, "the click of the Dive opens a window of the site", first="abriu"),
    "look-dive-ad": page(["popup.html?after=700"], CHOOSE, "the page opens it 700 ms after, as an advertisement would", first="abriu"),
    "look-user-popup": Case(told, ["popup.html"], [{"say": "Pronto."}], "Diga pronto.", 1.5, settled=True, seconds=60, may=any_, about="the user presses that same button",
        hand=lambda here, run: (lambda old: (by_mouse(here), look(here, run, old)))({w["id"] for w in here.state()["windows"]})),
    "look-user-ctrl-n": page(["stop.html"], STAMP, "the user presses Ctrl+N", chord("ctrl", "n")),
    "look-user-new-window": page(["stop.html"], STAMP, "the user opens another window of the browser", chrome("--new-window", "http://app.test/twins.html")),
    "look-user-app": page(["stop.html"], STAMP, "the user opens an installed app of Chrome (--app)", chrome("--app=http://app.test/twins.html")),
    "look-dialog-gtk3": program("menu-opens", "dialog0", "GtkDialog"),
    "look-file-gtk3": program("menu-opens", "file", "the box for a file of GTK 3"),
    "look-window-gtk3": program("menu-opens", "window", "a plain window of the same program", [{"act": [click("Abrir em nova janela")]}]),
    "look-dialog-qt": program("menu-opensqt", "dialog0", "QDialog"),
    "look-dialog-gtk4": program("menu-opens4", "dialog0", "a modal transient window of GTK 4"),
    "look-alert-gtk4": program("menu-opens4", "alert", "GtkAlertDialog"),
}
def in_firefox(do):
    """By the mouse and the keyboard of the bench: the Dive finds no button there."""
    def hand(here, run):
        lab.until(lambda: run.ears.ended, 20)
        old = {w["id"] for w in here.state()["windows"]}
        do(here)
        look(here, run, old)
        kids, role, name, state = reader(here)
        run.grade.append("programs in the tree: " + str([name(w, p) for w, p in kids("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root")]))
    return hand


for name, do in (("popup", by_mouse), ("ctrl-n", chord("ctrl", "n"))):
    CASES[f"look-firefox-{name}"] = Case(told, [], [{"say": "Pronto."}], "Diga pronto.", 1.5, empty=True, before=firefox("popup.html"), settled=True, seconds=75, may=any_, hand=in_firefox(do), about=f"in Firefox, by the user: {name}")
