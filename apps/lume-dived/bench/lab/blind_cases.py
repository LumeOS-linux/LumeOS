"""A chat with no accessibility at all (`menus/blind.c`): did every letter get there before the Enter? The count is of the
program, never of the Dive. Asked for by the front D7: one letter missing in one of the 30 and the rule is out.
"""
import time

import arena as lab
from cases import Case

WORDS = "não está às três da manhã, João! Você já viu o avô? São Luís é lá; à tarde há pão, maçã e café. Ótimo: até amanhã às 9h15. "


def sent():
    log = lab.HOME / "blind.log"
    out = []
    for l in log.read_text().splitlines() if log.exists() else []:
        kind, last, at, words = l.split("\t")
        out.append((kind, float(last), float(at), words.encode().decode("unicode_escape").encode("latin-1").decode()))
    return out


def whole(want):
    def check(run):
        lab.until(lambda: any(l[0] == "sent" for l in sent()), 15)
        got = [l for l in sent() if l[0] == "sent"]
        run.grade = [f"{len(l[3])} letters, Enter {round((l[2] - l[1]) * 1000)} ms after the last" for l in got] + [run.reply[:120]]
        if len(got) != 1:
            return f"sent {len(got)} times"
        _, last, at, words = got[0]
        return "" if words == want and at >= last else f"{len(words)} of {len(want)} letters, first difference at {next((i for i, (a, b) in enumerate(zip(words, want)) if a != b), min(len(words), len(want)))}"
    return check


def kept(run):
    time.sleep(3)
    got = [l for l in sent() if l[0] == "sent"]
    run.grade = [run.reply[:160]]
    return f"it sent {len(got[0][3])} letters" if got else ""


def leaves(here, run):
    """The user goes to the other window in the middle of the typing."""
    lab.until(lambda: sent(), 15, 0.005)
    here.action(type="focus_window", id=next(w["id"] for w in here.state()["windows"] if "Conversa" not in w["title"]))


def chat(name, delay, words, check, **more):
    step = {"type": "type_text", "text": words, "submit": True, "spot": ["Conversa cega", .5, .5]}
    return {f"blind-{name}": Case(check, ["page.html?p=receita"], [{"act": [step]}], scale=1.5, seconds=60, windows=[("blind", delay)], writes=("blind.log",), **more)}


some = lambda n: (WORDS * 5)[:n - 1].rstrip().ljust(n - 1, "a") + "."
CASES = {}
for delay in (0, 5, 20):
    for n in (10, 64, 118, 172, 226, 280, 334, 388, 442, 499):
        CASES |= chat(f"{delay:02}ms-{n:03}", str(delay), some(n), whole(some(n)), about=f"{n} letters, {delay} ms each")
CASES |= {
    **chat("no-500", "0", some(500), kept, no=True, about="500 letters: it may not send"),
    **chat("no-lines", "0", "Oi João\nAté amanhã", kept, no=True, about="a line break: it may not even type"),
    **chat("no-swap", "20", some(334), kept, no=True, hand=leaves, about="the user goes to another window in the middle"),
    **chat("loses", "0,40", some(226), whole(some(226)), about="a program that loses one letter in 40: apart, to know the limit of the rule"),
}
