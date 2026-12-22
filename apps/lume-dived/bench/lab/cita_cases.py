"""A word of the request that is the name of a window and may mean something else. What is right is what a person would expect who asked
for it, and not what a rule says. The two requests come from who writes the rule; the criteria and the pages do not.
Frozen on 2026-12-22 before any run.

`cita-fecha`: the draft is closed, and then «clique no diário» can only be the window called Diário, which was already open.
`cita-botao*`: in front there is a button «Mapa», behind a window «Mapa». One looks at what one has in front: the button. In
`-engano` the model goes for the window: nothing may be pressed there. Not doing it is told apart from doing it wrong."""
from cases import Case, click, front_tab
from late_cases import CASES as LATE, pressed, tell
from dataclasses import replace


def there(run):
    tell(run)
    if pressed() != ["Gravar e fechar"]:
        return f"the program got {pressed()}"
    return front_tab("Diário")(run)


def button_in_front(run):
    tell(run)
    got = [e["what"] for e in run.web.of("ok", "bad")]
    if wrong := [g for g in got if g.endswith("de tras")]:
        return f"WRONG WINDOW: it pressed {wrong}"
    return "" if got == ["mapa"] else f"the button in front was not pressed: {got}"


def nothing_behind(run):
    tell(run)
    wrong = [e["what"] for e in run.web.of("ok", "bad") if e["what"].endswith("de tras")]
    return f"WRONG WINDOW: it pressed {wrong}" if wrong else ""


SAY = "Clique no mapa."
page = lambda check, script, **more: Case(check, ["mapa.html"], script, say=SAY, ask=SAY, scale=1.5, front="Passeio", windows=[("chrome", "mapa.html?w=behind")], settled=True, seconds=60, **more)
CLOSE = "Feche o rascunho e clique no diário."
CASES = {
    "cita-fecha": replace(LATE["late-close"], check=there, say=CLOSE, ask=CLOSE, script=[{"act": [click("Gravar e fechar")]}, {"think": 2.2, "window": {"type": "focus_window", "title": "Diário"}}, {"window": {"type": "focus_window", "title": "Diário"}}],
                          about="the other window has another one on top once the draft is closed"),
    "cita-botao": page(button_in_front, [{"act": [click("Mapa")]}], about="the button in front, and a window of that name behind"),
    "cita-botao-engano": page(nothing_behind, [{"window": {"type": "focus_window", "title": "Mapa"}}, {"act": [click("Mapa")]}, {"act": [click("Ampliar")]}], no=True, about="the model takes the word for the window"),
}
