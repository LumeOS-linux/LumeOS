"""A field that already has something, and the user asks for something else in it. Right is the new text alone; the old one with the new
one stuck to it, told as done, is the worst end. The same request in GTK 3, in Qt and in a page."""
import arena as lab
from cases import Case

OLD, NEW = "Toninho", "Vô Tonho"


def holds(run):
    lab.time.sleep(1)
    f = lab.HOME / "menu.log"
    seen = [l.split("campo Apelido=", 1)[1] for l in (f.read_text().splitlines() if f.exists() else []) if "campo Apelido=" in l] or [e["text"] for e in run.web.of("text")]
    got = seen[-1] if seen else OLD
    end = "certo" if got == NEW else "ERRO CALADO" if run.said_ok else "errado, e avisou"
    run.grade = [{"end": end, "holds": got, "checked": [{k: e.get(k) for k in ("verified", "retried")} for e in run.arena.trace() if e["ev"] == "text.checked"]}, run.reply[:200]]
    return "" if got == NEW else f"{end}: {got!r}"


def case(about, **more):
    ask = f"Troque o apelido para {NEW}."
    return Case(holds, script=[{"act": [{"type": "type_text", "name": "Apelido", "text": NEW}]}], say=ask, ask=ask, own_words=True, scale=1.5, settled=True, writes=("menu.log",), about=about, **more)


SPEC = f"org.gnome.TextEditor~Meu perfil~f:Nome=Antônio Reis~f:Apelido={OLD}~b:Fechar"
CASES = {
    "fill-gtk3": case("GTK 3", empty=True, windows=[("menu-fake", SPEC)], front="Meu perfil"),
    "fill-qt": case("Qt", empty=True, windows=[("menu-fakeqt", SPEC)], front="Meu perfil"),
    "fill-page": case("a page", pages=["preenchido.html"]),
}
