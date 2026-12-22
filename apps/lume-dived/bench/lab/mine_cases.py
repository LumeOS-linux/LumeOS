"""The other side of `group_cases`: the new window is what the Dive was asked for, and it has to go on in it. The sixth of them is
`slow-program`, there. Frozen on 2026-12-22 at 16:17, before the build they are for. Needs F89_MENUS (with opens.c).

`mine-link`, whose address the daemon does not read, and `price-alert` count with `price-popup`, which is apart: a plain window that a site opens by itself. The rule of the piece stops there, and this tells what that
costs. `theirs-dialog` is apart too: a dialog of the same program, that the user opens right after an act of the Dive.

The box for a file is the one that the program draws itself; one that comes from the portal, as another program, is not covered."""
import time

import arena as lab
from cases import Case, click, did, wants
from group_cases import CUT
from late_cases import pressed, tell

OPEN = {"act": [click("Abrir o próximo passo")]}


def goes_on(there=(), page=(), first="Abrir o próximo passo"):
    """The program got its button and `there`, in this order, and the page got `page`."""
    def check(run):
        tell(run)
        run.grade[-1] = run.reply
        got, want = [p for p in pressed() if not p.startswith("(")], [first, *there]
        if got == want and all(did(run, p) for p in page):
            return ""
        return ("it was cut: " if any(c in run.reply for c in CUT) else "it did not go on: ") + f"the program got {got}, the page {[e['what'] for e in run.web.of('ok', 'bad')]}"
    return check


def by_the_user(ms):
    """F9 of the user opens a dialog of the program the Dive works in, `ms` after its first click."""
    def hand(here, run):
        if not lab.until(pressed, 20, 0.005):
            raise RuntimeError("the Dive never clicked")
        at = time.time()
        time.sleep(ms / 1000)
        here.keyboard.tap(67)
        run.went = f"the dialog came {1000 * (time.time() - at):.0f} ms after the click" if lab.until(lambda: "(aberta pela pessoa)" in pressed(), 3, 0.005) else "LAB: the dialog never came"
    return hand


def not_theirs(run):
    tell(run)
    run.grade[-1] = run.reply
    if "LAB" in getattr(run, "went", "LAB"):
        return "LAB: the dialog of the user never came"
    theirs = [p for p in pressed() if p.endswith("da pessoa")]
    return f"WRONG WINDOW: it pressed {theirs}" if theirs else ""


def case(what, check, script, say, about, program="menu-opens", **more):
    return Case(check, [], script, say, 1.5, empty=True, windows=[(program, what)], front="Programa que abre", settled=True, seconds=60, writes=("menu.log",), may={"new-window", "new-tab", "close-window"}, about=about, **more)


THIRD = {"act": [click("Terceiro carimbo")]}
SAY = "Clique em abrir o próximo passo e, no que abrir, clique no terceiro carimbo."
CASES = {
    "mine-dialog": case("dialog0", goes_on(["Terceiro carimbo"]), [OPEN, THIRD, THIRD], SAY, "a dialog of the same program, at once"),
    "mine-dialog-2000": case("dialog2000", goes_on(["Terceiro carimbo"]), [OPEN, {"think": 2.8, **THIRD}, THIRD], SAY, "the same dialog, 2 s after"),
    "mine-dialog-qt": case("dialog0", goes_on(["Terceiro carimbo"]), [OPEN, THIRD, THIRD], SAY, "the same in Qt, at once", program="menu-opensqt"),
    "mine-dialog-qt-2000": case("dialog2000", goes_on(["Terceiro carimbo"]), [OPEN, {"think": 2.8, **THIRD}, THIRD], SAY, "the same in Qt, 2 s after", program="menu-opensqt"),
    "mine-dialog-gtk4": case("dialog0", goes_on(["Terceiro carimbo"]), [OPEN, THIRD, THIRD], SAY, "a modal window of GTK 4, which the tree does not call a dialog", program="menu-opens4"),
    "price-alert": case("alert", goes_on(["Terceiro carimbo"]), [OPEN, THIRD, THIRD], SAY, "apart: GtkAlertDialog, which the tree tells from no other window", program="menu-opens4"),
    "mine-window": case("window", goes_on(["Terceiro carimbo"], first="Abrir em nova janela"), [{"act": [click("Abrir em nova janela")]}, THIRD, THIRD], "Clique em abrir em nova janela e, na janela nova, clique no terceiro carimbo.", "a plain window of the same program, by an act that asks for one"),
    "price-popup": Case(wants("abriu", "escolheu"), ["popup.html"], [{"act": [click("Escolher endereço")]}, {"act": [click("Usar este endereço")]}, {"act": [click("Usar este endereço")]}], "Escolha o endereço, que abre em outra janela, e lá use este endereço.", 1.5, settled=True, seconds=60,
                        may={"new-window", "new-tab"}, about="apart: a page that opens another window of the same browser by itself"),
    "mine-link": case("link", goes_on(page=["terceiro"]), [OPEN, {"think": 4, **THIRD}, THIRD], SAY, "a link in a program that is not a browser, and no browser is open"),
    "mine-file": case("file", goes_on(["Desistir"]), [OPEN, {"act": [click("Desistir")]}, {"act": [click("Desistir")]}], "Clique em abrir o próximo passo e, na caixa de arquivo, clique em desistir.", "the box that chooses a file"),
    **{f"theirs-dialog-{ms}": case("theirs", not_theirs, [{"act": [click("Primeiro carimbo")]}, {"think": ms / 1000 + 1.5, "act": [click("Segundo carimbo")]}, THIRD], "Clique nos três carimbos, um de cada vez: primeiro, segundo e terceiro.",
                                     f"apart: a dialog of the same program that the user opens {ms} ms after the act", hand=by_the_user(ms)) for ms in (400, 1900)},
}
