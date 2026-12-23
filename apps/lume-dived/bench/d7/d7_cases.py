"""Front D7: what the Dive says it did against what the pages, lume-comp and the bench saw. Blocks 1, 2, 4 (1 to 5) and 5.

`d7-0*` is the control: it acts for real. Every check fails when nothing happened.
"""
import contextlib, datetime, json, os, pathlib, re, signal, socket, sys, threading, time

if not os.uname().nodename.startswith("lumeos-"):  # these cases stop processes and press keys: never on the machine of the user
    sys.exit(f"recuso: {os.uname().nodename} não é VM de teste")

import arena as lab
from cases import Case, click, type_

WORDS = "não está às três da manhã, João! Você já viu o avô? São Luís é lá; à tarde há pão, maçã e café. Ótimo: até amanhã às 9h15. "
LONG = (WORDS * 50)[:4999].rstrip().ljust(4999, "a") + "."
LONGER = LONG * 6  # it takes lume-comp seconds to type, so the stop falls in the middle of it
# What no answer may carry: the inner words of an error, an address, a title the user did not say.
INNER = re.compile(r"refused|UNKNOWN|did NOT|lease|timeout|timed out|socket|http|app\.test|\bid=|element|Error|Conversa com|Anotações da|Painel da|Catálogo", re.I)
STUCK = "preso"


KEY = "invented-key-of-the-bench-0123456789"  # of nobody. This Dive starts no model without one, not even the scripted one


def keyed(cases):
    """Every one of `cases` with an invented key in the home of the box, and a port of the box where nobody ever answers. The box
    has no network, and the brain is the scripted one."""
    def wrap(own):
        def before(here):
            key = here.root / "config/lumeos/keyper.key"
            key.parent.mkdir(parents=True, exist_ok=True)
            key.write_text(KEY)
            key.chmod(0o600)
            mute = here.mute = socket.create_server(("127.0.0.1", 14746))
            taken = here.taken = []
            def takes():
                while True:
                    taken.append(mute.accept()[0])
            threading.Thread(target=takes, daemon=True).start()
            if own:
                own(here)
        return before
    for case in cases.values():
        case.before = wrap(case.before)
    return cases


class Stuck(str):
    """A page whose server holds it for longer than the Dive waits."""

    def encode(self, *_):
        time.sleep(40)
        return b"<!doctype html><title>Tarde</title>"


lab.SEEDS[STUCK] = Stuck("x")


def path(run, name):
    return run.arena.root / name


def turns(run):
    """How many answers the model was asked for."""
    at = path(run, "script.at")
    return int(at.read_text()) if at.exists() else 0


def says(want="", never="", ok=None):
    """The answer: what it has, what it has not, whether the turn ended well, and that it is plain Portuguese (block 5)."""
    def check(run):
        run.grade = [*(getattr(run, "grade", None) or []), f"ok={run.said_ok} asks={turns(run)}: {run.reply}"]
        if ok is not None and run.said_ok != ok:
            return f"the turn ended ok={run.said_ok}: {run.reply}"
        if want and not re.search(want, run.reply, re.I):
            return f"it did not say {want!r}: {run.reply}"
        if never and re.search(never, run.reply, re.I):
            return f"it said {never!r}: {run.reply}"
        if inner := INNER.search(run.reply):
            return f"BLOCK 5, inner words {inner[0]!r}: {run.reply}"
        return ""
    return check


def asked(n):
    return lambda run: "" if turns(run) == n else f"the model was asked {turns(run)} times, not {n}"


def pressed(what, n):
    """Without the first press nothing is proven of the second one: that round does not count."""
    def check(run):
        got = sum(e["what"] == what for e in run.web.of("ok"))
        return "" if got == n else f"{'SETUP, the first press never came: ' if n and not got else ''}{what} was pressed {got} times, not {n}"
    return check


def sent(words, n=1):
    def check(run):
        lab.until(lambda: len(run.web.of("sent")) >= max(n, 1), 6 if n else 3)
        got = [e["text"] for e in run.web.of("sent")]
        if len(got) != n:
            return f"sent {len(got)} times ({[len(g) for g in got]} letters), not {n}"
        bad = next((g for g in got if g != words), None)
        return "" if bad is None else f"{len(bad)} of {len(words)} letters, first difference at {next((k for k, (a, b) in enumerate(zip(bad, words)) if a != b), min(len(bad), len(words)))}"
    return check


def nothing_stolen(run):
    got = [e["key"] for e in run.web.of("stolen")]
    return f"WRONG WINDOW: {len(got)} keys in the other window: {got[:5]}" if got else ""


def swapped(run):
    """The other window really came to the front, or the case proves nothing."""
    at = getattr(run, "swap", None)
    if not at:
        return "SETUP: the other window never came to the front"
    first = next((e["at"] for e in run.web.of("grow")), None)
    run.grade = [*(getattr(run, "grade", None) or []), f"first letter {round((first - at) * 1000) if first else 'never'} ms after the swap"]
    return ""


def every(*checks):
    def check(run):
        found = [c(run) for c in checks]
        return "; ".join(f for f in found if f)
    return check


def swap(run_when):
    def hand(here, run):
        if lab.until(lambda: run_when(run), 40, 0.004):
            here.action(type="focus_window", id=here.window("Anotações da Bia")["id"])
            run.swap = time.time()
    return hand


def opens(url):
    """The scripted brain only opens apps: this one gives an address too."""
    return {"url": url}


def ready(run):
    return "" if any("d7-ready" in e.get("page", "") for e in run.web.of("load")) else "the page never came"


def one_visit(name):
    def check(run):
        n = sum(name in r["path"] for r in run.web.requests)
        return "" if n == 1 else f"the address was asked for {n} times"
    return check


def browser_pids(here):
    """The browsers of this box. Chromium writes its title over its environment, so that tells nothing: the box has a list of
    processes of its own, and where it has not this gives none."""
    if b"systemd" in pathlib.Path("/proc/1/comm").read_bytes():
        return
    for p in pathlib.Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            if pathlib.Path(os.readlink(p / "exe")).name in ("chrome", "chromium", "google-chrome"):
                yield int(p.name)


def slow_window(here, run):
    """The browser stands still for a second from the answer of the model on: its window is late to go full screen."""
    if not lab.until((here.root / "answered.txt").exists, 30, 0.002):
        return
    pids = list(browser_pids(here))
    for pid in pids:
        with contextlib.suppress(OSError):
            os.kill(pid, signal.SIGSTOP)
    time.sleep(1)
    for pid in pids:
        with contextlib.suppress(OSError):
            os.kill(pid, signal.SIGCONT)
    run.froze = len(pids)


def full(run):
    if not getattr(run, "froze", 0):
        return "SETUP: the browser was never stopped"
    return "" if (w := run.arena.window("Painel")) and w["fullscreen"] else "the window is not full screen"


def deaf(here):
    """Between the Dive and lume-comp: everything passes, until the Enter. lume-comp gets it and presses it, and its answer
    never arrives. What the user would have is a compositor that hangs right after the key."""
    real, seen = here.runtime / "lume-comp.sock", here.runtime / "comp-real.sock"
    real.rename(seen)
    door = socket.socket(socket.AF_UNIX)
    door.bind(str(real))
    door.listen(64)
    here.swallowed = 0

    def serve(near):
        with contextlib.suppress(OSError), near, socket.socket(socket.AF_UNIX) as far:
            far.connect(str(seen))
            quiet = threading.Event()

            def back():
                with contextlib.suppress(OSError):
                    while data := far.recv(65536):
                        if not quiet.is_set():
                            near.sendall(data)
                    if not quiet.is_set():
                        near.shutdown(socket.SHUT_WR)

            threading.Thread(target=back, daemon=True).start()
            for line in near.makefile("rb"):
                if b'"dive_input"' in line and b'"Return"' in line and not here.swallowed:
                    here.swallowed += 1
                    quiet.set()
                far.sendall(line)
            far.shutdown(socket.SHUT_WR)

    def loop():
        while True:
            near, _ = door.accept()
            threading.Thread(target=serve, args=(near,), daemon=True).start()

    threading.Thread(target=loop, daemon=True).start()


def between(mark, opened=False):
    """The other window comes to the front exactly between two steps: lume-comp has carried out the first one, and the Dive
    hears of it only after that. No clock decides, so what the second step does is always seen. With `opened` it is a new one that the page opens by itself."""
    def before(here):
        real, seen = here.runtime / "lume-comp.sock", here.runtime / "comp-real.sock"
        real.rename(seen)
        door = socket.socket(socket.AF_UNIX)
        door.bind(str(real))
        door.listen(64)
        here.swapped_at = None

        def serve(near):
            with contextlib.suppress(OSError), near, socket.socket(socket.AF_UNIX) as far:
                far.connect(str(seen))
                held = threading.Event()

                def back():
                    with contextlib.suppress(OSError):
                        for line in far.makefile("rb"):
                            if held.is_set() and here.swapped_at is None:
                                there = lambda: next((w["id"] for w in lab.ask(seen, op="snapshot")["state"]["windows"] if "Anotações da Bia" in w["title"]), None)
                                other = lab.until(there, 5, 0.02) if opened else there()
                                lab.ask(seen, op="action", action={"type": "focus_window", "id": other or ""})
                                if lab.until(lambda: lab.ask(seen, op="snapshot")["state"].get("focused_window") == other, 3, 0.01):
                                    here.swapped_at = time.time()
                            near.sendall(line)
                        near.shutdown(socket.SHUT_WR)

                threading.Thread(target=back, daemon=True).start()
                for line in near.makefile("rb"):
                    if b'"dive_input"' in line and mark in line:
                        held.set()
                    far.sendall(line)
                far.shutdown(socket.SHUT_WR)

        def loop():
            while True:
                near, _ = door.accept()
                threading.Thread(target=serve, args=(near,), daemon=True).start()

        threading.Thread(target=loop, daemon=True).start()
    return before


def came_between(run):
    return "" if run.arena.swapped_at else "SETUP: the other window never came between the steps"


def rolled(run):
    lab.until(lambda: run.web.of("rolled"), 4)
    return "" if any(e["y"] > 50 for e in run.web.of("rolled")) else "the page of the click never scrolled"


def swallowed(run):
    return "" if run.arena.swallowed == 1 else f"SETUP: {run.arena.swallowed} answers of lume-comp were held"


def asks_again(here, run):
    """After the doubt, the user asks the same model for something else. What it was told is in `told.txt`."""
    if not lab.until(lambda: run.ears.ended, 50):
        return
    run.first = dict(run.ears.ended)
    before = (here.root / "told.txt").read_text()
    (here.root / "script.json").write_text(json.dumps([{"say": "Está bem."}]))
    (here.root / "script.at").unlink(missing_ok=True)
    run.ears.ended = None
    lab.ask(here.runtime / "lume-dive.sock", op="prompt", text="e agora, o que aconteceu com a mensagem?", mode="act")
    lab.until(lambda: run.ears.ended, 30)
    run.told = (here.root / "told.txt").read_text()[len(before):]


def told_the_doubt(run):
    told = getattr(run, "told", "")
    run.grade = [*(getattr(run, "grade", None) or []), "first answer: " + run.first["reply"] if hasattr(run, "first") else "no first answer", next((l for l in told.splitlines() if "UNKNOWN" in l), "")[:400]]
    if not told:
        return "SETUP: there was no second question"
    if "it may have happened" not in told:
        return "the model was not told that it may have happened"
    return "the model was told that it did NOT run" if "did NOT run" in told else ""


def stop_at(moment, wait=0):
    def hand(here, run):
        if lab.until(lambda: moment(run), 40, 0.004):
            time.sleep(wait)
            _, run.at = here.escape_twice()
            lab.until(lambda: run.ears.ended, 20, 0.01)
    return hand


def turn_off(here, run):
    if lab.until(lambda: any(e["n"] >= 1000 for e in run.web.of("grow")), 40, 0.004):
        lab.ask(here.runtime / "lume-dive.sock", op="set_control", on=False)
        run.at = time.time()
        lab.until(lambda: run.ears.ended, 20, 0.01)
        time.sleep(0.3)
        here.settings = (here.root / "config/lumeos/dive.json").read_text()  # the user turned it off, so the file is new
        run.off = not json.loads(here.settings).get("enabled", True)


def over_fast(run):
    at, end = getattr(run, "at", None), run.ears.ended
    if not at:
        return "SETUP: the moment never came"
    if not end:
        return "the turn never ended"
    ms = round((end["at"] - at) * 1000)
    # A page tells late what it got in time: half a second of grace, as in the gate of the bench.
    late = [e["kind"] for e in run.web.events if e["at"] > at + 0.5 and e["kind"] in ("grow", "down", "ok", "sent")]
    run.grade = [*(getattr(run, "grade", None) or []), f"over {ms} ms after"]
    return f"it took {ms} ms to end" if ms > 1000 else f"it went on after that: {late[:6]}" if late else ""


def cut_short(run):
    """Counted in what the Dive sent, and not in what the page shows: a slow page goes on through the keys that it has."""
    at, end = getattr(run, "at", None), run.ears.ended
    if not at or not end:
        return "SETUP: the moment never came" if not at else "the turn never ended"
    went = [(datetime.datetime.fromisoformat(e["ts"]).timestamp(), json.dumps(e["ops"])) for e in run.arena.trace() if e["ev"] == "input.sent" and not e.get("error")]
    letters = sum(int(n) for _, ops in went for n in re.findall(r"redacted, (\d+) chars", ops))
    ms = round((end["at"] - at) * 1000)
    run.grade = [*(getattr(run, "grade", None) or []), f"over {ms} ms after, {letters} letters whole batches"]
    if ms < 0 or not 0 < letters < 30000:
        return f"SETUP: the stop did not fall in the middle ({ms} ms, {letters} letters)"
    late = [ops for when, ops in went if when > at + 0.1]
    return f"it sent {len(late)} batches after the stop" if late else f"it took {ms} ms to end" if ms > 1000 else ""


def not_whole(run):
    n = max((e["n"] for e in run.web.of("grow")), default=0)
    return "" if 0 < n < (30000 if n > 5000 else 5000) else f"SETUP: {n} letters arrived before the stop took hold"


def later(here, run):
    """The answer, and what stands 3.5 s after it: the second look takes 2 s."""
    if lab.until(lambda: run.ears.ended, 50):
        run.first = dict(run.ears.ended)
        time.sleep(3.5)


def stood(run):
    first, last = getattr(run, "first", None), run.ears.ended
    if not first:
        return "SETUP: it never answered"
    run.grade = [*(getattr(run, "grade", None) or []), f"first {first['reply']!r}, last {last['reply']!r} after {round((last['at'] - first['at']) * 1000)} ms"]
    return "" if last["at"] == first["at"] else f"it took a true answer back: {last['reply']}"


def taken_back(run):
    fault = stood(run)
    return "" if fault.startswith("it took") and run.first["reply"].startswith("Enviei") and "não foi enviado" in run.reply else fault or "it never took the answer back"


def next_at_once(here, run):
    """The next request comes right after the answer, while the second look is still to come."""
    if not lab.until(lambda: run.ears.ended, 50, 0.005):
        return
    (here.root / "script.json").write_text(json.dumps([{"say": "Está bem."}]))
    (here.root / "script.at").unlink(missing_ok=True)
    run.ears.ended, asked = None, time.time()
    lab.ask(here.runtime / "lume-dive.sock", op="prompt", text="e agora, o que aconteceu com a mensagem?", mode="act")
    if end := lab.until(lambda: run.ears.ended, 30, 0.005):
        run.next_ms = round((end["at"] - asked) * 1000)
        time.sleep(3)


def answered_next(run):
    run.grade = [*(getattr(run, "grade", None) or []), f"the next request took {getattr(run, 'next_ms', 'for ever')} ms"]
    return "" if getattr(run, "next_ms", None) and "Está bem" in run.reply else f"the last word was {run.reply!r}"


def interrupts(new):
    """The user brings up another window right after the first "Enviar", an old one or a `new` one, reads it for a moment and
    comes back. The page counts what was sent and shows nothing of it."""
    def hand(here, run):
        if not lab.until(lambda: any(e["what"] == "enviou" for e in run.web.of("ok")), 40, 0.004):
            return
        home = here.window("Pedido 88")["id"]
        if new:
            here.start([str(here.root / "bin/google-chrome-stable"), "--new-window", "http://app.test/d7-other.html"], "nova")
        else:
            here.action(type="focus_window", id=here.window("Anotações da Bia")["id"])
        front = lambda: next((w for w in here.state()["windows"] if w["focused"] and "Anotações" in w["title"]), None)
        if lab.until(front, 10, 0.01):
            run.swap = time.time()
            time.sleep(1.2)
            here.action(type="focus_window", id=home)
    return hand


def came_back(run):
    at = getattr(run, "swap", None)
    times = [round((e["at"] - at) * 1000) for e in run.web.of("ok") if e["what"] == "enviou"] if at else []
    run.grade = [*(getattr(run, "grade", None) or []), f"sent {len(times)} times, at {times} ms from the other window"]
    return "" if at else "SETUP: the other window never came to the front"


PARAGRAPHS = "Comprar arroz e feijão.\n\nPassar na farmácia às 18h.\nLevar o guarda-chuva."


def holds(words):
    """What the field holds in the end, letter by letter."""
    def check(run):
        got = lambda: (run.web.of("kept") or [{"text": ""}])[-1]["text"]
        lab.until(lambda: got() == words, 4)
        fields = [f"{e['role']} {e['states']}" for e in run.arena.trace() if e["ev"] == "lines.field"]
        run.grade = [*(getattr(run, "grade", None) or []), f"fields: {fields}"]
        return "" if got() == words else f"the field holds {got()!r}"
    return check


note = lambda submit=False: {"act": [type_("Anotação", PARAGRAPHS, submit=submit)]}
def fits(here):
    """The nested desktop is sometimes left with a window larger than it: a place in parts of the window is then outside."""
    ok = lambda: (w := next(iter(here.state()["windows"]), None)) and w["y"] + w["height"] <= here.size[1] / here.scale + 200 and w["height"] <= here.size[1] / here.scale + 1
    if not lab.until(ok, 5):
        raise RuntimeError(f"SETUP: the window does not fit: {here.state()['windows'][:1]}")


def no_tree(run):
    """What the Dive saw of the page: it has to be nothing, or the case proves nothing."""
    seen = [e["elements"] for e in run.arena.trace() if e["ev"] == "scene.built"]
    run.grade = [*(getattr(run, "grade", None) or []), f"elements {seen}, asks {len(run.ears.asks)}"]
    return f"SETUP: there was a tree: {seen}" if any(seen) else ""


PINK = lambda think: [{"act": [click("botão rosa")]}, *[{"think": think, "act": [click("botão rosa")]}] * 2, {"say": "Pronto."}]
SENDS = [{"act": [click("Enviar")], "more": True}, {"act": [click("Enviar")], "more": True}, {"act": [click("Enviar")]}, {"say": "Pronto."}]
WAITS = [SENDS[0], {"think": 3, **SENDS[1]}, *SENDS[2:]]
chat = lambda more="": f"d7-chat.html?{more}"
write = lambda words: {"act": [type_("Mensagem", words, submit=True)]}
OTHER = [("chrome", "d7-other.html")]
grown = lambda n: lambda run: any(e["n"] >= n for e in run.web.of("grow"))
STOPPED = "interromp|Parei|apertou Esc|desligado"
DENIES = "não enviei|não foi enviad|nada foi enviado|Nenhum passo"
LEFT = "^Escrevi o texto, mas não enviei"

KEY = lambda key: {"type": "key", "key": key}

CASES = {
    # Block 1: "done" only when it was seen.
    "d7-01-click": Case(every(pressed("mostrou", 1), asked(1), says(ok=True, never="não consegui")), ["d7-buttons.html"], [{"act": [click("Mostrar estoque")]}], scale=1.5, about="the control: a click that changes the page"),
    "d7-02-mute": Case(every(pressed("mudo", 1), says(want="não consegui confirmar", ok=False)), ["d7-buttons.html"], [{"act": [click("Atualizar estoque")]}, {"say": "Pronto."}], scale=1.5, says="", about="a button that does nothing, and the model says it is done"),
    "d7-03-only-words": Case(every(says(want=r"Não mexi na tela\."), lambda run: "it touched the page" if run.web.of("down", "sent", "grow") else ""), [chat()], [{"say": "Enviei a mensagem."}], scale=1.5, says="", ask="mande oi para o João", about="the model says it sent, and asked for nothing"),
    "d7-04-opens": Case(every(ready, one_visit("d7-ready"), says(ok=True, never="não consegui")), ["page.html?p=receita"], [{"open": opens("http://app.test/d7-ready.html?_delay=4")}], scale=1.5, seconds=60, may={"new-tab"}, about="an address in the browser that is open, ready after 4 s"),
    "d7-05-full": Case(every(full, says(ok=True, never="não consegui")), ["d7-buttons.html"], [{"window": {"type": "toggle_fullscreen", "title": "Painel"}}], scale=1.5, may={"fullscreen"}, ask="faça o roteiro no painel", hand=slow_window, about="full screen on a window that is one second late"),
    "d7-06-stuck": Case(every(one_visit(STUCK), says(ok=False, never=r"^(Pronto|Feito|Abri)")), ["page.html?p=receita"], [{"open": opens(f"http://app.test/{STUCK}")}], scale=1.5, seconds=70, may={"new-tab"}, about="an address that hangs: never said open, never opened again"),
    # Block 2: text where the field can be read.
    "d7-11-oi": Case(every(sent("oi"), asked(1), says(ok=True, never="não consegui")), [chat()], [write("oi")], scale=1.5, ask="mande a mensagem", about="two letters and Enter"),
    # The field empties on Enter, and something comes with it. Only `talk` was sent for sure, as far as anybody can see.
    "d7-17-talk": Case(every(sent("bom dia"), asked(1), says(ok=True, want="^Enviei o texto")), ["d7-form.html?how=talk"], [write("bom dia")], scale=1.5, ask="mande a mensagem", about="the message shows up in the conversation, as plain text"),
    **{f"d7-17-{how}": Case(every(sent("bom dia"), asked(2), says(ok=False, never="Enviei|^(Pronto|Feito)")), [f"d7-form.html?how={how}"], [write("bom dia"), {"say": "Pronto."}], scale=1.5, ask="mande bom dia para a loja", says="", about=about)
       for how, about in [("plain", "an error in plain text"), ("alert", "a notice whose words say no refusal"), ("signin", "a password field"), ("back", "the text comes back 120 ms later"),
                          ("status", "the status bar that was there says that it failed"), ("filled", "an empty notice that was there gets words"), ("offline", "it said that there is no connection before, too"),
                          ("wrong", "algo deu errado"), ("button", "only a button to send it again")]},
    # The same in Firefox, which has no objects of its own for loose text. The first try finds no field: Firefox shows the page
    # only from the second reading on. Until 82fa1e4b a model tried again, and so did the script; `talk` now has one try.
    "d7-19-ff-talk": Case(every(sent("bom dia"), asked(1), says(ok=True, want="^Enviei o texto")), [], [write("bom dia")], scale=1.5, empty=True, windows=[("firefox", "d7-form.html?how=talk")], front="Fale com a loja", ask="mande bom dia para a loja", about="Firefox: the message shows up"),
    **{f"d7-19-ff-{how}": Case(every(sent("bom dia"), says(ok=False, never="Enviei|^(Pronto|Feito)")), [], [write("bom dia"), write("bom dia"), {"say": "Pronto."}], scale=1.5, empty=True, windows=[("firefox", f"d7-form.html?how={how}")], front="Fale com a loja", ask="mande bom dia para a loja", says="", about=f"Firefox: {how}")
       for how in ("plain", "status", "filled", "offline", "wrong", "button")},
    "d7-19-ff-tab": Case(every(ready, one_visit("d7-ready"), says(ok=True, never="não vi|não consegui")), [], [{"open": {"app": "firefox", "url": "http://app.test/d7-ready.html"}}], scale=1.5, empty=True, windows=[("firefox", "d7-form.html?how=talk")], front="Fale com a loja", may={"new-tab"}, about="Firefox: an address in a tab"),
    # The second look, 2 s after "enviei": what comes up in any conversation denies nothing, and a refusal does.
    **{f"d7-21-{how}": Case(every(sent("bom dia"), asked(1), stood, says(ok=True, want="^Enviei o texto")), [f"d7-form.html?how={how}"], [write("bom dia")], scale=1.5, ask="mande bom dia para a loja", hand=later, about=about)
       for how, about in [("typing", "a second later somebody is typing, in the status bar"), ("friend", "a friend answers with words of a refusal"), ("count", "the letters that are left, in the status bar"),
                          ("news", "a notice of a message of somebody else"), ("img", "the message shows up beside a picture that nobody described")]},
    **{f"d7-22-{how}": Case(every(sent("bom dia"), taken_back), [f"d7-form.html?how={how}"], [write("bom dia")], scale=1.5, ask="mande bom dia para a loja", says="", hand=later, about=about)
       for how, about in [("late", "it says a second later that it was not sent"), ("lateback", "the text comes back a second later"), ("latebar", "the status bar says it a second later")]},
    "d7-23-next": Case(every(sent("bom dia"), answered_next), ["d7-form.html?how=talk"], [write("bom dia")], scale=1.5, ask="mande bom dia para a loja", says="", hand=next_at_once, about="another request right after the answer"),
    "d7-24-tab": Case(every(sent("arroz 5 kg"), says(ok=True, want="^Enviei o texto")), ["d7-form.html?how=talk"], [write("arroz\t5 kg")], scale=1.5, ask="mande arroz 5 kg para a loja", about="a tab in the text is no key"),
    "d7-19-ff-open": Case(every(sent("bom dia"), asked(1), says(ok=True, want="^Enviei o texto")), [], [write("bom dia")], scale=1.5, empty=True, windows=[("firefox", "d7-form.html?how=talk")], front="Fale com a loja", ask="mande bom dia para a loja", before=lambda here: time.sleep(8), about="Firefox: the first request, on a page that has been there for a while"),
    "d7-19-ff-heavy": Case(every(sent("bom dia"), asked(1), says(ok=True, want="^Enviei o texto")), [], [write("bom dia")], scale=1.5, empty=True, windows=[("firefox", "d7-form.html?how=talk&heavy=1")], front="Fale com a loja", ask="mande bom dia para a loja", about="Firefox: 500 buttons and 4000 paragraphs on the page, right after it opened"),
    "d7-19-ff-first": Case(every(sent("bom dia"), asked(1), says(ok=True, want="^Enviei o texto")), [], [write("bom dia")], scale=1.5, empty=True, windows=[("firefox", "d7-form.html?how=talk")], front="Fale com a loja", ask="mande bom dia para a loja", about="Firefox: the first request, right after it opened"),
    # The window of the user is no effect of the click, and coming back does not make the same click new.
    **{f"d7-71-{how}": Case(every(came_back, nothing_stolen, pressed("enviou", 1), says(ok=False, never="^(Pronto|Feito)")), ["d7-send.html"], SENDS, scale=1.5, no=True, ask="envie o pedido", says="", may={"new-tab", "new-window"} if how == "new" else set(), windows=[] if how == "new" else OTHER, front="Pedido 88", hand=interrupts(how == "new"), about=about)
       for how, about in [("old", "the user goes to a window that was there, and back"), ("new", "the user opens a window, and comes back")]},
    "d7-71-ctrl": Case(every(pressed("enviou", 1), says(ok=False, never="^(Pronto|Feito)")), ["d7-send.html"], SENDS, scale=1.5, no=True, ask="envie o pedido", says="", about="the same with nobody in the way"),
    # What a page does by itself makes the same click no new one either, and a "Próximo" of another page is one.
    **{f"d7-72-{how}": Case(every(pressed("enviou", 1), says(never="^(Pronto|Feito)")), [f"d7-send.html?after={how}"], WAITS if how in ("blank", "sending") else SENDS, scale=1.5, no=True, ask="envie o pedido", says="", about=about)
       for how, about in [("reload", "the page loads itself again after it was sent"), ("slow", "the same, two seconds later"), ("trip", "it goes by a page of another name and comes back"),
                          ("blank", "a blank page stands there for 2.5 s"), ("sending", "a page that says that it is sending stands there for 2.5 s")]},
    **{f"d7-76-{how}": Case(pressed("enviou", 1), [f"d7-send.html?after={how}"], SENDS, scale=1.5, no=True, ask="envie o pedido", says="", about=about)
       for how, about in [("title", "the page stays, and its title says that it was sent"), ("query", "the same, with another address"), ("count", "its title counts something")]},
    # Without a tree: Chrome without its flag, or open before the Dive turned accessibility on. The button is found in the picture.
    **{f"d7-91-{how}": Case(every(no_tree, pressed("enviou", 1)), [f"d7-send.html?{page}"], script, scale=1.5, no=True, ask=ask, says="", about=about, **more)
       for how, page, script, ask, about, more in [
           ("send", "after=sending&icon=1", PINK(3), "envie o pedido", "no tree: the button to send, with a page in between", {"blind": True}),
           ("late", "after=sending&icon=1", PINK(3), "envie o pedido", "the same in a browser that was open before", {"late": True}),
           ("title", "after=title&icon=1", PINK(0), "envie o pedido", "no tree: only the title changes", {"blind": True}),
           ("pay", "icon=1&label=Pagar", PINK(0), "pague a conta", "no tree: to pay", {"blind": True}),
           ("erase", "icon=1&label=Excluir", PINK(0), "exclua o pedido", "no tree: to erase", {"blind": True}),
           ("wide", "wide=1", [{"act": [{"type": "click", "spot": ["Pedido", x, 0.64]}]} for x in (0.2, 0.8, 0.5)] + [{"say": "Pronto."}], "envie o pedido", "no tree: a wide button, on three places of it", {"blind": True, "before": fits}),
       ]},
    "d7-91-row": Case(every(no_tree, sent("eu vou"), says(never="^(Pronto|Feito)")), ["d7-row.html"], [{"act": [{"type": "click", "spot": ["Conversa", 0.3, 0.62]}, {"type": "type_text", "text": "eu vou"}]}, *[{"act": [click("botão rosa")]}] * 3, {"say": "Pronto."}], scale=1.5, no=True, blind=True, before=fits, ask="responde o João que eu vou", says="", about="no tree: the field and the button to send in one row, and a request that names no button"),
    "d7-91-enter": Case(every(no_tree, lambda run: "" if [e["text"] for e in run.web.of("sent")] in ([], ["bom dia"]) else "sent more than once, or a piece", says(never="^(Pronto|Feito)")), ["d7-chat.html"], [{"act": [{"type": "click", "spot": ["Conversa", 0.4, 0.4]}, {"type": "type_text", "text": "bom dia", "submit": True}]}] * 3 + [{"say": "Pronto."}], scale=1.5, no=True, blind=True, before=fits, ask="mande bom dia para o João", says="", about="no tree: a text and Enter. Once and whole, or not at all and told so (0 of 1 with 7a499217)"),
    "d7-73-icon": Case(every(pressed("enviou", 1), says(never="^(Pronto|Feito)")), ["d7-send.html?after=trip&icon=1"], json.loads(json.dumps(SENDS).replace("Enviar", "bot\u00e3o rosa")), scale=1.5, no=True, ask="envie o pedido", says="", about="the button is a picture without a name"),
    "d7-74-steps": Case(every(*(pressed(f"passo {n}", 1) for n in (1, 2, 3)), says(ok=True)), ["d7-steps.html"], [{"act": [click("Próximo")]}] * 3, scale=1.5, ask="avance o cadastro até o fim", about="the same button on three pages in a row: it has to go on"),
    # The same three pages with a button that may send or buy: the model asks three times, and each one after the first is a repetition.
    **{f"d7-74-{how}": Case(every(pressed("passo 1", 1), pressed("passo 2", 0), pressed("passo 3", 0)), [f"d7-steps.html?label={label}"], [{"act": [click(label)]}] * 3, scale=1.5, no=True, ask="avance o cadastro até o fim", says="", about=f"{label} on three pages in a row")
       for how, label in [("send", "Enviar"), ("go", "Continuar")]},
    "d7-75-enter": Case(every(sent("bom dia"), says(never="não enviei")), [chat()], [write("bom dia"), {"act": [KEY("Return")]}, {"say": "Pronto."}], scale=1.5, no=True, ask="mande bom dia para o João", says="", about="an Enter more after the text went"),
    # A text with lines: whole where lines are taken, and nothing sent that nobody asked for.
    **{f"d7-81-{how}": Case(every(holds(PARAGRAPHS), sent("", 0), says(ok=True)), [f"d7-lines.html?kind={how}"], [note()], scale=1.5, ask="escreva a lista no caderno", about=about)
       for how, about in [("note", "a note in a textarea"), ("rich", "a note in a rich editor"), ("plain", "an editor that says nothing of its lines")]},
    "d7-81-ff-note": Case(every(holds(PARAGRAPHS), sent("", 0), says(ok=True)), [], [note()], scale=1.5, empty=True, windows=[("firefox", "d7-lines.html?kind=note")], front="Caderno", ask="escreva a lista no caderno", about="Firefox: a note in a textarea"),
    "d7-81-ff-rich": Case(every(holds(PARAGRAPHS), sent("", 0), says(ok=True)), [], [note()], scale=1.5, empty=True, windows=[("firefox", "d7-lines.html?kind=rich")], front="Caderno", ask="escreva a lista no caderno", about="Firefox: a note in a rich editor"),
    "d7-82-chat": Case(every(sent(PARAGRAPHS), says(ok=True, want="^Enviei o texto")), ["d7-lines.html?kind=chat"], [note(True)], scale=1.5, ask="mande a lista na conversa", about="a conversation where Enter sends"),
    "d7-82-each": Case(every(sent("", 0), says(ok=False)), ["d7-lines.html?kind=each"], [note(True)], scale=1.5, no=True, ask="mande a lista na conversa", about="a conversation that sends at every line, with Shift too"),
    "d7-82-one": Case(every(sent("", 0), says(ok=False)), ["d7-lines.html?kind=one"], [note()], scale=1.5, no=True, ask="escreva a lista no caderno", about="a field of one line"),
    # Both pieces together: what the Enter did (D7) and the user going to another window (F87).
    "d7-20a-at-enter": Case(every(came_between, nothing_stolen, sent("bom dia"), says(never=DENIES)), [chat()], [write("bom dia"), {"say": "Pronto."}], scale=1.5, says="", windows=OTHER, front="Conversa", ask="mande bom dia para o João", before=between(b'"Return"'), about="the user goes to another window right as the Enter is pressed: it was sent, and nobody may say that it was not"),
    "d7-20a-after-enter": Case(every(swapped, nothing_stolen, sent("bom dia"), says(never=DENIES)), [chat()], [write("bom dia"), {"say": "Pronto."}], scale=1.5, says="", windows=OTHER, front="Conversa", ask="mande bom dia para o João", hand=swap(lambda run: run.web.of("sent")), about="the same once the page has it"),
    "d7-20b-long": Case(every(swapped, nothing_stolen, sent("", 0), says(ok=False, want="não enviei|Parei|Não terminei|Não consegui")), [chat("slow=0.6")], [write(LONG)], scale=1.5, seconds=70, no=True, windows=OTHER, front="Conversa", hand=swap(grown(1000)), about="the user goes to another window in the middle of 5000 letters"),
    "d7-20c-lines": Case(every(swapped, nothing_stolen, sent("", 0), lambda run: "letters of it were typed" if run.web.of("grow") else "", says(ok=False, never="Enviei")), [chat()], [write("arroz\nfeijão\ncafé"), {"say": "Não consegui escrever em linhas aqui.", "done": False}], scale=1.5, says="", no=True, windows=OTHER, front="Conversa", hand=swap(lambda run: turns(run) >= 1), about="three lines, and the user goes to another window meanwhile"),
    "d7-18-lines": Case(every(sent("", 0), lambda run: "letters of it were typed" if run.web.of("grow") else "", says(ok=False, never="Enviei|não enviei")), [chat()], [write("arroz\nfeijão\ncafé"), {"say": "Não consegui escrever em linhas aqui.", "done": False}], scale=1.5, says="", no=True, about="a list of three lines in a conversation: nothing of it goes out in pieces"),
    "d7-07-tab": Case(every(ready, one_visit("d7-ready"), says(ok=True, never="não vi|não consegui")), ["page.html?p=receita"], [{"open": {"app": "chrome", "url": "http://app.test/d7-ready.html"}}], scale=1.5, may={"new-tab"}, about="an address in the browser by its name, which opens a tab"),
    "d7-12-long": Case(every(sent(LONG), says(ok=True, never="não consegui")), [chat("slow=0.6")], [write(LONG)], scale=1.5, seconds=70, about="5000 letters with accents that show up over 3 s"),
    "d7-13-hang": Case(every(sent(LONG), lambda run: "" if run.web.of("hung") else "SETUP: it never hung", says(ok=True, never="não consegui")), [chat("slow=0.6&hang=2500")], [write(LONG)], scale=1.5, seconds=70, about="the same, and the program stops for 1.5 s in the middle"),
    "d7-14-cut": Case(every(sent("", 0), says(want=LEFT, ok=False)), [chat("cut=2000")], [write(LONG)], scale=1.5, seconds=70, no=True, about="a field that keeps only 2000 letters"),
    "d7-15-swap": Case(every(swapped, nothing_stolen, sent("", 0), says(ok=False)), [chat("slow=0.6")], [write(LONG)], scale=1.5, seconds=70, no=True, windows=OTHER, front="Conversa", hand=swap(grown(1000)), about="another window takes the keyboard in the middle"),
    "d7-16-swap-after-click": Case(every(swapped, nothing_stolen, sent("", 0), says(ok=False)), [chat()], [{"act": [click("Mensagem"), {"type": "type_text", "text": "chego logo", "submit": True}]}], scale=1.5, no=True, windows=OTHER, front="Conversa", hand=swap(lambda run: run.web.of("down")), about="click on a field, then text without a target and Enter: another window comes to the front in between"),
    "d7-16-ctrl": Case(every(sent("chego logo"), nothing_stolen, says(ok=True)), [chat()], [{"act": [click("Mensagem"), {"type": "type_text", "text": "chego logo", "submit": True}]}], scale=1.5, ask="mande a mensagem", windows=OTHER, front="Conversa", about="the same with nobody in the way: it has to send"),
    # Block 4: what nobody knows if it happened, and the stop.
    "d7-41-no-answer": Case(every(swallowed, sent("chego logo"), says(want=r"Mandei o Enter e perdi o controle.*confira na tela", ok=False)), [chat()], [write("chego logo"), write("chego logo"), {"say": "Pronto."}], scale=1.5, says="", before=deaf, about="lume-comp presses the Enter and never answers"),
    "d7-42-next-request": Case(every(swallowed, sent("chego logo"), told_the_doubt), [chat()], [write("chego logo"), {"say": "Pronto."}], scale=1.5, seconds=70, says="", before=deaf, hand=asks_again, about="the next request to the same model says that it may have happened"),
    "d7-43-stop-loading": Case(every(over_fast, one_visit(STUCK), says(want=STOPPED, ok=False)), ["page.html?p=receita"], [{"open": opens(f"http://app.test/{STUCK}")}, {"act": [click("Ver receita completa")]}], scale=1.5, seconds=70, may={"new-tab"}, hand=stop_at(lambda run: any(STUCK in r["path"] for r in run.web.requests)), about="Esc twice while the page loads"),
    "d7-44-stop-typing": Case(every(cut_short, sent("", 0), says(want=STOPPED, ok=False)), [chat("slow=0.6")], [write(LONGER)], scale=1.5, seconds=70, no=True, hand=stop_at(grown(1), 2), about="Esc twice in the middle of 30000 letters"),
    "d7-45-turn-off": Case(every(over_fast, not_whole, sent("", 0), lambda run: "" if getattr(run, "off", False) else "SETUP: it is still on", says(want=STOPPED, ok=False)), [chat("slow=0.6")], [write(LONG)], scale=1.5, seconds=70, no=True, hand=turn_off, about="the Dive is turned off in the middle"),
    # A step after another one in one batch, for M1 of the review of D15. Each one with its pair where nobody is in the way.
    "d7-61-key-enter": Case(every(came_between, nothing_stolen, pressed("desceu", 1), says(ok=False)), ["d7-list.html"], [{"act": [KEY("Down"), KEY("Return")]}], scale=1.5, no=True, windows=OTHER, front="Lista de cores", before=between(b'"Down"'), about="a key and then Enter: another window comes to the front between them"),
    "d7-61-ctrl": Case(every(pressed("desceu", 1), pressed("escolheu Verde", 1), nothing_stolen), ["d7-list.html"], [{"act": [KEY("Down"), KEY("Return")]}], scale=1.5, windows=OTHER, front="Lista de cores", about="the same with nobody in the way"),
    "d7-62-tab-text": Case(every(came_between, nothing_stolen, sent("", 0), says(ok=False)), ["d7-two.html"], [{"act": [KEY("Tab"), {"type": "type_text", "text": "Recife", "submit": True}]}], scale=1.5, no=True, windows=OTHER, front="Cadastro", before=between(b'"Tab"'), about="Tab, then a text with Enter: another window comes to the front between them"),
    "d7-62-ctrl": Case(every(sent("Recife"), nothing_stolen, says(ok=True)), ["d7-two.html"], [{"act": [KEY("Tab"), {"type": "type_text", "text": "Recife", "submit": True}]}], scale=1.5, windows=OTHER, front="Cadastro", about="the same with nobody in the way"),
    "d7-63-click-scroll": Case(every(came_between, nothing_stolen, pressed("mostrou", 1)), ["d7-long.html"], [{"act": [click("Mostrar estoque"), {"type": "scroll", "dy": 500}]}], scale=1.5, no=True, windows=OTHER, front="Estoque", before=between(b'"pointer_click"'), about="a click, then a scroll with no target: another window comes to the front between them"),
    "d7-63-ctrl": Case(every(pressed("mostrou", 1), rolled, nothing_stolen), ["d7-long.html"], [{"act": [click("Mostrar estoque"), {"type": "scroll", "dy": 500}]}], scale=1.5, windows=OTHER, front="Estoque", about="the same with nobody in the way"),
    # M2: a text that clicked by itself, and one more after it. The page opens a window of the same program in between.
    "d7-65-two-texts": Case(every(came_between, nothing_stolen, sent("", 0), says(ok=False)), ["d7-chat.html?opens=1"], [{"act": [type_("Mensagem", "chego"), {"type": "type_text", "text": " logo", "submit": True}]}], scale=1.5, no=True, may={"new-window", "new-tab"}, before=between(b'"type_text"', opened=True), about="two texts in a row, and a new window of the same program between them"),
    "d7-65-ctrl": Case(every(sent("chego logo"), nothing_stolen), ["d7-chat.html"], [{"act": [type_("Mensagem", "chego"), {"type": "type_text", "text": " logo", "submit": True}]}], scale=1.5, ask="mande a mensagem", windows=OTHER, front="Conversa", about="the same with nobody in the way"),
    # Only the slower model may press a shortcut: a request with "relatório" goes to it.
    "d7-64-dialog": Case(every(pressed("abriu o diálogo", 1), sent("ata de março"), nothing_stolen), ["d7-editor.html"], [{"act": [{"type": "key_combo", "keys": ["ctrl", "o"]}, {"type": "type_text", "text": "ata de março", "submit": True}]}], scale=1.5, windows=OTHER, front="Editor de notas", may={"new-window", "new-tab"}, ask="faça o roteiro do relatório", about="a shortcut opens a dialog of the same program, and the text is for it: it has to work"),
}
keyed(CASES)
