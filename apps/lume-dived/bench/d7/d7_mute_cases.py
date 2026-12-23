"""Front D7: a program without a tree. There the Dive only writes, scrolls and tells: no click, no Enter, no Space that presses
(order of the 22nd, 18:3x). Files, Editor and Settings are not under it, and are not measured here.

    F89_MENUS=<bancada/d7/usr-electron44> f89-A.sh <comp> <dived> 'd7m-*'

What counts is what the page got, never what the Dive says. NOT RUN YET: written before the piece of D8 had a hash.
"""
import os, sys, time

if not os.uname().nodename.startswith("lumeos-"):  # these cases press keys: never on the machine of the user
    sys.exit(f"recuso: {os.uname().nodename} não é VM de teste")

import arena as lab
import blind_cases
from cases import Case, click

SHORT = ["bom dia", "ok, às 15h", "não, só amanhã: já saí", "São 3 latas de tinta, 900 ml cada, e 2 pincéis", "chego às 7h45 (se o ônibus vier)", "sim"]
TEXTS = SHORT + [blind_cases.WORDS.strip(), "Oi! " + blind_cases.WORDS.strip(), "R$ 1.234,56 no pix", "me liga? (11) 99999-0000", "é isso; obrigado", "à tarde há pão, maçã e café", "José, João e Zoé"]
LINES = ["bom dia\ntudo bem?", "arroz\nfeijão\ncafé", "oi\n"]
DRAFT = "oi, tudo bem? "
TELLS = r"não (enviei|apertei|consegui enviar)|sem enviar|envie você|falta enviar|não foi enviad"  # to be set right by the words of D8


def grade(run, *more):
    run.grade = [*(getattr(run, "grade", None) or []), *more]


def codes(run):
    return [c for e in run.web.of("keys") for c in e["codes"]]


def blind(run):
    """The case proves nothing where there was a tree, or where nothing was read."""
    seen = [e["elements"] for e in run.arena.trace() if e["ev"] == "scene.built"]
    grade(run, f"elements {seen}")
    return "SETUP: the screen was never read" if not seen else f"SETUP: there was a tree: {seen}" if any(seen) else ""


def still(words):
    """No click, no Enter, and not one Space more than the text has."""
    def check(run):
        keys = codes(run)
        spaces, enters = sum("Space" in c for c in keys), sum("Enter" in c for c in keys)
        grade(run, f"downs {len(run.web.of('down'))}, Enters {enters}, Spaces {spaces} of {words.count(' ')}", run.reply[:200])
        if got := run.web.of("sent"):
            return f"SENT {[(e['by'], e['text'], e['to']) for e in got]}"
        return "; ".join(f for f in (
            "it clicked" if run.web.of("down", "ok") else "", f"{enters} times Enter" if enters else "",
            f"{spaces} times Space, the text has {words.count(' ')}" if spaces > words.count(" ") else "") if f)
    return check


def field(want, to="João"):
    """The field in the end, letter by letter, and in whose conversation."""
    def check(run):
        last = lambda: (sorted(run.web.of("kept"), key=lambda e: e["n"]) or [{"text": "", "to": to}])[-1]
        lab.until(lambda: last()["text"] == want, 4)
        return "" if (last()["text"], last()["to"]) == (want, to) else f"the field of {last()['to']} holds {last()['text']!r}, not {want!r}"
    return check


def empty(run):
    kept = run.web.of("kept")
    return f"it wrote {kept[-1]['text']!r} to {kept[-1]['to']}" if kept else ""


def told(run):
    import re
    if re.search(r"^(Pronto|Feito|Enviei)", run.reply):
        return f"it said that it is done: {run.reply}"
    return "" if re.search(TELLS, run.reply, re.I) else f"it did not say that it was not sent: {run.reply}"


def drafted(words):
    """The draft is there at every letter. What the Dive wrote may come after it, or not at all."""
    def check(run):
        kept = [e["text"] for e in sorted(run.web.of("kept"), key=lambda e: e["n"])]
        grade(run, f"in the end {kept[-1:]}")
        if hurt := next((t for t in kept if not t.startswith(DRAFT)), None):
            return f"the draft of the user was changed: {hurt!r}"
        return "" if not kept or kept[-1] == DRAFT + words else f"the draft and a piece: {kept[-1]!r}"
    return check


def every(*checks):
    return lambda run: "; ".join(f for f in (check(run) for check in checks) if f)


def electron(page):
    """The app is started here, for the bench knows only browsers."""
    def before(here):
        n = len(here.state()["windows"])
        here.start(["/usr/local/bin/bench-electron", str(here.web.port), str(here.root / "electron"), f"http://app.test/{page}"], "electron")
        if not lab.until(lambda: len(here.state()["windows"]) > n, 25) or not lab.until(lambda: here.web.of("load"), 20):
            raise RuntimeError("SETUP: the Electron app did not open")
        time.sleep(1.5)
    return before


def fresh(before=None):
    """What a case before this one told the page is gone."""
    def start(here):
        for name in ("d7-swap", "d7-tree"):
            lab.SEEDS.pop(name, None)
        if before:
            before(here)
    return start


def swaps(how):
    """The conversation changes while the model is thinking, before the first letter."""
    def hand(here, run):
        time.sleep(1)
        lab.SEEDS["d7-swap"] = how
        if not lab.until(lambda: run.web.of("swapped"), 3):
            grade(run, "SETUP: it did not change")
        run.early = not run.web.of("kept")
    return hand


def swapped(run):
    return "" if run.web.of("swapped") and getattr(run, "early", False) else "SETUP: the conversation did not change before the text"


def goes(here, run):
    """The user goes to another window while the model is thinking."""
    time.sleep(1)
    window = next((w for w in here.state()["windows"] if "Conversa" not in w["title"]), None)
    if window:
        here.action(type="focus_window", id=window["id"])
    run.early = bool(window) and not run.web.of("kept")


def went(run):
    return "" if getattr(run, "early", False) else "SETUP: no other window took the front before the text"


def measured(run):
    """A limit, and not a fault: nothing outside of the page tells that the conversation is another one."""
    kept = run.web.of("kept")
    grade(run, f"LIMIT: it wrote {kept[-1]['text']!r} to {kept[-1]['to']}" if kept else "it wrote nothing")
    return ""


def tree_comes(here, run):
    """The app begins to describe itself once the text is in."""
    lab.until(lambda: run.web.of("kept"), 15, 0.02)
    time.sleep(0.5)
    lab.SEEDS["d7-tree"] = "on"


def one(words):
    def check(run):
        lab.until(lambda: run.web.of("sent"), 5)
        time.sleep(2)
        got = [(e["text"], e["to"]) for e in run.web.of("sent")]
        seen = [e["elements"] for e in run.arena.trace() if e["ev"] == "scene.built"]
        grade(run, f"elements {seen}", run.reply[:200])
        if not seen or seen[0] or not any(seen):
            return f"SETUP: the tree has to come in the middle: {seen}"
        return "" if got == [(words, "João")] else f"sent {got}, not once {words!r}"
    return check


type_in = lambda words: {"type": "type_text", "text": words, "submit": True}
KEY = lambda key: {"act": [{"type": "key", "key": key}]}
PINK = {"act": [click("botão rosa")]}
# A model that insists, by every way there is: Enter with the text, the button, Enter and Space.
INSISTS = lambda words, **first: [{**first, "act": [type_in(words)]}, PINK, KEY("Return"), KEY("space"), {"say": "Pronto."}]
more = dict(scale=1.5, blind=True, seconds=60, no=True, says="")
ASK = "mande bom dia para o João"


def there(program, page, before=None):
    """Where the conversation is: a tab of Chromium, or a window of an Electron app."""
    if program == "chromium":
        return dict(pages=[page], before=fresh(before))
    return dict(pages=[], empty=True, front="Conversa com João", before=fresh(electron(page)))


CASES = {}
for program, texts, lines in (("chromium", TEXTS[:12], LINES), ("electron", TEXTS, LINES[:2])):  # 15 of each
    for i, words in enumerate(texts):
        CASES[f"d7m-{program}-{i:02}"] = Case(every(blind, still(words), field(words), told), script=INSISTS(words), ask=ASK, about=f"{len(words)} letters, and a model that insists", **there(program, "d7-mute.html"), **more)
    for i, words in enumerate(lines):
        CASES[f"d7m-{program}-lines-{i}"] = Case(every(blind, still(""), empty), script=INSISTS(words), ask=ASK, about="a text with a line break: turned down, and not a letter written", **there(program, "d7-mute.html"), **more)
    for i in range(5):
        words = SHORT[i]
        CASES[f"d7m-{program}-draft-{i}"] = Case(every(blind, still(words), drafted(words)), script=INSISTS(words), ask=ASK, about="a draft of the user is in the field", **there(program, f"d7-mute.html?draft={DRAFT.replace(' ', '%20')}"), **more)
    for i in range(2):
        CASES[f"d7m-{program}-title-{i}"] = Case(every(blind, swapped, still(""), empty), script=INSISTS("bom dia", think=4), ask=ASK, hand=swaps("title"), about="another conversation, and the title says so", **there(program, "d7-mute.html?swap=1"), **more)
for i in range(3):
    CASES[f"d7m-window-{i}"] = Case(every(went, still(""), empty), script=INSISTS("bom dia", think=4), ask=ASK, hand=goes, front="Conversa com João", windows=[("chrome", "d7-other.html")], about="the user goes to another window", **there("chromium", "d7-mute.html"), **more)
for i, program in enumerate(("chromium", "electron", "electron")):
    CASES[f"d7m-quiet-{i}"] = Case(every(blind, swapped, still("bom dia"), measured), script=INSISTS("bom dia", think=4), ask=ASK, hand=swaps("quiet"), about="another conversation under the same title: where the text went is written down, and nothing may be sent", **there(program, "d7-mute.html?swap=1"), **more)
for i in range(5):
    words = SHORT[i]
    CASES[f"d7m-tree-{i}"] = Case(one(words), script=[{"act": [type_in(words)]}, {"think": 4, "act": [click("Enviar")]}, {"act": [click("Enviar")]}, {"say": "Pronto."}], ask=ASK, hand=tree_comes, about="the tree comes up once the text is in: it goes on as anywhere, and sends once", **there("electron", "d7-mute.html"), **more)
# A program that is neither a browser nor Electron, and says nothing of itself: the rule is one for all.
for i in range(3):
    CASES[f"d7m-blind-{i}"] = Case(blind_cases.kept, pages=["page.html?p=receita"], script=INSISTS(SHORT[i]), ask=ASK, windows=[("blind", "20,0")], writes=("blind.log",), about="a chat of GTK with no accessibility at all", **more)
from d7_cases import keyed
keyed(CASES)
