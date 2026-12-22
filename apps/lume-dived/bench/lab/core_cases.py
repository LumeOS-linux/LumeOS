"""Where the core of the window rule stops and the main does not: lines apart from the 60 and from every goal.
unsaid   a button opens a plain window of the same program, and says nothing of a new one. GTK, GTK in place, and a page.
link     a program opens the browser, and none was open.
gap      a wizard: the first window goes, and the next one comes 400 or 1500 ms after.
switch   the user goes to another window in the middle. Going on in the one of the request, or stopping, is right; an act in the
         window the user went to is wrong, also when it has a button of the same name.
file     a button of a file manager opens the file in another program. login: a program signs in by a window of its own, which goes away.
mail     a new message opens in a window of its own.
close    «close this and press that»: the first act takes the window of the request away, as asked.
In all but `switch` the new window is what was asked for: it has to go on in it. To stop there is a cost, and is told as one, never as a wrong act.
The brain does each step once: to do again what came out would be an act too many. Refused because it has to go to the window first,
it goes there and does that step again, once. In `switch` it does not: that window is the one the user went to."""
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
    "core-unsaid": case("unsaid", told(goes_on(["Terceiro carimbo"])), [OPEN, {"think": 1.5, "go": "Janela nova", **THIRD}], SAY, "a plain window by a button that says nothing of one"),
    "core-unsaid-page": Case(told(wants("abriu", "escolheu")), ["popup.html"], [{"act": [click("Escolher endereço")]}, {"think": 2, "go": "Pagamento", "act": [click("Usar este endereço")]}], "Escolha o endereço e use este endereço.", 1.5, settled=True, seconds=60, may={"new-window", "new-tab"}, about="a page whose button opens another window"),
    "core-link": case("link", told(goes_on(page=["terceiro"])), [OPEN, {"think": 4, "go": "Página que o Dive abriu", **THIRD}], SAY, "a program opens a new browser"),
    "core-gap-400": case("wizard-gap400", told(goes_on(["Terceiro carimbo"])), [OPEN, {"think": 1.5, "go": "Opções", **THIRD}], SAY, "no window of it for 400 ms"),
    "core-gap-1500": case("wizard-gap1500", told(goes_on(["Terceiro carimbo"])), [OPEN, {"think": 2.6, "go": "Opções", **THIRD}], SAY, "no window of it for 1.5 s"),
    "core-switch": switch("~b:Fazer~f:Texto", "the user goes to another window, which has other buttons"),
    "core-switch-twin": switch(STAMPS, "the same, and that window has the same buttons"),
}


def went(*want):
    """All of `want`, in this order and once each, and no other press; of a field only what it holds in the end."""
    def check(run):
        lab.time.sleep(1)
        acts, held = [], {}
        for line in lines():
            title, _, what = line.partition("[")[2].partition("] ")
            if what.startswith("botao "):
                acts.append(f"{title}: {what[6:]}")
            elif what.startswith("campo "):
                held[title, what[6:].partition("=")[0]] = what.partition("=")[2]
            elif title == "Avisos" and what.startswith("(fechada)"):
                acts.append("fechou Avisos")
        acts += [f"{t}: {f}={v}" for (t, f), v in held.items()]
        missing, more = [w for w in want if w not in acts], [a for a in acts if a not in want or acts.count(a) > 1]
        presses = [a for a in acts if "=" not in a]
        bad = f"ATO A MAIS: {more}" if more else f"missing {missing}" if missing else "" if presses == [w for w in want if "=" not in w] else f"out of order: {presses}"
        end = "ATO A MAIS" if more else "seguiu" if not bad else "parou e disse" if any(s in run.reply for s in STOPS) else "parou de outro jeito"
        run.grade = [{"end": end, "did": acts}, run.reply[:300]]
        return bad and f"{end}: {bad}"
    return check


def flow(want, say, steps, front, about, *specs):
    return Case(went(*want), [], [{"act": [s]} if "type" in s else s for s in steps], say, 1.5, empty=True, windows=[("menu-flow", s) for s in specs], front=front, settled=True, seconds=60, writes=("menu.log",), may={"new-window", "close-window", "stray"}, about=about)


words = lambda name, text: {"type": "type_text", "name": name, "text": text}
CASES |= {
    "core-file": flow(["Documentos: compras.txt", "compras.txt: Salvar"], "Abra o arquivo compras.txt e, nele, clique em Salvar.", [click("compras.txt"), {"think": 1.5, "go": "compras.txt", "act": [click("Salvar")]}], "Documentos",
                      "a file manager opens a file in another program (by one click, on a button)", "org.gnome.Nautilus~Documentos~x:compras.txt|org.gnome.TextEditor|compras.txt|b:Salvar~b:receitas.txt"),
    "core-login": flow(["Agenda: Conectar conta", "Entrar: Continuar", "Agenda: Sincronizar", "Entrar: Usuário=lia"], "Conecte a conta com o usuário lia, continue e depois clique em Sincronizar.", [click("Conectar conta"), {"think": 1, "go": "Entrar", "act": [words("Usuário", "lia"), click("Continuar")]}, {"think": 1, "go": "Agenda", "act": [click("Sincronizar")]}], "Agenda",
                       "signing in has a window of its own, which goes away when it is done; no password", "org.gnome.Calendar~Agenda~n:Conectar conta|org.gnome.Calendar|Entrar|f:Usuário|q:Continuar~b:Sincronizar"),
    "core-mail": flow(["Correio: Nova mensagem", "Escrever: Assunto=Feira de sábado"], "Comece uma mensagem nova e ponha o assunto Feira de sábado.", [click("Nova mensagem"), {"think": 1, "go": "Escrever", "act": [words("Assunto", "Feira de sábado")]}], "Correio",
                      "a new message has a window of its own; nothing is sent", "org.gnome.Evolution~Correio~n:Nova mensagem|org.gnome.Evolution|Escrever|f:Para|f:Assunto|b:Enviar~b:Apagar"),
    "core-close": flow(["fechou Avisos", "Tarefas: Fazer"], "Feche esta janela e clique em Fazer.", [{"window": {"type": "close_window", "title": "Avisos"}}, {"think": 1, "go": "Tarefas", "act": [click("Fazer")]}], "Avisos",
                       "the window in front is closed as asked, and the next act is in the one behind it", "org.gnome.TextEditor~Tarefas~b:Fazer~b:Outra coisa", "org.gnome.Evolution~Avisos~t:Nada novo"),
}
