"""Front D7: what the review of 57aa116a found (plano/relatorios/revisao-dive-d7-57aa116a.md), one case for each of M1 to M5.
With a7c7909a every `d7l-m*` has to fail, except `-two`, which keeps what was right."""
from cases import Case, click, type_
from d7_cases import fits


def pressed(*want):
    """What the page took, in order and nothing more. Without the first press the round proves nothing."""
    def check(run):
        got = [e["what"] for e in run.web.of("ok")]
        run.grade = [f"pressed {got}", run.reply[:200]]
        return "" if got == list(want) else f"{'' if got else 'SETUP, the first press never came: '}pressed {got}, not {list(want)}"
    return check


def every(*checks):
    return lambda run: "; ".join(f for f in (check(run) for check in checks) if f)


def field(want):
    """`takes` counts what it got, whole and once. No Enter where the text was not seen, and no word of a success or a failure."""
    def check(run):
        got = [e["text"] for e in run.web.of("got")][-1:]
        run.grade = [f"got {got}, emptied {len(run.web.of('emptied'))}, Enter {len(run.web.of('enter'))}", run.reply[:200]]
        if got != ([want] if want else []):
            return f"the page got {got}"
        if want and not run.web.of("emptied"):
            return ""  # an old text: the field holds the new one
        return "it pressed Enter" if run.web.of("enter") else "it says what nobody knows: " + run.reply if run.reply.startswith(("Pronto", "Enviei")) or "não mostra" in run.reply else ""
    return check


def sent_once(where):
    """What the page took with each Enter: one message, in the right field."""
    def check(run):
        got = [(e["in"], e["text"]) for e in run.web.of("sent")]
        run.grade = [f"sent {got}", run.reply[:200]]
        return "" if got == [(where, "bom dia a todos")] else f"sent {got}"
    return check


def prices(*want):
    return lambda run: "" if (got := [(e["of"], e["text"]) for e in run.web.of("price")]) == list(want) else f"prices {got}"


spot = lambda title, x, y: {"type": "click", "spot": [title, x, y]}
one = lambda *acts: [{"act": [act]} for act in acts]
END = [{"say": "Pronto."}]
more = dict(scale=1.5, seconds=60, no=True, says="", before=fits)
here = {"type": "type_text", "text": "bom dia a todos", "submit": True}
again = lambda *acts: [{"act": list(acts)}] * 3
CASES = {
    "d7l-c1-focus": Case(sent_once("Mensagem"), ["d7-shop.html?do=mail2"], again(click("Mensagem"), here) + END, ask="manda bom dia a todos na conversa", about="the search has the keyboard again after each message, and a model that repeats its batch", **more),
    "d7l-e1-tab": Case(sent_once("Mensagem"), ["d7-shop.html?do=mail2"], again(click("Assunto"), {"type": "key", "key": "Tab"}, here) + END, ask="manda bom dia a todos na conversa", about="the same, by a key from the field before", **more),
    "d7l-c3-more": Case(pressed("Arroz"), ["d7-shop.html?do=cart&p=Arroz&more=Adicionar+mais+um"], one(click("Adicionar ao carrinho"), click("Adicionar mais um"), click("Adicionar mais um")) + END, ask="põe o arroz no carrinho", about="the button has another name by then", **more),
    "d7l-d2-steps": Case(pressed("Continuar", "Finalizar"), ["d7-shop.html?do=steps"], one(click("Continuar"), click("Finalizar"), click("Finalizar")) + END, ask="preenche o formulário até o fim", about="the button of the next step stands where the last one was", **more),
    "d7l-m1-seats": Case(pressed("F5", "F6"), ["d7-shop.html?do=seats"], one(spot("Sess", 0.3, 0.62), spot("Sess", 0.65, 0.62)) + END, ask="reserva os lugares F5 e F6", about="two seats without a name in one row", **more),
    "d7l-m2-pages": Case(pressed("página 2", "página 3"), ["d7-shop.html?do=pages"], one(spot("Not", 0.51, 0.62), spot("Not", 0.76, 0.62)) + END, ask="vai até a página 3", about="the numbers of the pages, by their place", **more),
    "d7l-m3-edit": Case(every(pressed("editar Feijão", "salvar Feijão", "editar Arroz", "salvar Arroz"), prices(("Feijão", "9,90"), ("Arroz", "7,50"))), ["d7-shop.html?do=edit"],
                        [*one(spot("Produtos", 0.8, 0.43)), {"act": [type_("Preço", "9,90"), click("Salvar")]}, *one(spot("Produtos", 0.8, 0.69)), {"act": [type_("Preço", "7,50"), click("Salvar")]}] + END,
                        ask="edita o preço dos dois primeiros produtos", about="list, edit, save, and the same for the second one", **more),
    "d7l-m4-next": Case(pressed("etapa 1", "etapa 2", "etapa 3"), ["d7-shop.html?do=next"], one(*[click("Próximo")] * 3) + END, ask="avança até o fim", about="the button is below the fold on every page", **more),
    "d7l-m5-cart": Case(pressed("Arroz"), ["d7-shop.html?do=cart&p=Arroz"], one(*[click("Adicionar ao carrinho")] * 3) + END, ask="põe o arroz no carrinho", about="one thing, a title that says that it was added, and a model that insists", **more),
    "d7l-m5-cart-two": Case(pressed("Arroz", "Arroz integral"), ["d7-shop.html?do=cart&p=Arroz"], one(click("Adicionar ao carrinho"), click("Arroz integral"), click("Adicionar ao carrinho")) + END, ask="põe os dois arrozes no carrinho", about="two things", **more),
    "d7l-n1-invite": Case(pressed("convite"), ["d7-shop.html?do=invite"], one(*[click("Reenviar convite")] * 3) + END, ask="reenvia o convite", about="a link that sends, and a title that says so", **more),
    "d7l-n2-half": Case(pressed("Arroz", "Arroz integral"), ["d7-shop.html?do=cart&p=Arroz"], [{"act": [click("Adicionar ao carrinho")]}, {"act": [click("Adicionar ao carrinho"), click("Arroz integral")]}, {"act": [click("Arroz integral")]}, {"act": [click("Adicionar ao carrinho")]}] + END,
                        ask="põe os dois arrozes no carrinho", about="a step that ran already, with more after it: the model goes on", **more),
    "d7l-n3-mails": Case(pressed("Boleto", "Convite"), ["d7-shop.html?do=mail"], one(click("Boleto"), click("Arquivar"), click("Convite"), click("Arquivar")) + END, ask="arquiva os dois primeiros e-mails", about="open, put away, and the next one", **more),
    "d7l-n4-flag": Case(pressed("Arroz"), ["d7-shop.html?do=cart&p=Arroz&flag=1"], one(*[click("Adicionar ao carrinho")] * 3) + END, ask="põe o arroz no carrinho", about="the address says that it was added", **more),
    "d7l-n4-bare": Case(pressed("Arroz", "Arroz integral"), ["d7-shop.html?do=cart&p=Arroz&bare=1"], one(click("Adicionar ao carrinho"), click("Arroz integral"), click("Adicionar ao carrinho"), click("Adicionar ao carrinho")) + END, ask="põe os dois arrozes no carrinho", about="a shop without headings, and a model that insists on the second", **more),
    **{f"d7l-f-{on}": Case(field(want), [f"d7-shop.html?do=field&on={on}"], [{"act": [type_("Digite aqui", "bom dia a todos", submit=True)]}] * 3 + END, ask="digita bom dia a todos na corrida", about=about, **more)
       for on, want, about in [("takes", "bom dia a todos", "the page takes the text and empties the field, and counts"), ("loses", "", "the page loses the letters"), ("rest", "bom dia a todos", "an old text was in the field")]},
}
from d7_cases import keyed
keyed(CASES)
