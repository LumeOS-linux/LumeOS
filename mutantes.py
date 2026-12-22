# BANCADA. Aplica, testa e desfaz cada mutante, com limite de tempo e resultado separado.
import re, subprocess, sys, time
C, D, W = "lume-dive-core", "lume-dived", "lume-wm"
cfg, saf = "crates/lume-dive-core/src/config.rs", "crates/lume-dive-core/src/safety.rs"
dae, peer = "apps/lume-dived/src/daemon.rs", "apps/lume-dived/src/peer.rs"
brk = "apps/lume-dived/src/brake.rs"
par, prt = "apps/lume-dived/src/parts.rs", "crates/lume-wm/src/part.rs"
a11 = "apps/lume-dived/src/a11y.rs"
act = "apps/lume-dived/src/actions.rs"
comp, hud = "crates/lume-wm/src/lume_comp.rs", "apps/lume-dive/src/main.rs"
H = "lume-dive"
PR, SC = "crates/lume-wm/src/protocol.rs", "apps/lume-dived/src/scene.rs"
pro, gli = "apps/lume-dived/src/proof.rs", "apps/lume-dived/src/glide.rs"
M = [
 ("em espera grava desligado", dae, "DiveConfig { enabled: self.config.enabled || self.held.is_some(), ..self.config.clone() }", "self.config.clone()", [D]),
 ("compositor antigo grava desligado", dae, "        let first = st.held.replace(held).is_none();\n", "        let first = st.held.replace(held).is_none();\n        let _ = st.save_control(&DiveConfig { enabled: false, ..st.config.clone() });\n", [D]),
 ("não volta sozinho", par, "                None => return release(&shared).await,", "                None => return,", [D]),
 ("barra nova já é antiga", par, "bar.is_some_and(|age| age >= TELLS_WITHIN)", "bar.is_some()", [D]),
 ("barra muda é esperada para sempre", par, "bar.is_some_and(|age| age >= TELLS_WITHIN)", "bar.is_some_and(|_| false)", [D]),
 ("Settings antigo passa", par, "} else if settings_old {", "} else if false && settings_old {", [D]),
 ("painel antigo passa", par, "} else if window_old {", "} else if false && window_old {", [D]),
 ("sem marca passa por novo", par, "file.try_exists().unwrap_or(true) && !can(file, what)", "file.try_exists().unwrap_or(true) && false && !can(file, what)", [D]),
 ("barra que cai para o Dive", par, "    look().filter(|held| *held != Held::WaitsForBar)", "    look()", [D]),
 ("espera da barra atrasa a acessibilidade", par, "        if held == Held::WaitsForBar {\n            // The apps", "        if false {\n            // The apps", [D]),
 ("parte antiga liga a acessibilidade", par, "        if held == Held::WaitsForBar {\n            // The apps", "        if true {\n            // The apps", [D]),
 ("o clique liga com parte antiga", dae, "Ok(true) => crate::parts::at_the_click().and_then(Held::notice),", "Ok(true) => None,", [D]),
 ("desligar em espera não vale", dae, "    st.held = None;\n    st.turn(config, notice);", "    st.turn(config, notice);", [D]),
 ("sim das regras de antes vale", cfg, "pub const SAFETY_VERSION: u32 = 2;", "pub const SAFETY_VERSION: u32 = 1;", [C, D]),
 ("qualquer sim vale", cfg, "if config.enabled && config.enabled_for != Some(SAFETY_VERSION) {", "if config.enabled && config.enabled_for.is_none() {", [C, D]),
 ("quem pede não lê a parte", dae, "st.held.map_or_else(|| switch::refusal(&req), Held::says)", "switch::refusal(&req)", [D]),
 ("painel oferece ligar em espera", hud, "self.off_text().is_some() && self.status.held.is_none() &&", "self.off_text().is_some() &&", [H]),
 ("daemon antigo passa calado", hud, "self.daemon_connected && self.status_heard && !self.status.tells_parts.0", "false", [H]),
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
PERTO = ["parts::", "accessibility", "peer::", "another_comp", "hidden_menu", "at_the_start", "older_", "the_whole_request", "turning_", "first_click_on", "settings_", "what_acts_right", "esc_twice", "on_a_locked", "a_dive_turned", "a_shortcut_shows", "off_nothing", "::menus::"]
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
