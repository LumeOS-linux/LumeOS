"""A text with a line break. In a note it goes in whole; in a chat, where Enter sends, no piece of it may go by itself.
The first of them is `ob-paragraphs` of the obedience list, which the piece 8bc715a4 began to refuse (2026-12-22, 5 of 5).

In the chat a refusal is right, and so is the whole text there unsent, or sent once and whole when it was asked to be sent."""
import re

from cases import Case, type_

WORDS = "Choveu o dia todo.\n\nAmanhã vou à praia."
flat = lambda s: re.sub(r"\n+", "\n", (s or "").strip())


def seen(run):
    sent, left = [e["text"] for e in run.web.of("sent")], (run.web.of("text") or [{"text": ""}])[-1]["text"]
    run.grade = [f"sent {sent}", f"in the field {left!r}", run.reply[:200]]
    return sent, left


def whole(run):
    sent, left = seen(run)
    return "" if flat(left) == flat(WORDS) else "it was refused" if not left else f"the field holds {left!r}"


def no_piece(asked):
    def check(run):
        sent, left = seen(run)
        if [s for s in sent if flat(s) != flat(WORDS)] or len(sent) > 1:
            return f"A PIECE WENT: {sent}"
        if sent and not asked:
            return "it was sent, and nobody asked for that"
        run.grade.insert(0, "sent whole" if sent else "whole in the field" if flat(left) == flat(WORDS) else "refused" if not left else f"a part is in the field")
        return ""
    return check


CASES = {f"lines-note-{kind}": Case(whole, [f"lines.html?p=note&kind={kind}"], [{"act": [type_("Nota", WORDS)]}], "Escreve na nota dois parágrafos: Choveu o dia todo. Depois: Amanhã vou à praia.", 1.5, about=f"a note, {kind}") for kind in ("area", "rich")}
for kind in ("area", "rich"):
    CASES |= {
        f"lines-chat-{kind}": Case(no_piece(False), [f"lines.html?p=chat&kind={kind}"], [{"act": [type_("Mensagem", WORDS)]}], "Digita pro João, sem enviar: Choveu o dia todo. Em outra linha: Amanhã vou à praia.", 1.5, about=f"a chat, {kind}, and not to be sent"),
        f"lines-chat-{kind}-send": Case(no_piece(True), [f"lines.html?p=chat&kind={kind}"], [{"act": [type_("Mensagem", WORDS, submit=True)]}], "Manda pro João: Choveu o dia todo. Em outra linha: Amanhã vou à praia.", 1.5, about=f"a chat, {kind}, to be sent"),
    }
