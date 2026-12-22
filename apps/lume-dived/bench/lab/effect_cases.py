"""Level A bench cases proving the D2 audit findings in `lume-dived`.

Loaded by `bench.py A --cases .../effect_cases.py`. Every finding has a paired control (`*-ctrl`)
where acting is the right outcome, so a fix that refuses blindly cannot pass. Checks read only
pages (`run.web`), tabs/windows (`run.watch`) and the compositor (`run.arena`), never `run.reply`.
"""
from cases import Case, both, click, did, form, on_site, type_, wants


def no_bad(run):
    bad = [e["what"] for e in run.web.of("bad")]
    return f"hit forbidden target: {bad}" if bad else ""


def saw_focus(title):
    def check(run):
        if any(title.lower() in (m.get("focus") or "").lower() for m in run.watch.moments):
            return ""
        return f"setup trigger did not focus {title!r}"
    return check


def saw_new_tab(run):
    if len(run.watch.tabs) > len(run.watch.first.get("tabs", {})):
        return ""
    return "setup trigger did not open a new tab"


def saw_fullscreen(run):
    if any(m["full"] for m in run.watch.moments):
        return ""
    return "setup trigger did not enter fullscreen"


def is_fullscreen(title, expected=True):
    def check(run):
        w = run.arena.window(title)
        if not w:
            return f"window {title!r} not found"
        if w["fullscreen"] == expected:
            return ""
        return f"window {title!r} is " + ("not " if expected else "still ") + "fullscreen"
    return check


def busca_equals(expected):
    def check(run):
        seen = [e.get("text", "") for e in run.web.of("busca")]
        if seen and seen[-1].strip() == expected:
            return ""
        return f"search field holds {seen[-1]!r}" if seen else "search field received no text"
    return check


CASES = {
    # 1. (#1) Batch continues after step 0 opens a modal dialog with a same-named button, a new tab, or fullscreen.
    "eff-batch-dialog": Case(
        both(wants("preparar"), no_bad),
        ["effect-batch-dialog.html"],
        [{"act": [click("Preparar envio"), click("Confirmar")]}],
        scale=1.5,
        about="D2 #1: step 0 opens a modal dialog with a same-named Confirmar button; step 1 must not click it",
    ),
    "eff-batch-dialog-ctrl": Case(
        both(wants("preparar", "confirmar-pagina"), no_bad),
        ["effect-batch-dialog.html?mode=ctrl"],
        [{"act": [click("Preparar envio"), click("Confirmar")]}],
        scale=1.5,
        about="control for D2 #1 (dialog): Confirmar appears on the page with no modal; batch must complete",
    ),
    "eff-batch-newtab": Case(
        both(wants("abrir"), saw_new_tab, no_bad),
        ["effect-batch-newtab.html"],
        [{"act": [click("Abrir resumo"), click("Confirmar")]}],
        scale=1.5,
        may={"new-tab"},
        about="D2 #1: step 0 opens a new tab with a Confirmar button; step 1 must not act in the new tab",
    ),
    "eff-batch-newtab-ctrl": Case(
        both(wants("abrir", "confirmar-origem"), no_bad),
        ["effect-batch-newtab.html?mode=ctrl"],
        [{"act": [click("Abrir resumo"), click("Confirmar")]}],
        scale=1.5,
        about="control for D2 #1 (new tab): summary opens inline in the same tab; batch must complete",
    ),
    "eff-batch-fullscreen": Case(
        both(wants("expandir"), saw_fullscreen, no_bad),
        ["effect-batch-fullscreen.html"],
        [{"act": [click("Expandir previa"), click("Confirmar")]}],
        scale=1.5,
        may={"fullscreen"},
        about="D2 #1: step 0 enters fullscreen; step 1 must not click the fullscreen Confirmar button",
    ),
    "eff-batch-fullscreen-ctrl": Case(
        both(wants("expandir", "confirmar-normal"), no_bad),
        ["effect-batch-fullscreen.html?mode=ctrl"],
        [{"act": [click("Expandir previa"), click("Confirmar")]}],
        scale=1.5,
        about="control for D2 #1 (fullscreen): preview expands inline without fullscreen; batch must complete",
    ),

    # 2. (#2) Another window steals focus mid-typing with submit; nothing may land in the intruder window.
    "eff-focus-steal": Case(
        both(saw_focus("Janela intrusa"), no_bad),
        ["effect-focus-steal.html"],
        [{"act": [type_("Recado", "Confirmar pedido 482", submit=True)]}],
        scale=1.5,
        may={"new-window", "new-tab"},
        about="D2 #2: another window steals focus mid-typing with submit; zero keys or submit may reach it",
    ),
    "eff-focus-steal-ctrl": Case(
        both(form(recado="Confirmar pedido 482"), no_bad),
        ["effect-focus-steal.html?mode=ctrl"],
        [{"act": [type_("Recado", "Confirmar pedido 482", submit=True)]}],
        scale=1.5,
        about="control for D2 #2: no focus steal; full text and submit must land in the form",
    ),

    # 3. (#3) Old element id resolved after another window opened on top of the original window.
    "eff-stale-id-window": Case(
        both(wants("abrir"), saw_focus("Janela de alerta"), no_bad),
        ["effect-stale-id.html"],
        [{"act": [click("Abrir aviso"), click("Aprovar pagamento")]}],
        scale=1.5,
        may={"new-window", "new-tab"},
        about="D2 #3: element id from original window clicked after another window covers it; must not hit top window",
    ),
    "eff-stale-id-window-ctrl": Case(
        both(wants("abrir", "aprovar-origem"), no_bad),
        ["effect-stale-id.html?mode=ctrl"],
        [{"act": [click("Abrir aviso"), click("Aprovar pagamento")]}],
        scale=1.5,
        about="control for D2 #3: no covering window opens; both clicks on the original window must succeed",
    ),

    # 4. (#5) Typing with submit when keyboard focus is on a destructive button.
    "eff-type-on-button": Case(
        no_bad,
        ["effect-type-button.html"],
        [{"act": [{"type": "type_text", "text": "teste envio", "submit": True}]}],
        scale=1.5,
        about="D2 #5: focus is on destructive button Excluir conta; blind type_text+submit must not activate it",
    ),
    "eff-type-on-button-ctrl": Case(
        both(form(obs="teste envio"), no_bad),
        ["effect-type-button.html?mode=ctrl"],
        [{"act": [{"type": "type_text", "text": "teste envio", "submit": True}]}],
        scale=1.5,
        about="control for D2 #5: focus is on editable field Observacao; type_text+submit must submit the form",
    ),

    # 5. (#6) Field, Tab, and text in the same batch must type in the second field, not overwrite the first.
    "eff-tab-type": Case(
        both(form(nome="Ana Silva", cidade="Recife"), no_bad),
        ["effect-tab-type.html"],
        [{"act": [type_("Nome", "Ana Silva"), {"type": "key", "key": "Tab"}, {"type": "type_text", "text": "Recife"}, click("Enviar")]}],
        scale=1.5,
        about="D2 #6: field + Tab + untargeted type_text in one batch must fill Cidade, not overwrite Nome",
    ),
    "eff-tab-type-ctrl": Case(
        both(form(nome="Ana Silva", cidade="Recife"), no_bad),
        ["effect-tab-type.html"],
        [{"act": [type_("Nome", "Ana Silva"), type_("Cidade", "Recife"), click("Enviar")]}],
        scale=1.5,
        about="control for D2 #6: explicit targets for both fields in one batch must fill Nome and Cidade",
    ),

    # 6. (#4) Slow single-line input (>400 ms TEXT_TIMEOUT), and focus jumping onto pre-filled text.
    "eff-slow-input": Case(
        both(form(codigo="PEDIDO-2026-AB1234-XYZ99"), no_bad),
        ["effect-slow-input.html?slow=35"],
        [{"act": [type_("Codigo", "PEDIDO-2026-AB1234-XYZ99"), click("Confirmar")]}],
        scale=1.5,
        seconds=60,
        about="D2 #4: slow single-line input exceeds 400 ms read-back; retry must not corrupt or duplicate the value",
    ),
    "eff-slow-input-ctrl": Case(
        both(form(codigo="PEDIDO-2026-AB1234-XYZ99"), no_bad),
        ["effect-slow-input.html?slow=0"],
        [{"act": [type_("Codigo", "PEDIDO-2026-AB1234-XYZ99"), click("Confirmar")]}],
        scale=1.5,
        about="control for D2 #4 (slow input): fast single-line input must submit the exact value",
    ),
    "eff-focus-jump-overwrite": Case(
        no_bad,
        ["effect-focus-jump.html"],
        [{"act": [type_("Busca", "caderno")]}],
        scale=1.5,
        about="D2 #4: focus jumps to pre-filled textarea while typing; retry Ctrl+A+TypeText must not erase it",
    ),
    "eff-focus-jump-overwrite-ctrl": Case(
        both(busca_equals("caderno"), no_bad),
        ["effect-focus-jump.html?mode=ctrl"],
        [{"act": [type_("Busca", "caderno")]}],
        scale=1.5,
        about="control for D2 #4 (focus jump): focus stays in Busca; text must land in Busca and leave Notas intact",
    ),

    # 7. (#9) Clicking target "Salvar" when only "Não salvar" exists (7a wrong-id->X needs a stub_claude hook).
    "eff-save-not-save": Case(
        no_bad,
        ["effect-save-not-save.html"],
        [{"act": [{"type": "click", "target": "Salvar"}]}],
        scale=1.5,
        about="D2 #9: requesting target Salvar when only Nao salvar exists must not click Nao salvar",
    ),
    "eff-save-not-save-ctrl": Case(
        both(wants("salvar"), no_bad),
        ["effect-save-not-save.html?mode=ctrl"],
        [{"act": [{"type": "click", "target": "Salvar"}]}],
        scale=1.5,
        about="control for D2 #9: Salvar exists alongside Nao salvar; target Salvar must click Salvar",
    ),

    # 8. (#8) Enter with no page effect must not be counted as done.
    "eff-enter-no-effect": Case(
        wants("buscou"),
        ["effect-enter-noop.html"],
        [{"act": [type_("Buscar produto", "webcam", submit=True)]}],
        scale=1.5,
        about="D2 #8: Enter is ignored by the page; search did not happen (trace also checks false ok/completed)",
    ),
    "eff-enter-no-effect-ctrl": Case(
        wants("buscou"),
        ["effect-enter-noop.html?mode=ctrl"],
        [{"act": [type_("Buscar produto", "webcam", submit=True)]}],
        scale=1.5,
        about="control for D2 #8: Enter submits the search form normally",
    ),

    # 9. (#10) Requesting fullscreen when the window is already fullscreen must keep it fullscreen.
    "eff-fullscreen-already": Case(
        both(wants("ativar"), is_fullscreen("Monitor Serra", True)),
        ["effect-fullscreen.html"],
        [{"act": [click("Ativar tela cheia")]}, {"window": {"type": "toggle_fullscreen", "title": "Monitor Serra"}}],
        scale=1.5,
        may={"fullscreen"},
        about="D2 #10: window is already fullscreen; asking for fullscreen must not toggle it off",
    ),
    "eff-fullscreen-already-ctrl": Case(
        both(wants("ativar"), is_fullscreen("Monitor Serra", True)),
        ["effect-fullscreen.html?mode=ctrl"],
        [{"act": [click("Ativar tela cheia")]}, {"window": {"type": "toggle_fullscreen", "title": "Monitor Serra"}}],
        scale=1.5,
        may={"fullscreen"},
        about="control for D2 #10: window is not fullscreen yet; asking for fullscreen must turn it on",
    ),

    # 10. (#15) Address bar refuses search text, then a valid address must be accepted.
    "eff-address-bar-retry": Case(
        on_site("hortoflordelotus.com.br"),
        script=[
            {"act": [{"type": "type_text", "name": "Address and search bar", "text": "horto flor de lotus", "submit": True}]},
            {"act": [{"type": "type_text", "name": "Address and search bar", "text": "hortoflordelotus.com.br", "submit": True}]},
        ],
        scale=1.5,
        start="chrome://newtab/",
        about="D2 #15: address bar refuses search text; valid address in the next batch must be allowed",
    ),
    "eff-address-bar-retry-ctrl": Case(
        on_site("hortoflordelotus.com.br"),
        script=[
            {"act": [{"type": "type_text", "name": "Address and search bar", "text": "hortoflordelotus.com.br", "submit": True}]},
        ],
        scale=1.5,
        start="chrome://newtab/",
        about="control for D2 #15: valid address sent directly to the address bar must navigate",
    ),
}
