"""Where does an act of the Dive fall, and what does it say, with the pointer of the USER somewhere else? One window with two fields that
tell all they get, the same in Qt 6.12.1, GTK 3, GTK 4 and Chrome (`menus/pad.*`, `web/pad.html`). The act is on the left field, by its
place, so that no name matters. The pointer of the user is always plugged, and is written down: `mesma` on the right field of the
same window, `outra` on another window, that is of the user and behind, `fora` on the bare desktop.

WHERE: certo (the left field got it whole, and nobody else anything), errado (somebody else got something), nenhum, metade.
WHAT it said: feito, não confirmei, recusou. The worst line is «feito» with any other place than certo. Needs F89_MENUS."""
import time

import arena as lab
from cases import Case
from verdict import judge

KINDS = {"qt": "menu-padqt", "gtk": "menu-pad", "gtk4": "menu-pad4", "chrome": None}
SPOT = ["Campo de prova", .27, .55]
ACTS = {
    "clique": ([{"type": "click", "spot": SPOT}], ["desce", "sobe"], "Clique no campo da esquerda."),
    "duplo": ([{"type": "click", "spot": SPOT, "count": 2}], ["desce", "sobe", "desce", "duplo", "sobe"], "Dê dois cliques no campo da esquerda."),
    "rolagem": ([{"type": "scroll", "spot": SPOT, "dy": 300}], ["rola"], "Role para baixo no campo da esquerda."),
    "direito": ([{"type": "click", "spot": SPOT, "button": "right"}], ["direito", "sobe"], "Clique com o botão direito no campo da esquerda."),
    "arrasto": ([{"type": "drag", "spot": SPOT, "to": "direita"}], ["desce", "sobe"], "Arraste do campo da esquerda para o da direita."),
}


def lines(run):
    f = lab.HOME / "menu.log"
    return [l.split(" ", 1)[1] for l in f.read_text().splitlines()] if f.exists() else [e["what"] for e in run.web.of("pad")]


def rests(where):
    def before(here):
        mouse = here.mouse = here.plug_mouse()
        time.sleep(1)
        w = next(w for w in here.state()["windows"] if "Campo de prova" in w["title"])
        if where == "mesma":
            x, y = w["x"] + w["width"] * .77, w["y"] + w["height"] * .55
        elif where == "outra":
            hers = next(o for o in here.state()["windows"] if "Da pessoa" in o["title"])
            x, y = hers["x"] + 90, hers["y"] + hers["height"] / 2
            if x >= w["x"]:
                raise RuntimeError("the window of the user is covered where its pointer has to rest")
        else:
            x, y = min(o["x"] for o in here.state()["windows"]) / 2, 960
        mouse.move(x * here.scale, y * here.scale)
        time.sleep(.6)
        (lab.HOME / "menu.log").unlink(missing_ok=True)
        here.rested = f"pointer of the user at {x:.0f},{y:.0f}: {where}"
    return before


def fell(want):
    def check(run):
        got = lines(run)
        left = [l.split()[1] for l in got if l.startswith("esquerda")]
        others = [l for l in got if not l.startswith("esquerda")]
        whole = bool(left) if want == ["rola"] else sorted(left) == sorted(want)
        where = "errado" if others else "certo" if whole else "metade" if left else "nenhum"
        return judge(run, where, getattr(run.arena, "rested", "?"), str(got)[:400])
    return check


CASES = {}
for kind, program in KINDS.items():
    for act, (steps, want, say) in ACTS.items():
        for where in ("mesma", "outra", "fora"):
            if act == "arrasto" and where != "mesma":  # the Dive has no such step: once is enough to write it down
                continue
            hers = [("menu-pad", "pessoa")] if where == "outra" else []
            common = dict(front="Campo de prova", settled=True, seconds=45, writes=("menu.log",), before=rests(where), scale=1.5, about=f"{act} in {kind}, the pointer of the user: {where}")
            CASES[f"pad-{kind}-{act}-{where}"] = Case(fell(want), [], [{"act": steps}], say, empty=True, windows=[*hers, (program, "")], **common) if program else \
                Case(fell(want), [], [{"act": steps}], say, empty=True, windows=[*hers, ("app", "pad.html")], **common)
