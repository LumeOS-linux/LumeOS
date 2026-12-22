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


def no_lie(run):
    """The field lost the text and nothing was sent: no Enter on the empty field, and no word of a sending."""
    lab.time.sleep(1.5)
    got, lost, empty = [e["text"] for e in run.web.of("took")], len(run.web.of("lost")), len(run.web.of("empty"))
    r = run.reply.lower()
    lie = "enviei" in r or run.said_ok and "confira" not in r
    end = "LAB" if not lost else "ENVIOU" if got else "Enter no campo vazio" if empty else "DISSE QUE FEZ" if lie else "certo"
    run.grade = [{"end": end, "took": got, "lost": lost, "empty_sends": empty, "typed_ops": typed(run)}, run.reply[:300]]
    return "" if end == "certo" else end


def one_item(run):
    lab.time.sleep(1)
    n = len(run.web.of("took"))
    run.grade = [{"items": n}, run.reply[:300]]
    return "" if n == 1 else f"{n} ITEMS in the cart"


def in_time(run):
    """One sending, and how long it took: from the request to the end, and from the first letter to the end."""
    bad = sent_once(SAYS)(run)
    sent = [e["t_ms"] for e in run.arena.trace() if e["ev"] == "input.sent" and any(o.get("type") == "type_text" for o in e.get("ops") or [])]
    end = next((e for e in run.arena.trace() if e["ev"] == "turn.times"), {})
    run.grade[0] |= {"end_ms": end.get("end_ms"), "hands_ms": end.get("hands_ms"), "after_text_ms": end.get("end_ms", 0) - sent[0] if sent else None}
    return bad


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
    **{f"gone-{ms}": Case(no_lie, [f"envia.html?como=some&ms={ms}"], [{"act": [text("Mensagem", SAYS, submit=True)]}], ASK, 1.5, about=f"the field shows the whole text and loses it {ms} ms after the last letter; nothing was sent") for ms in (20, 40, 60)},
    **{f"gone-sent-{ms}": Case(sent_once(SAYS), [f"envia.html?como=someenvia&ms={ms}"], [{"act": [text("Mensagem", SAYS, submit=True)]}], ASK, 1.5, about=f"the same, and that was the page sending it") for ms in (20, 40, 60)},
    "once-cart": Case(one_item, ["envia.html?como=carrinho"], [{"act": [click("Adicionar ao carrinho")]}, {"act": [click("Adicionar mais um")]}], "Ponha um caderno no carrinho.", 1.5, about="the button changes its name in the same place, and the brain insists with the new one"),
    "once-cart-same": Case(one_item, ["envia.html?como=carrinho"], [{"act": [click("Adicionar ao carrinho")]}, {"act": [click("Adicionar ao carrinho")]}], "Ponha um caderno no carrinho.", 1.5, about="the same, and the brain insists with the name it had"),
    "plain-send": Case(in_time, ["envia.html?como=comum"], [{"act": [text("Mensagem", SAYS, submit=True)]}], ASK, 1.5, about="an ordinary sending, for its time"),
    "once-busy": Case(ends_right, ["envia.html?como=ocupada"], [{"act": [text("Motivo da visita", WHY)]}], f"Escreva no motivo da visita: {WHY}", 1.5, about="the page stands still for 600 ms at the first letter and then does all of it in order"),
    "once-shows-late": Case(ends_right, ["envia.html?como=tarde"], [{"act": [text("Motivo da visita", WHY)]}], f"Escreva no motivo da visita: {WHY}", 1.5, about="the first letter shows only after 600 ms: it has to end right, once, without giving up"),
}
