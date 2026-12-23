# BANCADA. Aplica, testa e desfaz cada mutante, com limite de tempo e resultado separado.
import re, subprocess, sys, time
C, D, W = "lume-dive-core", "lume-dived", "lume-wm"
cfg, saf = "crates/lume-dive-core/src/config.rs", "crates/lume-dive-core/src/safety.rs"
dae, peer = "apps/lume-dived/src/daemon.rs", "apps/lume-dived/src/peer.rs"
brk = "apps/lume-dived/src/brake.rs"
act = "apps/lume-dived/src/actions.rs"
a11 = "apps/lume-dived/src/a11y.rs"
comp, hud = "crates/lume-wm/src/lume_comp.rs", "apps/lume-dive/src/main.rs"
H = "lume-dive"
PR, SC = "crates/lume-wm/src/protocol.rs", "apps/lume-dived/src/scene.rs"
pro, gli = "apps/lume-dived/src/proof.rs", "apps/lume-dived/src/glide.rs"
# Todos os defeitos entram numa compilação só, cada um atrás de `mu(n)`; a rodada escolhe um por D10_MUT.
NOMES = [
 'não espera o menu sumir',
 'não sumiu, e o passo sai',
 'menu de outra janela não segura',
 'espera demais',
 'espera sem fim',
 'não espera o foco voltar',
 'Esc sem menu é lembrado',
 'o Esc não é lembrado',
 'o pedido novo não zera',
 'dono do menu com foco em outra',
 'o Esc não chega ao dono: a frente',
 'o Esc não chega ao dono: a janela',
 'qualquer tecla vai ao menu',
 'Esc vai ao menu que o modelo não viu',
 'a janela vista se perde sob o menu',
 'o menu do começo não é visto',
 'E-M1: texto com menu encerra o pedido',
 'nada do que é recusado conta',
 'N1: cada chamada conta',
 'N1: a olhada não conta de novo',
 'N1: o tempo não conta de novo',
 'N1: o menu fecha e nada se perdoa',
 'recusa por menu soma nas falhas',
 'Esc não passa além do limite',
 'N2: não espera na segunda vez',
 'N2: espera cada vez',
 'N2: parar não corta a espera',
 'E-m1: espera o menu alheio',
 'o passo recusado não diz que há menu',
 'Esc no meio do lote não acha o menu',
 'a tecla seguinte não diz que há menu',
 'a tecla do pedido seguinte não espera',
 'o último Esc só com lista',
 'menu dito como não fechado sem Esc',
 'menu de outra dito como deste',
 'clique que mostra efeito não zera',
 'clique sem efeito zera',
 'espera a devolução',
 'não devolve',
 'a partida não ouve o lume-comp',
 'a partida não acorda',
 'menu alheio encerra na primeira olhada',
 'menu alheio nunca encerra',
 'P1: a tecla cai na janela de baixo',
 'Q1: o que o menu segurou conta como visto',
 'o tempo do Dive conta como do modelo',
 'respostas rápidas nunca somam',
 'o menu do clique é dito de outra janela',
 'P2: menu da lista soma nas falhas',
 'P2: a lista sem menu não solta a conta',
 'P4: espera para clicar no próprio menu',
 'volta com o Dive ligado',
 'A-M1: nota que não diz vale como de outro',
 'nota regravada depois de queda',
 'A-m1: avisa a cada login',
 'o freio não vê a parada',
 'nem o freio nem a tomada dos controles veem a parada',
]
COMP = {37, 38}
E = [
 (brk, "Some(_) if since.elapsed() < MENU_GONE_WITHIN => {", "Some(_) if (since.elapsed() < if crate::mu(3) { Duration::from_secs(20) } else { MENU_GONE_WITHIN } || crate::mu(4)) && !crate::mu(0) => {"),
 (brk, "return Err(why(&mut st, &of).into());", "if !crate::mu(1) { return Err(why(&mut st, &of).into()); }"),
 (brk, "let open = st.wm_state.popup_window.clone().flatten();", "let open = st.wm_state.popup_window.clone().flatten().filter(|of| !crate::mu(2) || *of == only.id);"),
 (act, "let by = Instant::now() + MENU_GONE_WITHIN;", "let by = Instant::now() + if crate::mu(3) { Duration::from_secs(20) } else { MENU_GONE_WITHIN };"),
 (brk, "None if st.wm_state.popup_window.is_some() && in_front(&st.wm_state).is_none()", "None if !crate::mu(5) && st.wm_state.popup_window.is_some() && in_front(&st.wm_state).is_none()"),
 (dae, "escaped = if closes_menu {", "escaped = if (closes_menu || crate::mu(6) && crate::brake::escapes(&ops)) && !crate::mu(7) {"),
 (dae, "        (st.escaped, st.menu_met, st.menu_waited) = (crate::brake::Escaped::No, None, false);\n", "        if !crate::mu(8) { (st.escaped, st.menu_met, st.menu_waited) = (crate::brake::Escaped::No, None, false); }\n"),
 (brk, "if in_front(wm).is_some() { None } else { wm.windows", "if !crate::mu(9) && in_front(wm).is_some() { None } else { wm.windows"),
 (brk, "if closes_menu { ops.to_vec() } else {", "if closes_menu && !crate::mu(10) { ops.to_vec() } else {"),
 (dae, "focused.or_else(menu) else {", "focused.or_else(|| menu().filter(|_| !crate::mu(11))) else {"),
 (dae, "menu_owner(wm).filter(|_| matches!(", "menu_owner(wm).filter(|_| crate::mu(12) || matches!("),
 (dae, "menu_owner(&self.wm_state).filter(|w| self.last_seen()", "menu_owner(&self.wm_state).filter(|w| crate::mu(13) || self.last_seen()"),
 (dae, "        if id.is_some() {\n            self.looked_under", "        if id.is_some() || crate::mu(14) {\n            self.looked_under"),
 (dae, "st.looked.clone().or_else(|| crate::brake::menu_owner(&st.wm_state).map(|w| w.id.clone()))", "st.looked.clone().or_else(|| crate::brake::menu_owner(&st.wm_state).map(|w| w.id.clone()).filter(|_| !crate::mu(15)))"),
 (act, "return Err(why.unwrap_or(if after.is_some() { FRONT_CHANGED } else { NO_FRONT }).into());", "return Err(if crate::mu(16) { NO_FRONT } else { why.unwrap_or(if after.is_some() { FRONT_CHANGED } else { NO_FRONT }) }.into());"),
 (act, "self.turned_down += usize::from(thought.is_none());", "if !crate::mu(17) { self.turned_down += usize::from(thought.is_none() || crate::mu(18)); }"),
 (act, ".filter(|last| last.looks == looks)", ".filter(|last| last.looks == looks || crate::mu(19))"),
 (act, ".filter(|thought| *thought < AGAIN)", ".filter(|thought| *thought < AGAIN || crate::mu(20))"),
 (dae, "    if menu(&st.wm_state) && !menu(&wm) {", "    if !crate::mu(21) && menu(&st.wm_state) && !menu(&wm) {"),
 (act, "            st.guard(actor).turn_down(looks, menu, asked);", "            if crate::mu(22) { st.guard(actor).failures += 1; } else { st.guard(actor).turn_down(looks, menu, asked); }"),
 (act, "(over || self.turned_down >= MAX_FAILURES)", "(over || self.turned_down >= MAX_FAILURES && !crate::mu(23))"),
 (act, "    wait_for_the_user(shared, &steps[0], space, halted_before).await;\n", "    if !crate::mu(24) { wait_for_the_user(shared, &steps[0], space, halted_before).await; }\n"),
 (dae, "self.menu_met.is_some() && !self.menu_waited", "self.menu_met.is_some() && !(if crate::mu(25) { enough } else { self.menu_waited })"),
 (act, "waits_for_a_menu(Instant::now() >= by) && !is_over(shared, epoch).await {", "waits_for_a_menu(Instant::now() >= by) && (crate::mu(26) || !is_over(shared, epoch).await) {"),
 (act, "                        return Err(st.meets_menu_of(&of).into());", "                        if !crate::mu(27) || Instant::now() >= by { return Err(st.meets_menu_of(&of).into()); }"),
 (act, "why.filter(|why| *why != FRONT_CHANGED)", "why.filter(|why| *why != FRONT_CHANGED && !crate::mu(28))"),
 (act, "if escape && let Some(owner)", "if escape && !crate::mu(29) && let Some(owner)"),
 (act, "held_by_a_menu(&mut *shared.lock().await, Some(&kept.window.id)).unwrap_or(FRONT_CHANGED)", "held_by_a_menu(&mut *shared.lock().await, Some(&kept.window.id)).filter(|_| !crate::mu(30)).unwrap_or(FRONT_CHANGED)"),
 (act, "{ wm_after_escape(shared).await }", "{ if crate::mu(31) { fresh_wm(shared).await } else { wm_after_escape(shared).await } }"),
 (act, "(before.menu_open() || st.menu_seen().is_some())", "(before.menu_open() || !crate::mu(32) && st.menu_seen().is_some())"),
 (brk, "Escaped::No => MENU_OPEN,", "Escaped::No => if crate::mu(33) { MENU_STAYED } else { MENU_OPEN },"),
 (brk, "_ if Some(owner.as_str()) != id => st.meets_menu_of(&owner),", "_ if Some(owner.as_str()) != id => if crate::mu(34) { MENU_OPEN } else { st.meets_menu_of(&owner) },"),
 (act, "        st.guard(actor).missed = 0;\n", "        if !crate::mu(35) { st.guard(actor).missed = 0; }\n"),
 (act, "&& report.fates.last() == Some(&Fate::Seen) {", "&& (crate::mu(36) || report.fates.last() == Some(&Fate::Seen)) {"),
 (comp, "let _ = lease.writer.try_write(format!(\"{back}\\n\").as_bytes());", "if crate::mu(37) { let _ = lease.release().await; } else if !crate::mu(38) { let _ = lease.writer.try_write(format!(\"{back}\\n\").as_bytes()); }"),
 (dae, "    spawn_compositor_watcher(Arc::clone(&shared), socket);\n    shared\n", "    if !crate::mu(39) { spawn_compositor_watcher(Arc::clone(&shared), socket); }\n    shared\n"),
 (dae, "    wake_soon(&shared).await;\n    offer_soon(&shared);\n\n", "    if !crate::mu(40) { wake_soon(&shared).await; }\n    offer_soon(&shared);\n\n"),
 (dae, "if self.menu_met.replace(of.into()).as_deref() == Some(of) {", "if !crate::mu(42) && { let was = self.menu_met.replace(of.into()); if crate::mu(41) { was.as_deref() != Some(\"\") } else { was.as_deref() == Some(of) } } {"),
 (act, "front.as_ref().is_some_and(|w| Some(&w.id) != st.looked.as_ref())", "front.as_ref().is_some_and(|w| if crate::mu(43) { Some(w.id.as_str()) != st.last_seen() } else { Some(&w.id) != st.looked.as_ref() })"),
 (act, "            st.shows(Some(before.window_id.clone()));\n", "            if crate::mu(44) { st.looked = st.last_seen().map(String::from); } else { st.shows(Some(before.window_id.clone())); }\n"),
 (act, "asked.saturating_duration_since(last.at)", "(if crate::mu(45) { last.at.elapsed().max(asked.saturating_duration_since(last.at)) } else { asked.saturating_duration_since(last.at) })"),
 (act, "thought: thought.unwrap_or_default(),", "thought: thought.map(|t| if crate::mu(46) { Duration::ZERO } else { t }).unwrap_or_default(),"),
 (act, "let of = after.as_ref().map(|after| after.window.id.as_str()).or(", "let of = after.as_ref().map(|after| after.window.id.as_str()).filter(|_| !crate::mu(47)).or("),
 (act, "nothing && (menu || guard.escape == Escape::Going)", "nothing && ((if crate::mu(48) { met } else { menu }) || guard.escape == Escape::Going)"),
 (act, "            st.guard(actor).menu_is_gone();\n", "            if !crate::mu(49) { st.guard(actor).menu_is_gone(); }\n"),
 (act, "if st.menu_met.is_none() || window_of_point(&st, step, space) == st.menu_met {", "if st.menu_met.is_none() || !crate::mu(50) && window_of_point(&st, step, space) == st.menu_met {"),
 (a11, "    if shared.lock().await.config.enabled {\n        return DaemonReply::err(DIVE_IS_ON);", "    if !crate::mu(51) && shared.lock().await.config.enabled {\n        return DaemonReply::err(DIVE_IS_ON);"),
 (a11, "Ok(was) if !was.is_unknown() => Noted::Theirs,", "Ok(was) if crate::mu(52) || !was.is_unknown() => Noted::Theirs,"),
 (a11, "        && (now.is_off() || !way_back)\n", "        && (now.is_off() || !way_back || crate::mu(53))\n"),
 (a11, "        write(&note, State { enabled: true, setting: None });\n", "        if !crate::mu(54) { write(&note, State { enabled: true, setting: None }); }\n"),
 (brk, "    if !st.may_act(epoch) {\n        return Err(STOPPED.into());\n    }\n    if st.deaf", "    if !crate::mu(55) && !st.may_act(epoch) {\n        return Err(STOPPED.into());\n    }\n    if st.deaf"),
 (brk, "if self.halt.load(Ordering::Acquire) == self.epoch { Ok(()) }", "if self.halt.load(Ordering::Acquire) == self.epoch || crate::mu(55) || crate::mu(56) { Ok(()) }"),
 (dae, "self.mode() == DiveMode::Act && self.halt.load(Ordering::Acquire) == epoch", "self.mode() == DiveMode::Act && (self.halt.load(Ordering::Acquire) == epoch || crate::mu(56))"),
]
MU = """
/// BANCADA: o defeito desta rodada.
pub(crate) fn mu(n: u32) -> bool {
    static QUAL: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *QUAL.get_or_init(|| std::env::var("D10_MUT").ok().and_then(|n| n.parse().ok())) == Some(n)
}
"""
RAIZ = ["apps/lume-dived/src/main.rs", "crates/lume-wm/src/lib.rs"]
def test(args, limit, mu=None, sem=None):
    """Roda e devolve (rc, saída, segundos). Com `sem` (quem entra em pânico também sem defeito), para no primeiro teste que cai."""
    t = time.time(); env = dict(os.environ); env.pop("D10_MUT", None)
    if mu is not None: env["D10_MUT"] = str(mu)
    if sem is not None: args = [*args, "--nocapture"]
    # Num arquivo, e não num cano: um filho que se solta seguraria o cano para sempre.
    with tempfile.TemporaryFile("w+", errors="replace") as f:
        p = subprocess.Popen(["cargo", "test", "--no-fail-fast", *args], stdout=f, stderr=subprocess.STDOUT, env=env, start_new_session=True)
        def lido(): f.flush(); return os.pread(f.fileno(), 1 << 28, 0).decode(errors="replace")
        pego = False
        while p.poll() is None and time.time() - t < limit:
            time.sleep(.3)
            if sem is not None and any(quem not in sem and not re.search(AMBIENTE, razao) for quem, razao in panicos(lido())):
                time.sleep(1); pego = True; break
        rc = p.poll()
        if rc is None:
            os.killpg(p.pid, signal.SIGKILL); p.wait(); rc = 101 if pego else None
        return rc, lido(), time.time() - t
def panicos(out):
    # Só a linha do próprio teste, com o nome dele; as outras linhas de execução não têm nome de teste.
    return re.findall(r"thread '([\w:]*tests::[\w:]+)'[^\n]* panicked at [^\n]+:\n([^\n]+)\n", out)
import fcntl, os, signal, socket, pathlib, tempfile
def planta():
    novo = {f: open(f).read() for f in {f for f, *_ in E} | set(RAIZ)}
    for f, a, b in E:
        assert novo[f].count(a) == 1, (novo[f].count(a), f, a); novo[f] = novo[f].replace(a, b)
    for f in RAIZ: novo[f] += MU
    juntos = "".join(novo.values())
    assert sorted({int(n) for n in re.findall(r"crate::mu\((\d+)\)", juntos)}) == list(range(len(NOMES)))
    return novo
if "--escreve" in sys.argv:  # só para compilar numa pasta de rascunho
    for f, texto in planta().items(): open(f, "w").write(texto)
    sys.exit()
trava = open("/tmp/d10-mutantes.trava", "w")
try: fcntl.flock(trava, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError: print("OUTRA RODADA VIVA nesta pasta"); sys.exit(3)
LO, HI = map(int, sys.argv[sys.argv.index("--lote") + 1:][:2])
print("COMMIT", pathlib.Path("COMMIT-ENTREGA").read_text().strip(), "em", socket.gethostname(), time.strftime("%d/%m %H:%M:%S"), flush=True)
PERTO = ["another_comp", "hidden_menu", "at_the_start", "older_", "the_whole_request", "turning_", "first_click_on", "settings_", "what_acts_right", "esc_twice", "on_a_locked", "a_dive_turned", "a_shortcut_shows", "off_nothing", "::menus::", "esc_between", "accessibility", "at_the_start", "wherever_esc", "when_esc_comes"]
DIVED, WM = ["-p", D, "--bin", "lume-dived", "--", "--skip", "bancada_"], ["-p", W, "--lib", "--"]
OUTRO = WM
AMBIENTE = r"Os \{ code: (?!2,)|os error (?!2\b)\d|Text file busy|Address already in use|Too many open files"
ruim = 0; antes = {f: open(f).read() for f in {f for f, *_ in E} | set(RAIZ)}
try:
    for f, texto in planta().items(): open(f, "w").write(texto)
    # Sem defeito escolhido, o mesmo programa tem de passar inteiro.
    if "--causa" in sys.argv:
        subprocess.run(["cargo", "test", "--no-run", *DIVED[:4]], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        env = dict(os.environ); env.pop("D10_MUT", None); ps = []
        for k in range(3):
            f = tempfile.TemporaryFile("w+", errors="replace")
            ps.append((subprocess.Popen(["cargo", "test", "--no-fail-fast", *DIVED[:-2], "--nocapture"], stdout=f, stderr=subprocess.STDOUT, env=env, start_new_session=True), f))
        for p, f in ps:
            try: p.wait(600)
            except subprocess.TimeoutExpired: os.killpg(p.pid, signal.SIGKILL)
            out = os.pread(f.fileno(), 1 << 28, 0).decode(errors="replace")
            print("TRÊS JUNTAS", *re.findall(r"^test result.*$|^ANTIGO.*$", out, re.M), *sorted({q.split("::")[-1] for q, _ in panicos(out)}), sep="\n   ", flush=True)
        sys.exit()
    for nome, args in (("PERTO", DIVED + PERTO), ("INTEIRO", DIVED), ("LUME-WM", WM)):
        rc, out, s = test(args, 900)
        print("SEM DEFEITO", nome, rc, f"{s:.0f}s", *re.findall(r"^test result.*$", out, re.M), flush=True)
        if rc: print(*re.findall(r"^test \S+ \.\.\. FAILED|^thread .*panicked at.*\n.*\n.*", out, re.M), out[-1500:], sep="\n"); sys.exit(1)
    # Quem entra em pânico de propósito, sem defeito nenhum.
    sem = set()
    for args in (DIVED, OUTRO):
        rc, out, s = test([*args, "--nocapture"], 300); assert rc == 0, out[-1500:]; sem |= {quem for quem, _ in panicos(out)}
    print("PÂNICOS SEM DEFEITO", len(sem), *sorted(sem), flush=True)
    print("LOTE %d a %d de %d" % (LO, HI, len(NOMES)), flush=True)
    for n in [*range(LO, HI), *(map(int, sys.argv[sys.argv.index("--mais") + 1:]) if "--mais" in sys.argv else [])]:
        # Primeiro só os testes do trecho; o que passar por eles enfrenta a suíte inteira.
        if n in COMP: rc, out, s = test(WM, 120, n, sem)
        else:
            rc, out, s = test(DIVED + PERTO, 120, n, sem)
            if rc == 0: rc, out, s = test(DIVED, 240, n, sem)
        todos = [(quem, razao) for quem, razao in panicos(out) if quem not in sem]
        caiu = sorted({quem for quem, razao in todos if not re.search(AMBIENTE, razao)})
        amb = sorted({quem for quem, _ in todos} - set(caiu))
        if amb: print("   AMBIENTE", ", ".join(c.split("::")[-1] for c in amb), flush=True)
        # Quem trava também é pego, se antes disso um teste caiu.
        como = "PEGO" if rc != 0 and caiu else "SÓ AMBIENTE" if rc and amb else "TEMPO" if rc is None else "NÃO COMPILOU" if rc and "error" in out and "could not compile" in out else "QUEBROU" if rc else "SOBREVIVEU"
        ruim += como != "PEGO"
        print(f"{como} | {NOMES[n]} | {s:.0f}s | {', '.join(c.split('::')[-1] for c in caiu)}", flush=True)
        for m in re.finditer(r"thread '([\w:]*tests::[\w:]+)'[^\n]* panicked at ([^\n]+):\n((?:[^\n]+\n){1,3})", out):
            if m[1] in sem: continue
            print("   CAIU", m[1].split("::")[-1], "|", m[2], "|", " ".join(m[3].split())[:260], flush=True)
        if como in ("NÃO COMPILOU", "QUEBROU"): print(out[-1500:], flush=True)
finally:
    for f, texto in antes.items(): open(f, "w").write(texto)
print("FIM: %d fora do esperado" % ruim); sys.exit(bool(ruim))
