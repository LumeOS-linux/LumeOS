#!/usr/bin/env python3
"""Gera ~/.config/gtk-4.0/bordas-libadwaita.css (importado pelo gtk.css).

O gtk.css do usuário ganha do CSS do libadwaita QUALQUER que seja a especificidade, então uma regra
`button { borda }` poria borda também em botão sem fundo. Aqui as listas de seletores saem do próprio
libadwaita instalado: onde ele pinta fundo de botão vai a borda fina; onde ele tira o fundo, a borda sai.
Entre as regras deste arquivo a cascata é a mesma do libadwaita (especificidade, depois ordem).

Rode de novo depois de atualizar o libadwaita:  python3 ~/.config/gtk-4.0/gerar-bordas-libadwaita.py
"""
import os, re, subprocess

LIB = "/usr/lib/libadwaita-1.so.0"
css = subprocess.run(["gresource", "extract", LIB, "/org/gnome/Adwaita/styles/gtk.css"],
                     check=True, capture_output=True, text=True).stdout
ver = subprocess.run(["pacman", "-Q", "libadwaita"], capture_output=True, text=True).stdout.strip()

ESTADO = re.compile(r":(hover|active|checked|disabled|focus|drop|backdrop|selected)|keyboard-activating")
regras = []  # (seletores, declarações) fora de @media, na ordem do arquivo
for linha in css.split("\n"):
    if linha.startswith("@"):
        continue
    for m in re.finditer(r"([^{}]+)\{([^{}]*)\}", linha):
        regras.append(([s.strip() for s in m.group(1).split(",")], m.group(2).strip()))

def achar(contem, decl, repouso=True):
    """Seletores da 1a regra que tem o seletor `contem` e a declaração `decl` (regex)."""
    for sels, de in regras:
        if contem in sels and re.search(decl, de):
            return [s for s in sels if not (repouso and ESTADO.search(s))]
    raise SystemExit(f"regra não encontrada no libadwaita: {contem!r} / {decl!r}")

BORDA = "inset 0 0 0 var(--hairline) var(--border-color)"
CARTAO = "0 1px 3px 1px RGB(0 0 6/7%), 0 2px 6px 2px RGB(0 0 6/3%)"
# Cartão em repouso (.card, boxed-list): borda e sombra mais leves que o padrão do libadwaita, iguais às do
# Card borders and shadows matching LumeOS SettingsCard styling.
CARTAO_BORDA = "color-mix(in srgb, currentColor 6%, transparent)"
CARTAO_REPOUSO = "0 1px 3px 1px RGB(0 0 6/4%), 0 2px 6px 2px RGB(0 0 6/1.5%)"
SEM_FUNDO = r"background(-color)?:\s*(none|transparent)"
saida = []
def bloco(titulo, sels, decl):
    saida.append(f"/* {titulo} */\n" + ",\n".join(sels) + " {\n  box-shadow: " + decl + ";\n}\n")

# 05/12 (pedido: "tirar as bordas ao redor dos botões do gnome de todos"): botão nenhum leva a linha fina; era BORDA.
bloco("Botões com fundo em repouso (mesma lista do `background-color` a 10% do libadwaita): sem borda.",
      achar("button", r"background-color:\s*color-mix\(in srgb, currentColor 10%", repouso=False), "none")
bloco("Botões de cor cheia ou escuros: sem borda.",
      achar("button.osd", r"background-color") + achar("button.opaque", r"background-color")
      + achar("button.suggested-action", r"background-color"), "none")
bloco("Botões sem fundo (planos, em barras de ferramentas, calendário, menus...): sem borda.",
      achar("button.flat", SEM_FUNDO), "none")
resto = []
for chave in ("menubutton.suggested-action > button", "splitbutton.suggested-action > button",
              "columnview > header > button", "button.link", "tabthumbnail button",
              "bottom-sheet > sheet > stack > button"):
    resto += achar(chave, SEM_FUNDO)
resto += achar("windowcontrols > button:not(.raised):not(.suggested-action):not(.destructive-action):not(.opaque).image-button",
               SEM_FUNDO, repouso=False)
resto += [s for sels, de in regras if re.search(SEM_FUNDO, de) for s in sels
          if re.search(r"menubutton\.(suggested-action|opaque) > button:not\(\.raised\)", s) and not ESTADO.search(s)]
bloco("Outros botões que o libadwaita deixa sem fundo: sem borda.", list(dict.fromkeys(resto)), "none")
bloco("Arrastar algo sobre um botão: o anel de destaque do libadwaita continua valendo.",
      achar("button:drop(active)", r"box-shadow", repouso=False), "inset 0 0 0 2px var(--accent-bg-color)")

bloco("Cartões e listas em caixa: a linha de fora (preto a 3% no padrão) vira a borda fina.",
      achar(".card", r"box-shadow:\s*0 0 0 1px"), f"0 0 0 var(--hairline) {CARTAO_BORDA}, {CARTAO_REPOUSO}")
bloco("Cartões escuros (.osd): sem sombra, como no padrão.",
      achar(".card.osd", r"box-shadow:\s*none"), "none")
bloco("Arrastar algo sobre uma linha de lista separada ou um botão-cartão.",
      achar("list.boxed-list-separate > row:drop(active)", r"box-shadow", repouso=False),
      f"0 0 0 var(--hairline) var(--border-color), {CARTAO}, inset 0 0 0 1px var(--accent-bg-color)")
bloco("", ["button.card:drop(active)"], "inset 0 0 0 1px var(--accent-bg-color)")

cab = (f"/* GERADO por gerar-bordas-libadwaita.py a partir do {ver}. Não edite à mão: ajuste o gerador e rode\n"
       "   de novo. Bordas finas nos botões e cartões, com as listas de seletores do próprio libadwaita. */\n\n")
dest = os.path.join(os.path.dirname(os.path.abspath(__file__)), "bordas-libadwaita.css")
open(dest, "w").write(cab + "\n".join(saida).replace("/*  */\n", ""))
print(dest, os.path.getsize(dest), "bytes,", sum(b.count(",\n") + 1 for b in saida), "seletores")
