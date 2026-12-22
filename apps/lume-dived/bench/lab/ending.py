#!/usr/bin/env python3
"""ending.py <note...>: what the Dive said when it stopped because the window in front changed, against what the page and the program
saw. Reads the result lines of the bench. It says which of the approved endings (2026-12-22) each one is, and those that are none."""
import glob, json, os, re, sys

START = r"Parei: (você trocou de janela|a janela da frente mudou)\. "
NEXT, CHECK = r"Para continuar, peça só o que falta, na janela certa\.", r"Para continuar, confira na tela e peça só o que falta, na janela certa\."
ENDINGS = {
    "nothing went out": START + r"Para continuar, peça de novo na janela certa\.",
    "text and Enter": START + r"Antes disso, digitei o texto e apertei Enter\. " + NEXT,
    "text and Enter, unsure": START + r"Talvez o texto já tenha ido\. " + CHECK,
    "only the text": START + r"Antes disso, escrevi o texto\. " + NEXT,
    "maybe part of the text": START + r"Antes disso, escrevi o texto, ou só parte dele\. " + CHECK,
    "a click, seen": START + r"A última coisa que fiz foi (?!.*não vi o efeito).+?\. " + NEXT,
    "a click, not seen": START + r"A última coisa que fiz foi .+?, mas não vi o efeito\. " + CHECK,
    "a click, unsure": START + r"Talvez eu já tenha .+?\. " + CHECK,
    "something, unknown": START + r"Talvez parte do pedido já tenha sido feita\. " + CHECK,
    "a window of the browser": r"Parei: apareceu uma janela nova do navegador, talvez a do link em que cliquei\. Se for ela, é só pedir para eu continuar\.",
}
for f in sorted(glob.glob(os.path.expanduser("~/.local/share/lume-fluido/bancada/f89/runs/1222-vm[3-8].jsonl"))):
    for line in open(f):
        r = json.loads(line)
        said = (r.get("reply") or "").strip()
        if r.get("note") in sys.argv[1:] and said.startswith("Parei"):
            print(f"{r['case']:22}", next((k for k, v in ENDINGS.items() if re.fullmatch(v, said)), "NONE OF THEM: " + said), "|", (r.get("grade") or [""])[:2])
