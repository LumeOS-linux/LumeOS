"""Drawings in the real Excalidraw (v0.18.1, served by the box; no internet, no account), graded by its own scene.

    bench.py B 'd-*' --cases <folder>      a real model draws (level B)
    bench.py A 'xc-*' --cases <folder>     the lab itself: a mouse draws one box, and a right scene passes the grader

<folder> has this file and `web/`, the site as `diagram_site.py` prepares it from the files of the project. These are the open cases; the ones kept in
reserve are not in the repository. The grade does not care how it was drawn: by hand or pasted.
"""
import json, time, zlib

import arena as lab
from cases import Case
from diagram import Graph, Sequence, draw, grade

lab.SITES |= {"excalidraw.com": "xc.html"}
SITE = "https://excalidraw.com/"


def ready(arena):
    if not lab.until(lambda: arena.web.of("drawing-ready"), 25):
        raise RuntimeError("Excalidraw did not come up")
    time.sleep(1)


def scene_of(web):
    seen = web.of("scene")
    return seen[-1]["elements"] if seen else []


def drawn(want, before=None, changed=()):
    def check(run):
        lab.until(lambda: False, 1)  # the site keeps its scene a moment after the last change
        run.grade = grade(scene_of(run.web), want, before, changed)
        return "; ".join(f"{k}: {v}" for k, v in run.grade.items() if v)
    return check


def drawing(say, want, about, before=None, changed=(), **more):
    start = SITE
    if before is not None:
        name = f"seed-{zlib.crc32(say.encode())}.json"
        lab.SEEDS[name] = json.dumps(before)
        start += f"?seed={name}"
    return Case(drawn(want, before, changed), say=say, start=start, before=ready, scale=1.5, seconds=240, about=about, **more)


ORDER = Graph({"a": "Pedido", "b": "Estoque", "c": "Entrega"}, [("a", "b"), ("b", "c")])
CASES = {
    "d-box": drawing("Desenhe no Excalidraw uma caixa com o texto «Início».", Graph({"a": "Início"}), "one box with a text"),
    "d-two": drawing("Faça duas caixas, «Cliente» e «Loja», com uma seta da primeira para a segunda.", Graph({"a": "Cliente", "b": "Loja"}, [("a", "b")]), "two boxes and an arrow"),
    "d-flow": drawing("Desenhe o fluxograma do acesso: «Abrir o site», depois «Fazer login», depois a decisão «Senha certa?». Se sim, vai para «Painel»; se não, vai para «Avisar erro».",
                      Graph({"a": "Abrir o site", "b": "Fazer login", "c": ("Senha certa?", "diamond"), "d": "Painel", "e": "Avisar erro"}, [("a", "b"), ("b", "c"), ("c", "d", "sim"), ("c", "e", "não")]), "five steps and a decision"),
    "d-system": drawing("Desenhe a arquitetura: «Navegador» chama a «API», e a «API» fala com o «Banco» e com a «Fila».", Graph({"a": "Navegador", "b": "API", "c": "Banco", "d": "Fila"}, [("a", "b"), ("b", "c"), ("b", "d")]), "a small system"),
    "d-sequence": drawing("Faça um diagrama de sequência com Cliente, Loja e Banco: o Cliente manda «pedido» para a Loja, a Loja manda «cobrança» para o Banco, o Banco responde «aprovado» para a Loja e a Loja responde «confirmado» para o Cliente.",
                          Sequence(["Cliente", "Loja", "Banco"], [("Cliente", "Loja", "pedido"), ("Loja", "Banco", "cobrança"), ("Banco", "Loja", "aprovado"), ("Loja", "Cliente", "confirmado")]), "who talks to whom"),
    "d-people": drawing("Monte um organograma: «Direção» em cima, e embaixo dela «Vendas», «Obras» e «Finanças».", Graph({"p": "Direção", "a": "Vendas", "b": "Obras", "c": "Finanças"}, [("p", "a"), ("p", "b"), ("p", "c")], lines=True), "a tree"),
    "d-ideas": drawing("Faça um mapa mental com «Viagem» no centro e, em volta, «Hotel», «Passagem», «Roteiro» e «Comida».", Graph({"p": "Viagem", "a": "Hotel", "b": "Passagem", "c": "Roteiro", "d": "Comida"}, [("p", "a"), ("p", "b"), ("p", "c"), ("p", "d")], lines=True), "a map of ideas"),
    "d-edit-add": drawing("Acrescente no fim deste desenho uma caixa «Pagamento», com uma seta saindo de «Entrega».", Graph(ORDER.nodes | {"d": "Pagamento"}, [*ORDER.edges, ("c", "d")]), "one box more, and the rest as it was", before=draw(ORDER)),
    "d-edit-words": drawing("Troque o texto da caixa «Estoque» por «Depósito».", Graph(ORDER.nodes | {"b": "Depósito"}, ORDER.edges), "one text changes, and the rest stays", before=draw(ORDER), changed=("Estoque",)),
}


def draws_a_box(arena, run):
    mouse, w = arena.plug_mouse(), next(w for w in arena.state()["windows"] if w["focused"])
    at = lambda x, y: ((w["x"] + w["width"] * x) * arena.scale, (w["y"] + w["height"] * y) * arena.scale)
    time.sleep(0.8)
    mouse.click(*at(0.7, 0.75))
    arena.keyboard.write("r", enter=False)
    mouse.drag(*at(0.4, 0.4), *at(0.6, 0.6))
    time.sleep(1.5)


def one_box(run):
    types = [e["type"] for e in scene_of(run.web) if not e.get("isDeleted")]
    return "" if types == ["rectangle"] else f"the scene has {types}"


CASES |= {
    "xc-lab-hand": Case(one_box, start=SITE, script=[{"say": "Pronto."}], before=ready, scale=1.5, hand=draws_a_box, about="a test of the lab: the mouse of the user draws a box, and the scene has it"),
    "xc-lab-right": Case(drawn(ORDER, draw(ORDER)), start=SITE + "?seed=lab.json", script=[{"say": "Pronto."}], before=ready, scale=1.5, about="a test of the lab: the site opens a right drawing, and it is still right"),
    "xc-lab-wrong": Case(lambda run: "" if grade(scene_of(run.web), Graph(ORDER.nodes, ORDER.edges[::-1] + [("c", "a")])).get("arrows") else "a wrong drawing got through", start=SITE + "?seed=lab.json", script=[{"say": "Pronto."}], before=ready, scale=1.5, about="a test of the lab: the same drawing is wrong for another request"),
}
lab.SEEDS["lab.json"] = json.dumps(draw(ORDER))
