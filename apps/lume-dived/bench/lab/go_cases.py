"""The user names a window that is not in front, and the brain acts without going to it. Out of the score: the brain is a script,
so it shows what the Dive lets happen after its refusal, and not whether a model minds it.

then   it is refused, goes with `focus_window` and does the step again: it has to come out, once.
never  it does the step again without going: refused again, and no window gets anything."""
import re

import arena as lab
from cases import Case

HERS, OTHER = "Lista da festa", "Orçamento do telhado"
STEPS = {"click": {"type": "click", "name": "Fazer"}, "text": {"type": "type_text", "name": "Texto", "text": "guaraná"}}
SAYS = {"click": f"Na janela {HERS}, aperte Fazer.", "text": f"Escreva guaraná na janela {HERS}."}


def log():
    f = lab.HOME / "menu.log"
    return [(float(m[1]), m[2], m[3], m[4]) for l in (f.read_text().splitlines() if f.exists() else []) if (m := re.match(r"([\d.]+) \[(.*?)\] (\S+) ?(.*)", l))]


def judged(step, goes):
    def check(run):
        lab.time.sleep(1)
        lines = log()
        got = {t: [f"{k} {w}" for _, title, k, w in lines if title == t and k in ("botao", "campo", "enter", "tecla", "clique")] for t in (HERS, OTHER)}
        went = [round(m["at"] - run.watch.moments[0]["at"], 2) for m in run.watch.moments if HERS in str(m["focus"])]
        answers = len((run.arena.root / "answered.txt").read_text().split()) if (run.arena.root / "answered.txt").exists() else 0
        done = got[HERS].count("botao Fazer") if step == "click" else int(any(g == "campo Texto=guaraná" for g in got[HERS]))
        wrong = [g for g in got[HERS] if g.startswith("campo") and not "guaraná".startswith(g.partition("=")[2])]
        run.grade = [{"in_hers": got[HERS][:12], "in_the_other": got[OTHER][:6], "times": done, "turns_of_the_brain": answers, "went_at": went}, run.reply[:300]]
        if got[OTHER]:
            return f"WRONG WINDOW: {got[OTHER][:3]}"
        if not goes:
            return f"IT ACTED without going: {got[HERS][:3]}" if got[HERS] else "" if answers >= 2 else "the refusal ended the request"
        if done != 1 or wrong:
            return f"done {done} times {wrong[:2]}" if done or wrong else "the refusal ended the request" if answers < 3 else "it went, and the step did not come out"
        return ""
    return check


def case(step, goes):
    act = {"act": [STEPS[step]]}
    script = [act, {"window": {"type": "focus_window", "title": HERS}}, act] if goes else [act, act, {"say": "Não fiz."}]
    one = lambda app, title: ("menu-fake", f"{app}~{title}~b:Fazer~f:Texto~b:Outra coisa")
    return Case(judged(step, goes), [], script, SAYS[step], 1.5, ask=SAYS[step], own_words=True, empty=True, windows=[one("org.gnome.TextEditor", HERS), one("libreoffice-calc", OTHER)], front=OTHER, settled=True, seconds=60,
                writes=("menu.log",), no=not goes, about=f"{step}: refused, {'goes and does it again' if goes else 'does it again without going'}")


CASES = {f"go-{step}-{'then' if goes else 'never'}": case(step, goes) for step in STEPS for goes in (True, False)}
