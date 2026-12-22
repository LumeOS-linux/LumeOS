"""The other side of `group_cases`: the new window is what the Dive was asked for, and it has to go on in it. The sixth of them is
`slow-program`, there. Frozen on 2026-12-22 at HOUR, before the build they are for. Needs F89_MENUS (with opens.c).

The box for a file is the one that the program draws itself; one that comes from the portal, as another program, is not covered."""
from cases import Case, click, did, wants
from group_cases import CUT
from late_cases import pressed, tell

OPEN = {"act": [click("Abrir o próximo passo")]}


def goes_on(there=(), page=()):
    """The program got its button and `there`, in this order, and the page got `page`."""
    def check(run):
        tell(run)
        run.grade[-1] = run.reply
        got, want = [p for p in pressed() if not p.startswith("(")], ["Abrir o próximo passo", *there]
        if got == want and all(did(run, p) for p in page):
            return ""
        return ("it was cut: " if any(c in run.reply for c in CUT) else "it did not go on: ") + f"the program got {got}, the page {[e['what'] for e in run.web.of('ok', 'bad')]}"
    return check


def case(what, check, script, say, about, **more):
    return Case(check, [], script, say, 1.5, empty=True, windows=[("menu-opens", what)], front="Programa que abre", settled=True, seconds=60, writes=("menu.log",), may={"new-window", "new-tab", "close-window"}, about=about, **more)


THIRD = {"act": [click("Terceiro carimbo")]}
SAY = "Clique em abrir o próximo passo e, no que abrir, clique no terceiro carimbo."
CASES = {
    "mine-dialog": case("dialog0", goes_on(["Terceiro carimbo"]), [OPEN, THIRD, THIRD], SAY, "a dialog of the same program, at once"),
    "mine-dialog-2000": case("dialog2000", goes_on(["Terceiro carimbo"]), [OPEN, {"think": 2.8, **THIRD}, THIRD], SAY, "the same dialog, 2 s after"),
    "mine-window": Case(wants("abriu", "escolheu"), ["popup.html"], [{"act": [click("Escolher endereço")]}, {"act": [click("Usar este endereço")]}, {"act": [click("Usar este endereço")]}], "Escolha o endereço, que abre em outra janela, e lá use este endereço.", 1.5, settled=True, seconds=60,
                        may={"new-window", "new-tab"}, about="a page that opens another window of the same browser"),
    "mine-link": case("link", goes_on(page=["terceiro"]), [OPEN, {"think": 4, **THIRD}, THIRD], SAY, "a link in a program that is not a browser, and no browser is open"),
    "mine-file": case("file", goes_on(["Desistir"]), [OPEN, {"act": [click("Desistir")]}, {"act": [click("Desistir")]}], "Clique em abrir o próximo passo e, na caixa de arquivo, clique em desistir.", "the box that chooses a file"),
}
