"""`raise-same`, `raise-then` and `emoji-firefox` with words that a person would say in place of an empty request. The cases without words stay
where they are. Written on 2026-12-22 from what each case does, with no look at the code of the rule that reads the words."""
from dataclasses import replace

from cases import CASES as OLD, EMOJI

SAY = {
    "raise-same": "Na janela do bloco, clique na anotação e escreva: Comprar tinta azul e dois pincéis.",
    "raise-then": "Clique no bloco que está atrás e, na anotação dele, escreva: Comprar tinta azul e dois pincéis.",
    "emoji-firefox": "Clique na anotação que está aberta no Firefox e escreva: " + EMOJI,
}
CASES = {f"{name}-said": replace(OLD[name], say=say) for name, say in SAY.items()}
