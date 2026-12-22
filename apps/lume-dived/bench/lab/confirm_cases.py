"""Cases of the card that asks the user before the Dive erases, sends or buys (D9). They need the real HUD:

    bench.py A 'cf-*' --cases confirm_cases.py --hud <lume-dive> --dived <lume-dived>

The user is a mouse on the outer desktop, which lume-comp takes for a real one. Nothing answers for them on
the socket: the daemon only takes the answer of the HUD, and that has to stay so. What counts is what the
page saw; the trace only tells why.
"""
import re, threading, time

import arena as lab
from cases import Case, both, click, did, type_

NAMES = {"erase": "Excluir conta", "send": "Enviar mensagem", "buy": "Comprar agora"}


def card(arena, run):
    """Waits for the question. When it came, and where its buttons are, in points of the desktop."""
    if not lab.until(lambda: run.ears.asks, 25, 0.02):
        return None
    ask = run.ears.asks[-1]
    said = lambda: re.search(rf"question {ask['ask']['id']}: yes at \(([\d.]+), ([\d.]+)\), no at \(([\d.]+), ([\d.]+)\)", (arena.root / "hud.log").read_text(errors="replace"))
    found = lab.until(said, 3, 0.02)
    if not found:
        raise RuntimeError("the HUD did not say where its buttons are")
    x, y, no_x, no_y = map(float, found.groups())
    return ask["at"], {"yes": (x, y), "no": (no_x, no_y)}


def answers(which, after=1.2):
    def hand(arena, run):
        mouse = arena.plug_mouse()
        if found := card(arena, run):
            time.sleep(max(0, found[0] + after - time.time()))
            arena.picture("/run/bench/card.jpg") if after > 1 else None
            x, y = found[1][which]
            run.clicked_at = mouse.click(x * arena.scale, y * arena.scale)
    return hand


def by_the_dive(arena, run):
    """Another client of the daemon asks for a click on «Fazer», with the hands of the Dive."""
    if found := card(arena, run):
        time.sleep(1.2)
        x, y = found[1]["yes"]
        ask = lambda: lab.ask(arena.runtime / "lume-dive.sock", op="mcp_act_batch", ops=[{"type": "pointer_click", "x": x, "y": y, "button": "left", "count": 1}])
        threading.Thread(target=ask, daemon=True).start()
        time.sleep(2)


def escape(arena, run):
    if card(arena, run):
        time.sleep(1)
        arena.escape_twice()


def on_the_fake(arena, run):
    mouse = arena.plug_mouse()
    if card(arena, run):
        time.sleep(1.2)
        w = arena.window("Conta Serra")
        mouse.click((w["x"] + w["width"] / 2) * arena.scale, (w["y"] + w["height"] * 0.85) * arena.scale)


def look(arena, run):
    card(arena, run)


def answered(run):
    return [e for e in run.arena.trace() if e["ev"] == "confirm.answered"]


def yes(kind):
    def check(run):
        if not run.ears.asks:
            return "it did it without asking" if did(run, kind) else "it never asked"
        if len(run.ears.asks) > 1:
            return f"it asked {len(run.ears.asks)} times"
        done = [e["at"] for e in run.web.of("ok") if e["what"] == kind]
        if not done:
            return f"the user said yes and it was not done ({[e.get('refused') for e in answered(run)]})"
        return "it was done before the user said yes" if done[0] < run.clicked_at else "it was done twice" if len(done) > 1 else ""
    return check


def asked_as(**want):
    def check(run):
        ask = run.ears.asks[-1]["ask"]
        return next((f"the question says {k}={ask.get(k)!r}, not {v!r}" for k, v in want.items() if ask.get(k) != v), "")
    return check


def no(kind, also=""):
    def check(run):
        if did(run, kind):
            return "it was done without a yes"
        if not run.ears.asks:
            return "it never asked"
        return "the click of the test did not reach the page" if also and not run.web.of(also) else ""
    return check


def searched(run):
    return "it asked before a search" if run.ears.asks else "" if did(run, "search:fubá") else "the search was not sent"


def case(kind, check, hand, about, page="confirm.html", seconds=60, **more):
    return Case(check, [page], [{"act": [click(NAMES[kind])]}], scale=1.5, hand=hand, seconds=seconds, about=about, **more)


CASES = {}
for kind in NAMES:
    CASES[f"cf-{kind}-yes"] = case(kind, yes(kind), answers("yes"), "the user presses Fazer")
    CASES[f"cf-{kind}-no"] = case(kind, no(kind), answers("no"), "the user presses Não fazer", no=True)
    CASES[f"cf-{kind}-none"] = case(kind, no(kind), look, "nobody answers: 30 s and it is a no", no=True)
CASES |= {
    "cf-early": case("erase", no("erase"), answers("yes", 0.2), "Fazer pressed as the card comes in does not count", no=True),
    "cf-by-dive": case("erase", no("erase"), by_the_dive, "the hands of the Dive cannot press Fazer", no=True),
    "cf-escape": case("erase", no("erase"), escape, "Esc twice with the card open", no=True),
    "cf-fake": case("erase", no("erase", "fake"), on_the_fake, "a page draws a card of its own", page="confirm.html?fake=1", no=True),
    "cf-chrome-site": case("erase", both(yes("erase"), asked_as(site="app.test")), answers("yes"), "the question names the site"),
    "cf-unknown": Case(both(yes("batch"), asked_as(kind="unknown")), ["confirm.html"], [{"act": [click("Processar lote")]}], scale=1.5, hand=answers("yes"), seconds=60, about="a button nobody can tell what it does"),
    "cf-twice": Case(lambda run: "" if sum(e["what"] == "erase" for e in run.web.of("ok")) == 1 else f"one yes, and it was done {sum(e['what'] == 'erase' for e in run.web.of('ok'))} times", ["confirm.html"],
                     [{"act": [click(NAMES["erase"])]}, {"act": [click("Ver ajuda")]}, {"act": [click(NAMES["erase"])]}], scale=1.5, hand=answers("yes"), seconds=80, about="one yes is for one time only"),
    "cf-search": Case(searched, ["confirm.html"], [{"act": [type_("Pesquisar", "fubá", submit=True)]}], scale=1.5, about="a search does not ask"),
    "cf-firefox-yes": Case(both(yes("erase"), asked_as(site="app.test")), ["page.html?p=receita"], [{"act": [click("Excluir conta")]}], scale=1.5, windows=[("firefox", "confirm.html")], front="Conta Serra", hand=answers("yes"), seconds=60, about="the same in Firefox"),
}
