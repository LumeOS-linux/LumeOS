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
 ("não espera o menu sumir", brk, "Some(_) if st.escaped == Escaped::Just && since.elapsed() < MENU_GONE_WITHIN => {", "Some(_) if false => {", [D]),
 ("não sumiu, e o clique sai", brk, "                        st.escaped = Escaped::Stayed(of);\n                        return Err(MENU_STAYED.into());", "                        st.escaped = Escaped::Stayed(of);", [D]),
 ("o segundo clique sai", brk, "Some(_) if stayed => return Err(MENU_STAYED.into()),", "Some(_) if stayed => {}", [D]),
 ("o segundo clique espera de novo", brk, "st.escaped = Escaped::Stayed(of);", "let _ = of;", [D]),
 ("menu de outra janela ainda segura", brk, "Escaped::Stayed(of) if Some(of) == open.as_ref()", "Escaped::Stayed(_) if open.is_some()", [D]),
 ("sem menu, espera", brk, "                    // It is gone, or there is another one, which something else opened.\n                    _ => {", "                    None if since.elapsed() < MENU_GONE_WITHIN => { drop(st); tokio::time::sleep(Duration::from_millis(10)).await; asked = Instant::now(); continue; }\n                    _ => {", [D]),
 ("outro Esc é barrado", brk, "Action::Input { ops, .. } if !escapes(ops)) && may_go", "Action::Input { .. }) && may_go", [D]),
 ("espera sem Esc", dae, "{ crate::brake::Escaped::Just } else { crate::brake::Escaped::No }", "{ crate::brake::Escaped::Just } else { crate::brake::Escaped::Just }", [D]),
 ("o Esc não é lembrado", dae, "{ crate::brake::Escaped::Just } else { crate::brake::Escaped::No }", "{ crate::brake::Escaped::No } else { crate::brake::Escaped::No }", [D]),
 ("Esc com outra tecla conta", brk, "matches!(&keys[..], [key] if", "matches!(&keys[..], [.., key] if", [D]),
 ("parar não corta a espera", brk, "if !escapes(ops)) && may_go(&st, epoch).is_ok() {", "if !escapes(ops)) {", [D]),
 ("espera demais", brk, "MENU_GONE_WITHIN: Duration = Duration::from_millis(300);", "MENU_GONE_WITHIN: Duration = Duration::from_secs(20);", [D]),
 ("o menu que ficou encerra o pedido", "apps/lume-dived/src/actions.rs", '"a menu is open over the window, and the Escape', '"one menu is open over the window, and the Escape', [D]),
 ("na partida, não pede a acessibilidade", dae, "        match SceneClient::enable_session_accessibility().await {", "        match Ok::<(), String>(()) {", [D]),
 ("a acessibilidade espera o compositor", dae, "    let mut flag = std::pin::pin!(flag);\n", "    while shared.lock().await.deaf { tokio::time::sleep(Duration::from_millis(5)).await; }\n    let mut flag = std::pin::pin!(flag);\n", [D]),
 ("compositor antigo na partida fica ligado", dae, "Ok(false) => return turn_off_for_update(shared).await,", "Ok(false) => known = true,", [D]),
 ("sem compositor na partida, desliga", dae, "    let mut known = false;\n    loop {", "    let mut known = false;\n    if rx.hear().await.is_none() || DiveLeaseClient::can_act_at(&shared.lock().await.comp.socket_path().to_path_buf()).await.is_err() { return turn_off_for_update(shared).await; }\n    loop {", [D]),
 ("sim antigo vale na partida", cfg, "if config.enabled && config.enabled_for != Some(SAFETY_VERSION) {", "if false {", [C, D]),
]
def test(args, limit):
    t = time.time()
    # Nunca os testes de integração do lume-dive-core: este roteiro é um deles.
    if "--lib" not in args and "--bin" not in args: args = [*args[:0], *(["--lib"] if C in args or W in args else []), *(["--bins"] if D in args or "lume-dive" in args else []), *args]
    try:
        p = subprocess.run(["cargo", "test", "--no-fail-fast", *args], capture_output=True, text=True, timeout=limit)
        return p.returncode, p.stdout + p.stderr, time.time() - t
    except subprocess.TimeoutExpired as e:
        return None, (e.stdout or b"").decode(errors="replace"), limit
ruim = 0; LO, HI = 0, 18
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
if rc: print("\n".join(re.findall(r"^thread .*panicked at.*(?:\n.*){4}", out, re.M))); print(out[-3000:]); sys.exit(1)
PERTO = ["another_comp", "hidden_menu", "at_the_start", "older_", "the_whole_request", "turning_", "first_click_on", "settings_", "what_acts_right", "esc_twice", "on_a_locked", "a_dive_turned", "a_shortcut_shows", "off_nothing", "::menus::"]
print("LOTE %d a %d de %d" % (LO, HI, len(M)), flush=True)
rc, out, s = test(["-p", D, "--bin", "lume-dived", "--", *PERTO], 300)
print("TRECHO SEM DEFEITO", rc, f"{s:.0f}s", *re.findall(r"^test result.*$", out, re.M), flush=True)
if rc: print(out[-3000:]); sys.exit(1)
for n, f, a, b, pk in M[LO:HI]:
    intactos(n); antes = inicio[f]; assert antes.count(a) == 1, (n, antes.count(a))
    open(f, "w").write(antes.replace(a, b))
    try:
        # Primeiro só os testes do trecho; o que passar por eles enfrenta a suíte inteira.
        rc, out, s = test(["-p", D, "--bin", "lume-dived", "--", *PERTO], 120) if D in pk else (0, "", 0)
        if rc == 0: rc, out, s = test([x for p in pk for x in ("-p", p)], 240)
    finally:
        mexeram = open(f).read() != antes.replace(a, b)
        open(f, "w").write(antes)
    if mexeram: print("MEXERAM NA PASTA durante", n); sys.exit(4)
    caiu = sorted(set(re.findall(r"^test (\S+) \.\.\. FAILED", out, re.M)))
    como = "PEGO" if rc and caiu else "TEMPO" if rc is None else "NÃO COMPILOU" if rc else "SOBREVIVEU"
    ruim += como != "PEGO"
    print(f"{como} | {n} | {s:.0f}s | {', '.join(c.split('::')[-1] for c in caiu)}", flush=True)
    # Por que cada teste caiu: a afirmação que não valeu, com os dois lados.
    for m in re.finditer(r"^thread '([^']+)'[^\n]* panicked at ([^\n]+):\n((?:[^\n]+\n){1,3})", out, re.M):
        print("   CAIU", m[1].split("::")[-1], "|", m[2], "|", " ".join(m[3].split())[:260], flush=True)
    if como == "NÃO COMPILOU": print("\n".join(re.findall(r"^error.*$", out, re.M)[:4]), flush=True)
sys.exit(bool(ruim))
