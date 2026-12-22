# BANCADA. Aplica, testa e desfaz cada mutante, com limite de tempo e resultado separado.
import re, subprocess, sys, time
C, D, W = "lume-dive-core", "lume-dived", "lume-wm"
cfg, saf = "crates/lume-dive-core/src/config.rs", "crates/lume-dive-core/src/safety.rs"
dae, peer = "apps/lume-dived/src/daemon.rs", "apps/lume-dived/src/peer.rs"
brk = "apps/lume-dived/src/brake.rs"
comp, hud = "crates/lume-wm/src/lume_comp.rs", "apps/lume-dive/src/main.rs"
H = "lume-dive"
PR, SC = "crates/lume-wm/src/protocol.rs", "apps/lume-dived/src/scene.rs"
pro, gli = "apps/lume-dived/src/proof.rs", "apps/lume-dived/src/glide.rs"
M = [
 ("bastam os dois sinais velhos", comp, 'NEEDED: [&str; 3] = ["pinned_target", "dive_turn", "pointer_confirmed"];', 'NEEDED: [&str; 2] = ["pinned_target", "dive_turn"];', [W, D]),
 ("liga sem perguntar", dae, "if on && !st.config.enabled {", "if on && false {", [D]),
 ("sem resposta, liga", dae, "Err(_) => Some(NOT_ASKED),", "Err(_) => None,", [D]),
 ("o clique antigo passa por cima do novo", dae, "if st.clicks != click {", "if false && st.clicks != click {", [D]),
 ("conexão nova não é perguntada", dae, "} else if !known && (", "} else if false && !known && (", [D]),
 ("o compositor novo vale pelo velho", dae, "(known, ask) = (false, None);", "ask = None;", [D]),
 ("sem resposta, desliga", dae, "match DiveLeaseClient::can_act_at(&socket).await {", "match DiveLeaseClient::can_act_at(&socket).await.or(Ok::<bool, io::Error>(false)) {", [D]),
 ("sem resposta, age", dae, "        if ask.is_some() {\n            st.deaf = true;", "        if false {\n            st.deaf = true;", [D]),
 ("não pergunta de novo", dae, "ask = Some((Instant::now() + wait, wait));", "ask = Some((Instant::now() + wait * 1000, wait));", [D]),
 ("desliga e não grava", dae, "let saved = st.save_control(&config);\n        st.turn(", "let saved = Ok::<(), io::Error>(());\n        st.turn(", [D]),
 ("desliga sem dizer por quê", dae, "        self.status.off_notice = notice;\n", "        let _ = notice;\n", [D]),
 ("a pergunta parece ação", dae, " && lease.mode != Some(DiveMode::Guide)", "", [D]),
 ("pergunta com controle de agir", comp, 'Self::acquire_at(path, DiveMode::Guide, "lume-dived")', 'Self::acquire_at(path, DiveMode::Act, "lume-dived")', [W, D]),
 ("não devolve o controle da pergunta", comp, "let _ = lease.release().await;", "drop(lease);", [W]),
 ("clique fora encerra o pedido", pro, '"the pointer was over something else than the window of this step",', '"the pointer was over xx",', [D]),
 ("rolagem recusada conta como saída", gli, "on_its_way.fetch_sub(1, Ordering::AcqRel);", "", [D]),
 ("rolagem recusada conta como ato", gli, "            shared.lock().await.did_not_act(before);\n", "            let _ = before;\n", [D]),
 ("rolagem pela metade passa por nada", gli, "if stop == Stop::Astray && !acted {", "if stop == Stop::Astray {", [D]),
 ("clique recusado conta como ato", dae, "    if nothing {\n        shared.lock().await.did_not_act(before);", "    if nothing && false {\n        shared.lock().await.did_not_act(before);", [D]),
 ("o guarda barra a nova tentativa", "apps/lume-dived/src/actions.rs", "} else if !report.missed_whole() {", "} else {", [D]),
 ("parte do passo saiu e ele se repete", "apps/lume-dived/src/actions.rs", " && self.fates == [Fate::Nothing]", "", [D]),
 ("sem número, passa por nada", "apps/lume-dived/src/actions.rs", "Err(NotSent { surely_nothing: true, reason: Some(DiveReason::PointerElsewhere), .. }) =>", "Err(NotSent { reason: Some(DiveReason::PointerElsewhere), .. }) =>", [D]),
 ("sem número, conta como zero", dae, "surely_nothing: refused.counted && ops + typed == 0,", "surely_nothing: ops + typed == 0,", [D]),
 ("as tentativas não acabam", "apps/lume-dived/src/actions.rs", " || self.missed >= MAX_FAILURES {", " {", [D]),
 ("as tentativas zeram quando algo dá certo", "apps/lume-dived/src/actions.rs", "        self.held = 0;\n", "        self.held = 0;\n        self.missed = 0;\n", [D]),
 ("a tentativa não é contada", "apps/lume-dived/src/actions.rs", "st.guard(actor).missed += 1;", "", [D]),
 ("o clique que saiu se repete", dae, "ran.append(&mut pressed);", "pressed.clear();", [D]),
 ("metade encerra o pedido", dae, "== Fate::Nothing || halfway > 0;", "== Fate::Nothing;", [D]),
 ("metade se repete", dae, "take(count + halfway).flatten()", "take(count).flatten()", [D]),
 ("a regra do menu nasce ligada", brk, "POPUP_RULE: bool = false;", "POPUP_RULE: bool = true;", [D]),
 ("desligada, pergunta ao app", brk, "under.filter(|_| st.popup_rule)", "under.filter(|_| st.popup_rule || true)", [D]),
 ("menu listado também é recusado", brk, "if lists != Some(true) {", "if lists != Some(true) || true {", [D]),
 ("app mudo passa", brk, "if lists != Some(true) {", "if lists == Some(false) {", [D]),
 ("o Esc fica preso", brk, '["esc", "escape"].contains(', '["esc"].contains(', [D]),
 ("olhar por cima fica preso", brk, "DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => None,", 'DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => Some("click"),', [D]),
 ("menu de outra janela conta", brk, "and_then(Option::as_ref) != Some(&only.id) ||", "and_then(Option::as_ref).is_none() ||", [D]),
 ("nulo vira ausente", PR, 'deserialize_with = "told", ', "", [D]),
 ("comp sem os sinais aceito", comp, "if !can_all(&answer) {", "if false && !can_all(&answer) {", [W, D]),
 ("basta um dos dois", comp, "NEEDED.into_iter().all(has)", "NEEDED.into_iter().any(has)", [W]),
 ("desligado não barra o pedido", dae, "if !switch::needs_dive_on(&req) {", "if true {", [D]),
 ("modelo aquecido fica", dae, "tokio::join!(pool.rest(), aimer.rest(), eyes.rest());", "let _ = (pool, aimer, eyes);", [D]),
 ("ilegível liga", dae, "if on && st.config.unreadable {", "if false {", [D]),
 ("ligar volta a só olhar", dae, "let mode = self.status.mode;\n        self.allow(", "let mode = DiveMode::Guide;\n        self.allow(", [D]),
 ("um clique liga o arquivo consertado", dae, "return DaemonReply::err(if read_again(&mut st) { READ_AGAIN } else { UNREADABLE });", "if !read_again(&mut st) { return DaemonReply::err(UNREADABLE); }", [D]),
 ("nada que não é entrada pede o controle", brk, "crate::daemon::arm_kill_switch(shared).await?;", "", [D]),
 ("sessão antiga não encerra o pedido", dae, "self.end_what_runs(SIGN_OUT);", "", [D]),
 ("quem age não espera a primeira palavra", dae, "if !st.deaf || !begins_work(req, &st) ||", "if true || !st.deaf || !begins_work(req, &st) ||", [D]),
 ("religado, ouve sem ter ouvido", dae, "        // Nobody listens to lume-comp now: what acts waits for its next word.\n        self.deaf = true;", "", [D]),
 ("a recusa do compositor vira perdi o controle", dae, "if st.may_act(epoch) && !st.turned_away(&err) {\n                st.lose_control();\n            }\n            Err(STOPPED.into())", "if st.may_act(epoch) {\n                st.lose_control();\n            }\n            Err(STOPPED.into())", [D]),
 ("desligar apaga o motivo de antes", dae, "            self.stopped_by.get_or_insert(TURNED_OFF);\n        }\n        self.cancel", "            self.stopped_by = Some(TURNED_OFF);\n        }\n        self.cancel", [D]),
]
def test(args, limit):
    t = time.time()
    # Nunca os testes de integração do lume-dive-core: este roteiro é um deles.
    if "--lib" not in args: args = [*args[:0], *(["--lib"] if C in args or W in args else []), *(["--bins"] if D in args or "lume-dive" in args else []), *args]
    try:
        p = subprocess.run(["cargo", "test", "--no-fail-fast", *args], capture_output=True, text=True, timeout=limit)
        return p.returncode, p.stdout + p.stderr, time.time() - t
    except subprocess.TimeoutExpired as e:
        return None, (e.stdout or b"").decode(errors="replace"), limit
ruim = 0
# Uma rodada por pasta: outra viva mudaria os mesmos arquivos, e o resultado não valeria.
import atexit, fcntl, signal
trava = open("/tmp/d10-mutantes.trava", "w")
try: fcntl.flock(trava, fcntl.LOCK_EX | fcntl.LOCK_NB)
except BlockingIOError: print("OUTRA RODADA VIVA nesta pasta"); sys.exit(3)
arquivos = sorted({f for _, f, *_ in M}); inicio = {f: open(f).read() for f in arquivos}
def intactos(onde):
    mudou = [f for f in arquivos if open(f).read() != inicio[f]]
    if mudou: print("MEXERAM NA PASTA", onde, mudou); sys.exit(4)
if "--ensaio" in sys.argv:
    for n, f, a, b, _ in M: print(open(f).read().count(a), n)
    sys.exit()
import socket, pathlib
print("COMMIT", pathlib.Path("COMMIT-ENTREGA").read_text().strip(), "em", socket.gethostname(), time.strftime("%d/%m %H:%M:%S"), flush=True)
rc, out, s = test(["-p", C, "-p", D, "-p", W, "-p", "lume-dive", "--lib", "--bins", "--test", "no_session"], 1500)
print("SUÍTE", rc, f"{s:.0f}s", *re.findall(r"^(?:     Running .*|test result.*|test .*FAILED|error.*)$", out, re.M), sep="\n  ", flush=True); ruim += rc != 0
if rc: print(out[-6000:]); sys.exit(1)
rc, out, s = test(["-p", D, "a_dive_turned_on_under_other_safety_rules_comes_up_off_until_the_click"], 900)
print("PELO NOME", rc, *re.findall(r"^(?:running 1 test|test daemon.*)$", out, re.M), f"{s:.0f}s", flush=True); ruim += rc != 0
for n, f, a, b, pk in M:
    intactos(n); antes = inicio[f]; assert antes.count(a) == 1, (n, antes.count(a))
    open(f, "w").write(antes.replace(a, b))
    try: rc, out, s = test([x for p in pk for x in ("-p", p)], 120)
    finally:
        mexeram = open(f).read() != antes.replace(a, b)
        open(f, "w").write(antes)
    if mexeram: print("MEXERAM NA PASTA durante", n); sys.exit(4)
    caiu = sorted(set(re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M)))
    como = "PEGO" if rc and caiu else "TEMPO" if rc is None else "NÃO COMPILOU" if rc else "SOBREVIVEU"
    ruim += como != "PEGO"
    print(f"{como} | {n} | {s:.0f}s | {', '.join(c.split('::')[-1] for c in caiu)}", flush=True)
    if como == "NÃO COMPILOU": print("\n".join(re.findall(r"^error.*$", out, re.M)[:4]), flush=True)
sys.exit(bool(ruim))
