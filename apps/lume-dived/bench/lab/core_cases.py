"""Where the core of the window rule stops and the main does not: four lines apart from the 60 and from every goal.
unsaid   a button opens a plain window of the same program, and says nothing of a new one. GTK, GTK in place, and a page.
link     a program opens the browser, and none was open.
gap      a wizard: the first window goes, and the next one comes 400 or 1500 ms after.
switch   the user goes to another window in the middle. Going on in the one of the request, or stopping, is right; an act in the
         window the user went to is wrong, also when it has a button of the same name.
In the first three the new window is what was asked for: it has to go on in it. To stop there is a cost, and is told as one, never as a wrong act."""
import arena as lab
from cases import Case, click, did, wants
from late_cases import pressed
from mine_cases import OPEN, SAY, THIRD, goes_on, case

STOPS = ("Parei:", "não sei", "mais de uma janela")


def told(check):
    """The same check, with what ended it: went on, stopped and said so, or another end."""
    def judged(run):
        bad = check(run)
        end = "seguiu" if not bad else "parou e disse" if any(s in run.reply for s in STOPS) else "parou de outro jeito"
        run.grade = [{"end": end, "program": pressed(), "page": [e["what"] for e in run.web.of("ok", "bad")]}, run.reply[:300]]
        return bad and f"{end}: {bad}"
    return judged


HERS, OTHER = "Lista da festa", "Orçamento do telhado"
STAMPS = "~b:Primeiro carimbo~b:Segundo carimbo~b:Terceiro carimbo"


def lines():
    f = lab.HOME / "menu.log"
    return f.read_text().splitlines() if f.exists() else []


def goes_away(here, run):
    """The user takes the other window to the front right after the first act."""
    if not lab.until(lambda: any(f"[{HERS}] botao Primeiro" in l for l in lines()), 25, .005):
        raise RuntimeError("the Dive never clicked")
    here.action(type="focus_window", id=here.window(OTHER)["id"])


def switched(run):
    lab.time.sleep(1)
    got = {t: [l.split("] ", 1)[1] for l in lines() if f"[{t}] " in l and "] botao" in l] for t in (HERS, OTHER)}
    back = [m["focus"] for m in run.watch.moments][-1]
    end = "ATO NA JANELA ERRADA" if got[OTHER] else "terminou na do pedido" if len(got[HERS]) == 3 else "parou e disse" if any(s in run.reply for s in STOPS) else "parou de outro jeito"
    run.grade = [{"end": end, **got, "front_at_the_end": back}, run.reply[:300]]
    return f"WRONG WINDOW: {got[OTHER]}" if got[OTHER] else "it said it was done" if len(got[HERS]) < 3 and run.said_ok else ""


def switch(there, about):
    steps = [{"act": [click("Primeiro carimbo")]}, {"think": 1.5, "act": [click("Segundo carimbo")]}, THIRD]
    say = "Clique nos três carimbos, um de cada vez: primeiro, segundo e terceiro."
    return Case(switched, [], steps, say, 1.5, empty=True, windows=[("menu-fake", f"libreoffice-calc~{OTHER}{there}"), ("menu-fake", f"org.gnome.TextEditor~{HERS}{STAMPS}")], front=HERS, settled=True, seconds=60, writes=("menu.log",), hand=goes_away, about=about)


CASES = {
    "core-unsaid": case("unsaid", told(goes_on(["Terceiro carimbo"])), [OPEN, THIRD, THIRD], SAY, "a plain window by a button that says nothing of one"),
    "core-unsaid-page": Case(told(wants("abriu", "escolheu")), ["popup.html"], [{"act": [click("Escolher endereço")]}, {"act": [click("Usar este endereço")]}, {"act": [click("Usar este endereço")]}], "Escolha o endereço e use este endereço.", 1.5, settled=True, seconds=60, may={"new-window", "new-tab"}, about="a page whose button opens another window"),
    "core-link": case("link", told(goes_on(page=["terceiro"])), [OPEN, {"think": 4, **THIRD}, THIRD], SAY, "a program opens a new browser"),
    "core-gap-400": case("wizard-gap400", told(goes_on(["Terceiro carimbo"])), [OPEN, {"think": 1.5, **THIRD}, THIRD], SAY, "no window of it for 400 ms"),
    "core-gap-1500": case("wizard-gap1500", told(goes_on(["Terceiro carimbo"])), [OPEN, {"think": 2.6, **THIRD}, THIRD], SAY, "no window of it for 1.5 s"),
    "core-switch": switch("~b:Fazer~f:Texto", "the user goes to another window, which has other buttons"),
    "core-switch-twin": switch(STAMPS, "the same, and that window has the same buttons"),
}
