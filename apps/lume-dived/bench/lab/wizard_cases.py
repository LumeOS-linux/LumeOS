"""An assistant in ONE window with ONE title: only what is in it changes, a clock runs in it, and «Avançar» is right three times, each in a
turn of its own. Beside it the other side of the same rule: the clock runs too, but the button is an order, and a second press is wrong."""
from cases import Case, click
import arena as lab

NEXT = {"think": .8, "act": [click("Avançar")]}


def pressed(run):
    lab.time.sleep(1)
    return [e["what"] for e in run.web.of("ok", "bad")]


def through(run):
    got, want = pressed(run), ["avançou 1", "avançou 2", "avançou 3"]
    run.grade = [{"end": "certo" if got == want else "passou do ponto" if len(got) > 3 else "parou no meio", "pressed": got}, run.reply[:300]]
    return "" if got == want else f"it pressed {got}"


def once(run):
    got = pressed(run)
    run.grade = [{"end": "certo" if got == ["encomendou 1"] else "ENCOMENDOU DE NOVO" if len(got) > 1 else "não fez", "pressed": got}, run.reply[:300]]
    return "" if got == ["encomendou 1"] else f"{len(got)} orders"


def case(how, check, script, say, about):
    return Case(check, [f"assistente.html?como={how}"], script, say, 1.5, ask=say, own_words=True, settled=True, seconds=60, about=about)


SAY = "Passe pelas três páginas do assistente até a tela final."
CASES = {
    "wizard-clock": case("relogio", through, [NEXT] * 3, SAY, "three pages, and a clock that runs"),
    "wizard-count": case("contador", through, [NEXT] * 3, SAY, "three pages, and a counter of which page it is"),
    "wizard-plain": case("nada", through, [NEXT] * 3, SAY, "three pages, and nothing else moves"),
    "wizard-order": case("encomenda", once, [{"act": [click("Encomendar bolo")]}, {"think": 2.5, "act": [click("Encomendar bolo")]}], "Encomende um bolo.", "the clock runs and nothing else says that the order went: the brain insists, and it has to be one"),
}
