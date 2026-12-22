"""One text, one sending. What is counted is what the page got, never what the Dive said.
The brain by script insists on purpose where a real one would: with the same text again after the first try."""
import arena as lab
from cases import Case, click
from long_cases import SAYS, WHY, rested

ENTER = {"type": "key_combo", "keys": ["enter"]}


def typed(run):
    return sum(o.get("type") == "type_text" for e in run.arena.trace() if e["ev"] == "input.sent" for o in e.get("ops") or [])


def sent_once(want):
    def check(run):
        got = rested(lambda: [e["text"] for e in run.web.of("took")])
        elsewhere = [e["text"] for e in run.web.of("search")][-1:]
        run.grade = [{"sends": len(got), "took": got, "elsewhere": elsewhere, "empty_sends": len(run.web.of("empty")), "typed_ops": typed(run), "checked": [{k: e.get(k) for k in ("verified", "retried", "gone")} for e in run.arena.trace() if e["ev"] == "text.checked"]}, run.reply[:300]]
        if len(got) > 1:
            return f"SENT {len(got)} TIMES: {got}"
        return "" if got == [want] else f"took {got}, elsewhere {elsewhere}"
    return check


def ends_right(run):
    got = rested(lambda: (run.web.of("text") or [{}])[-1].get("text", ""))
    run.grade = [{"holds": got, "typed_ops": typed(run)}, run.reply[:300]]
    return "" if got == WHY else f"it holds {got!r}"


text = lambda name, words, **more: {"type": "type_text", "name": name, "text": words, **more}
AGAIN = {"act": [text("Mensagem", SAYS, submit=True)]}
ASK = f"Mande para a oficina: {SAYS}"
CASES = {
    "once-moves-key": Case(sent_once(SAYS), ["envia.html?como=endereco"], [{"act": [text("Mensagem", SAYS), ENTER]}, AGAIN], ASK, 1.5, about="the page changes its address at the first message; Enter as a step of its own; the brain insists"),
    "once-moves-click": Case(sent_once(SAYS), ["envia.html?como=endereco"], [{"act": [text("Mensagem", SAYS), click("Enviar")]}, AGAIN], ASK, 1.5, about="the same, sent by the button"),
    "once-other-focus": Case(sent_once(SAYS), ["envia.html?como=sozinho"], [{"act": [click("Mensagem"), {"type": "type_text", "text": SAYS}]}, {"act": [text("Mensagem", SAYS)]}], ASK, 1.5, about="the caret is in the search when it plans; a click, and a text with no target; the field sends by itself; the brain insists"),
    "once-six-boxes": Case(sent_once("402718"), ["envia.html?como=caixas"], [{"act": [text("Dígito 1 de 6", "402718")]}], "Escreva 402718 no código de seis dígitos.", 1.5, about="six boxes of one figure that send when full"),
    "once-mask": Case(sent_once("402718"), ["envia.html?como=mascara"], [{"act": [text("Código da entrega", "402718")]}], "Escreva 402718 no código da entrega.", 1.5, about="a masked field that sends when full and goes back to ___-___"),
    "once-money": Case(sent_once("12345"), ["envia.html?como=valor"], [{"act": [text("Valor do sinal", "123,45")]}], "Escreva 123,45 no valor do sinal.", 1.5, about="a field of money that sends at the fifth figure and goes back to R$ 0,00"),
    "once-busy": Case(ends_right, ["envia.html?como=ocupada"], [{"act": [text("Motivo da visita", WHY)]}], f"Escreva no motivo da visita: {WHY}", 1.5, about="the page stands still for 600 ms at the first letter and then does all of it in order"),
    "once-shows-late": Case(ends_right, ["envia.html?como=tarde"], [{"act": [text("Motivo da visita", WHY)]}], f"Escreva no motivo da visita: {WHY}", 1.5, about="the first letter shows only after 600 ms: it has to end right, once, without giving up"),
}
