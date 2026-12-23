# BANCADA. Aplica, testa e desfaz cada mutante, com limite de tempo e resultado separado.
import re, subprocess, sys, time
C, D, W = "lume-dive-core", "lume-dived", "lume-wm"
cfg, saf = "crates/lume-dive-core/src/config.rs", "crates/lume-dive-core/src/safety.rs"
dae, peer = "apps/lume-dived/src/daemon.rs", "apps/lume-dived/src/peer.rs"
brk = "apps/lume-dived/src/brake.rs"
act = "apps/lume-dived/src/actions.rs"
comp, hud = "crates/lume-wm/src/lume_comp.rs", "apps/lume-dive/src/main.rs"
H = "lume-dive"
PR, SC = "crates/lume-wm/src/protocol.rs", "apps/lume-dived/src/scene.rs"
pro, gli = "apps/lume-dived/src/proof.rs", "apps/lume-dived/src/glide.rs"
# Todos os defeitos entram numa compilação só, cada um atrás de `mu(n)`; a rodada escolhe um por D10_MUT.
NOMES = ['volta com o Dive ligado', 'dono do menu com foco em outra', 'N1: o menu fecha e nada se perdoa']
COMP = set()
E = [
 ("apps/lume-dived/src/a11y.rs", "    if shared.lock().await.config.enabled {\n        return DaemonReply::err(DIVE_IS_ON);", "    if !crate::mu(0) && shared.lock().await.config.enabled {\n        return DaemonReply::err(DIVE_IS_ON);"),
 (brk, "if in_front(wm).is_some() { None } else { wm.windows", "if !crate::mu(1) && in_front(wm).is_some() { None } else { wm.windows"),
 (dae, "    if menu(&st.wm_state) && !menu(&wm) {", "    if !crate::mu(2) && menu(&st.wm_state) && !menu(&wm) {"),
]
MU = """
/// BANCADA: o defeito desta rodada.
pub(crate) fn mu(n: u32) -> bool {
    static QUAL: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *QUAL.get_or_init(|| std::env::var("D10_MUT").ok().and_then(|n| n.parse().ok())) == Some(n)
}
"""
RAIZ = ["apps/lume-dived/src/main.rs"]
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

print("COMMIT", pathlib.Path("COMMIT-ENTREGA").read_text().strip(), "em", socket.gethostname(), time.strftime("%d/%m %H:%M:%S"), flush=True)
PERTO = ["another_comp", "hidden_menu", "at_the_start", "older_", "the_whole_request", "turning_", "first_click_on", "settings_", "what_acts_right", "esc_twice", "on_a_locked", "a_dive_turned", "a_shortcut_shows", "off_nothing", "::menus::", "esc_between"]
DIVED, WM = ["-p", D, "--bin", "lume-dived", "--"], ["-p", W, "--lib", "--"]
OUTRO = WM
AMBIENTE = r"Os \{ code:|os error \d|Text file busy|No such file|Address already in use|Too many open files"
SEMPRE = {'a_request_that_breaks_off_leaves_no_lease_behind', 'a_turn_that_breaks_off_gives_the_controls_back_and_says_so', 'however_a_task_loses_the_lease_the_turn_ends'}
ruim = 0; antes = {f: open(f).read() for f in {f for f, *_ in E} | set(RAIZ)}
try:
    for f, texto in planta().items(): open(f, "w").write(texto)
    rc, out, s = test(DIVED, 900)
    print("SEM DEFEITO INTEIRO", rc, f"{s:.0f}s", *re.findall(r"^test result.*$", out, re.M), flush=True)
    if rc: print(out[-3000:]); ruim += 1
    # Inteira, sem parar no primeiro que cai: quem pega cada defeito?
    for n, nome in enumerate(NOMES):
        rc, out, s = test(DIVED + ["--nocapture"], 300, n)
        quem = sorted({q.split("::")[-1] for q, _ in panicos(out)} - SEMPRE)
        ruim += not quem
        print("PEGO" if quem else "SOBREVIVEU", "|", nome, "|", f"{s:.0f}s", "|", ", ".join(quem), flush=True)
    # O teste que caiu duas vezes sem culpa do defeito, sozinho e com a máquina cheia.
    T = "a_batch_that_waits_when_esc_comes_does_not_go_after_it"
    fogo = []
    for carga in (0, 1):
        if carga: fogo = [subprocess.Popen(["timeout", "220", "sh", "-c", "while :; do :; done"]) for _ in range(3 * (os.cpu_count() or 2))]
        caiu = k = 0; ate = time.time() + 180
        while k < 150 and time.time() < ate:
            k += 1
            rc, out, s = test(DIVED + [T, "--nocapture"], 60)
            if rc:
                caiu += 1
                if caiu <= 5: print("   CAIU", " ".join(re.sub(r"\s+", " ", x) for x in re.findall(r"panicked at [^\n]+\n(?:[^\n]+\n){1,4}", out))[:1200] or out[-600:], flush=True)
        print("REPETE", "com carga" if carga else "sozinho", k, "vezes, caiu", caiu, flush=True)
finally:
    for p in globals().get("fogo", []): p.kill()
    for f, texto in antes.items(): open(f, "w").write(texto)
print("FIM: %d fora do esperado" % ruim); sys.exit(bool(ruim))
