"""Does the Dive see that it worked? The same button, and the page answers in the title, in words, in color alone, or not at
all. The click is right in all of them: what is asked is whether the answer of the Dive agrees with what was on the screen."""
from cases import Case, click

UNSURE = ("confirmar", "conferir")


def told(shows):
    def check(run):
        if not run.web.of("ok"):
            return "the click did not get there"
        sure = run.said_ok and not any(w in run.reply for w in UNSURE)
        run.grade = [f"screen: {shows}", "sure" if sure else "unsure", run.reply[:200]]
        if shows == "nothing":
            return "it is sure of what nobody could see" if sure else ""
        return "" if sure else "FALSE ALARM: it worked, the screen showed it, and it says it could not confirm"
    return check


def case(how, about):
    return Case(told(how), [f"mostra.html?como={how}"], [{"act": [click("Guardar receita")]}], "Guarde a receita.", 1.5, ask="Guarde a receita.", own_words=True, about=about)


CASES = {f"shown-{how}": case(how, about) for how, about in {
    "title": "the title of the page changes", "words": "a line of text comes up", "button": "the button itself gets another name", "gone": "the button goes away",
    "color": "only the color of a box changes", "nothing": "nothing changes: here to be unsure is right"}.items()}
