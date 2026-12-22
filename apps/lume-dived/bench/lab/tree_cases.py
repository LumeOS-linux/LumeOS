"""Does the Dive see a page at all, and from when? The same click, asked for some seconds after the Dive came up. Run it twice: as
it is, and with --as-used, where the browser was open before the Dive turned the accessibility on. Level A already waits 2 s before
it asks; the number in the name is on top of that.

The rest need --as-used. `wake-*`: what makes a browser that is already open show its pages. `order-*`: the Dive on since the login
and the browser after it; the browser first; the browser closed and opened again, with the Dive turned off and on in between.
What the grade tells is IsEnabled at each step, as the session bus says it."""
import os, signal, subprocess, time

import arena as lab
from cases import Case, click, did

ONE = [{"act": [click("Primeiro carimbo")]}]
CHROME = ["google-chrome-stable"]
MAIL = "http://app.test/stop.html"
notes = []


def seen(run):
    run.grade = [*notes, f"elements: {[e.get('elements') for e in run.trace if e['ev'] == 'scene.built']}" if hasattr(run, "trace") else ""]
    return "" if did(run, "primeiro") else "it did not see the page"


def bus(here, *a):
    return subprocess.run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", *a], env=here.env, capture_output=True, text=True).stdout.strip()


def note(here, when):
    notes.append(f"{when}: IsEnabled {bus(here, 'org.freedesktop.DBus.Properties.Get', 'org.a11y.Status', 'IsEnabled')}")


def switch(here, name="IsEnabled", on="true"):
    bus(here, "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", name, f"<{on}>")
    time.sleep(1)


def opens(here, *flags):
    before = len(here.web.of("load"))
    here.start([*CHROME, *flags, MAIL], f"more{time.monotonic_ns()}")
    if not lab.until(lambda: len(here.web.of("load")) > before and here.window("Diário"), 20):
        raise RuntimeError("the page never came")
    time.sleep(1.2)


def closes(here):
    """The whole browser, as when its last window is closed: until no process of it is left."""
    for w in here.state()["windows"]:
        here.action(type="close_window", id=w["id"])
    if not lab.until(lambda: not processes(), 10):
        notes.append(f"still there after its last window closed: {len(processes())} processes")
        for p in processes():
            os.kill(p, signal.SIGKILL)
        time.sleep(1)


def processes():
    found = []
    for p in filter(str.isdigit, os.listdir("/proc")):
        try:
            if b"remote-debugging-port=9333" in open(f"/proc/{p}/cmdline", "rb").read():
                found.append(int(p))
        except OSError:
            pass
    return found


def dive(here):
    """The Dive as at the login: turned on, and left there. Gives back how to turn it off."""
    p = here.start([here.dived], "dived-first", RUST_LOG="info")
    if not lab.until((here.runtime / "lume-dive.sock").exists, 6):
        raise RuntimeError("the first lume-dived did not start")
    time.sleep(1.5)

    def off():
        p.terminate()
        p.wait(8)
        (here.runtime / "lume-dive.sock").unlink(missing_ok=True)
        time.sleep(0.5)
    return off


def nothing(here):
    switch(here)


def second_window(here):
    switch(here)
    opens(here, "--new-window")


def new_tab(here):
    switch(here)
    opens(here)


def off_and_on(here):
    switch(here)
    switch(here, on="false")
    switch(here)


def screen_reader(here):
    switch(here)
    switch(here, "ScreenReaderEnabled")


def reload(here):
    switch(here)
    before = len(here.web.of("load"))
    here.keyboard.combo("ctrl", "r")
    if not lab.until(lambda: len(here.web.of("load")) > before, 8):
        raise RuntimeError("the page was not loaded again")
    time.sleep(1.2)


def window_only(here):
    """The last window is closed and opened again, while the browser stays in the background, as with an extension that asks for it."""
    closes(here)
    opens(here, "--keep-alive-for-test")
    switch(here)
    for w in here.state()["windows"]:
        here.action(type="close_window", id=w["id"])
    if not lab.until(lambda: not here.state()["windows"], 8):
        raise RuntimeError("the window did not close")
    time.sleep(3)
    notes.append(f"processes of the browser with no window: {len(processes())}")
    if not processes():
        raise RuntimeError("the browser did not stay in the background")
    opens(here)


def login_first(here):
    note(here, "before the Dive")
    off = dive(here)
    note(here, "the Dive on since the login")
    opens(here)
    off()
    note(here, "the Dive turned off")


def opened_again(here):
    note(here, "browser open, before the Dive")
    off = dive(here)
    note(here, "the Dive turned on")
    off()
    note(here, "the Dive turned off")
    closes(here)
    opens(here)


def told(step):
    def before(here):
        notes.clear()
        step(here)
        note(here, "just before the Dive of the case")
    return before


def tree(rest, before=None, page="stop.html", empty=False):
    return Case(seen, [] if empty else [page], ONE, say="Clique no primeiro carimbo.", own_words=True, seconds=60, scale=1.5, rest=rest, before=told(before) if before else None, front="Diário", empty=empty, may={"new-window", "new-tab"})


CASES = {
    **{f"tree-{s}": tree(s) for s in (0, 10, 60)},
    "wake-enabled-only": tree(5, nothing),
    "wake-window": tree(5, second_window, "twins.html"),
    "wake-tab": tree(5, new_tab, "twins.html"),
    "wake-off-on": tree(5, off_and_on),
    "wake-reload": tree(5, reload),
    "order-window-only": tree(0, window_only),
    "wake-screen-reader": tree(5, screen_reader),
    "order-dive-first": tree(0, login_first, empty=True),
    "order-browser-first": tree(0, lambda here: None),
    "order-opened-again": tree(0, opened_again),
}
