# BANCADA. Aplica, testa e desfaz cada mutante, com limite de tempo e resultado separado.
import re, subprocess, sys, time
C, D, W = "lume-dive-core", "lume-dived", "lume-wm"
cfg, saf = "crates/lume-dive-core/src/config.rs", "crates/lume-dive-core/src/safety.rs"
dae, peer = "apps/lume-dived/src/daemon.rs", "apps/lume-dived/src/peer.rs"
comp, hud = "crates/lume-wm/src/lume_comp.rs", "apps/lume-dive/src/main.rs"
H = "lume-dive"
M = [
 ("comp sem os sinais aceito", comp, "if !can_all(&answer) {", "if false && !can_all(&answer) {", [W, D]),
 ("basta pinned_target", comp, 'pub const NEEDED: [&str; 2] = ["pinned_target", "dive_turn"];', 'pub const NEEDED: [&str; 1] = ["pinned_target"];', [W]),
 ("basta dive_turn", comp, 'pub const NEEDED: [&str; 2] = ["pinned_target", "dive_turn"];', 'pub const NEEDED: [&str; 1] = ["dive_turn"];', [W]),
 ("basta um dos dois", comp, "NEEDED.into_iter().all(has)", "NEEDED.into_iter().any(has)", [W]),
 ("UpdateConfig liga", cfg, "self.enabled &= own.enabled;", "", [C, D]),
 ("SetControl de qualquer um", peer, "R::SetControl { .. }", "R::Stop", [D]),
 ("a versão não conta", cfg, "if config.enabled && config.enabled_for != Some(SAFETY_VERSION) {", "if false {", [C, D]),
 ("o arquivo não é corrigido", cfg, 'if file.get("enabled") != Some(&json!(true)) || ', "if true || ", [C, D]),
 ("desligado não barra o pedido", dae, "if !switch::needs_dive_on(&req) {", "if true {", [D]),
 ("modelo aquecido fica", dae, "tokio::join!(pool.rest(), aimer.rest(), eyes.rest());", "let _ = (pool, aimer, eyes);", [D]),
 ("desligado, fala", dae, "if !st.config.enabled || !st.voice_ready", "if !st.voice_ready", [D]),
 ("ilegível vira padrão", cfg, "Stored::Unreadable => return Self { unreadable: true, ..Self::default() },", "Stored::Unreadable => Self::default(),", [C, D]),
 ("ilegível é sobrescrito", cfg, "if matches!(stored(path), Stored::Unreadable) {", "if false {", [C, D]),
 ("ilegível conta como ausente", cfg, "        Err(_) => return Stored::Unreadable,", "        Err(_) => return Stored::Absent,", [C]),
 ("ajuste do HUD passa por cima do ilegível", dae, "            if st.config.unreadable {", "            if false {", [D]),
 ("ilegível liga", dae, "if on && st.config.unreadable && !read_again(&mut st) {", "if false {", [D]),
 ("clica na própria janela", dae, "names.iter().any(|n| is_own_window(n)) || shows_settings_file", "shows_settings_file", [D]),
 ("clica com dive.json no título", dae, " || shows_settings_file(&w.title)", "", [D]),
 ("clica na pasta lumeos", dae, " || shows_settings_folder(&w.app_id, &w.title)", "", [D]),
 ("digita o caminho", dae, "DiveInputOp::TypeText { text } if is_settings_file(text)", "DiveInputOp::TypeText { text } if is_settings_file(text) && false", [D]),
 ("skydive.json conta", saf, "!dot && !title[..at].ends_with(part) && ", "!dot && ", [C]),
 ("ligar volta a só olhar", dae, "let mode = st.status.mode;", "let mode = DiveMode::Guide;", [D]),
 ("atalho inicia o desativado", hud, 'state.starts_with("disabled") || ', "", [H]),
 ("atalho inicia o desconhecido", hud, "(!known).then_some(NO_SERVICE)", "None", [H]),
 ("serviço travado passa por ligado", hud, '["active", "activating"].contains(state)', '!state.is_empty() || ["active"].contains(state)', [H]),
 ("botão mente o modo", hud, 'DiveMode::Act => "Turn on: it clicks and types for you"', 'DiveMode::Act => "Turn on: it only looks "', [H]),
 ("oferece ligar sem o daemon", hud, "let off = self.daemon_connected && !self.config.enabled;", "let off = !self.config.enabled;", [H]),
 ("sem modo salvo, age", cfg, 'Stored::Read(file, config) if !file.contains_key("default_mode") =>', 'Stored::Read(file, config) if file.is_empty() && false =>', [C]),
 ("ilegível volta agindo", cfg, "return Self { unreadable: true, default_mode: DiveMode::Guide,", "return Self { unreadable: true, default_mode: DiveMode::Act,", [C]),
 ("sem arquivo, age", cfg, "Stored::Absent => Self { default_mode: DiveMode::Guide,", "Stored::Absent => Self { default_mode: DiveMode::Act,", [C]),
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
    try: rc, out, s = test([x for p in pk for x in ("-p", p)], 480)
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
