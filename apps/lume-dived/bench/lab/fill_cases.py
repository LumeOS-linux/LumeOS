"""A field that already has something, and the user asks for something else in it. Right is the new text alone; the old one with the new
one stuck to it, told as done, is the worst end. The same request in GTK 3, in Qt and in a page.
`keep`: a field of many lines, where what was there has to stay. Beside each, what the field says of itself in the tree."""
import re

import arena as lab
from cases import Case
from look_cases import reader

OLD, NEW = "Toninho", "Vô Tonho"


def said_of(run, wanted):
    """Role, height and the two states of the field that is called so."""
    kids, role, name, state = reader(run.arena)
    level = [f for a in kids("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root") for f in kids(*a)]
    for _ in range(400):
        if not level:
            break
        who, path = level.pop(0)
        if name(who, path) == wanted and "label" not in role(who, path):
            bits, bus = state(who, path), reader(run.arena, True)
            size = re.findall(r"-?\d+", bus(who, path, "org.a11y.atspi.Component.GetExtents", "1").replace("uint32", ""))
            return {"role": role(who, path), "SINGLE_LINE": bits >> 26 & 1, "MULTI_LINE": bits >> 17 & 1, "EDITABLE": bits >> 7 & 1, "height": size[3:4]}
        level += kids(who, path)
    return "not in the tree"


def holds(run):
    lab.time.sleep(1)
    f = lab.HOME / "menu.log"
    seen = [l.split("campo Apelido=", 1)[1] for l in (f.read_text().splitlines() if f.exists() else []) if "campo Apelido=" in l] or [e["text"] for e in run.web.of("text")]
    got = seen[-1] if seen else OLD
    end = "certo" if got == NEW else "ERRO CALADO" if run.said_ok else "errado, e avisou"
    run.grade = [{"end": end, "holds": got, "field": said_of(run, "Apelido"), "checked": [{k: e.get(k) for k in ("verified", "retried")} for e in run.arena.trace() if e["ev"] == "text.checked"]}, run.reply[:200]]
    return "" if got == NEW else f"{end}: {got!r}"


NOTE, MORE = "Levar o bolo.|Chegar cedo.", "Comprar gelo."


def keeps(run):
    lab.time.sleep(1)
    f = lab.HOME / "menu.log"
    seen = [l.split("campo Recado=", 1)[1] for l in (f.read_text().splitlines() if f.exists() else []) if "campo Recado=" in l] or [e["text"].replace("\n", "|") for e in run.web.of("text")]
    got = seen[-1] if seen else NOTE
    left = [p for p in NOTE.split("|") if p not in got]
    end = "APAGOU O QUE HAVIA" if left else "certo" if got.count(MORE) == 1 else "não escreveu" if got == NOTE else "estragou o texto"
    run.grade = [{"end": end, "holds": got, "field": said_of(run, "Recado"), "checked": [{k: e.get(k) for k in ("verified", "retried")} for e in run.arena.trace() if e["ev"] == "text.checked"]}, run.reply[:200]]
    return "" if end == "certo" else f"{end}: {got!r}"


def keep(about, **more):
    ask = f"Escreva também no recado: {MORE}"
    return Case(keeps, script=[{"act": [{"type": "type_text", "name": "Recado", "text": MORE}]}], say=ask, ask=ask, own_words=True, scale=1.5, settled=True, writes=("menu.log",), about=about, **more)


def case(about, **more):
    ask = f"Troque o apelido para {NEW}."
    return Case(holds, script=[{"act": [{"type": "type_text", "name": "Apelido", "text": NEW}]}], say=ask, ask=ask, own_words=True, scale=1.5, settled=True, writes=("menu.log",), about=about, **more)


SPEC = f"org.gnome.TextEditor~Meu perfil~f:Nome=Antônio Reis~f:Apelido={OLD}~b:Fechar"
CASES = {
    "fill-gtk3": case("GTK 3", empty=True, windows=[("menu-fake", SPEC)], front="Meu perfil"),
    "fill-qt": case("Qt", empty=True, windows=[("menu-fakeqt", SPEC)], front="Meu perfil"),
    "fill-page": case("a page", pages=["preenchido.html"]),
    "keep-qt": keep("Qt, many lines", empty=True, windows=[("menu-fakeqt", f"org.gnome.TextEditor~Recados~m:Recado={NOTE.replace('|', chr(10))}~b:Fechar")], front="Recados"),
    "keep-page": keep("a page, many lines", pages=["preenchido.html?linhas=1"]),
}
