# BANCADA. Aplica, testa e desfaz cada mutante, com limite de tempo e resultado separado.
import re, subprocess, sys, time
C, D, W = "lume-dive-core", "lume-dived", "lume-wm"
cfg, saf = "crates/lume-dive-core/src/config.rs", "crates/lume-dive-core/src/safety.rs"
dae, peer = "apps/lume-dived/src/daemon.rs", "apps/lume-dived/src/peer.rs"
comp, hud = "crates/lume-wm/src/lume_comp.rs", "apps/lume-dive/src/main.rs"
H = "lume-dive"
M = [
 ("skydive.json conta", saf, "!dot && !title[..at].ends_with(part) && ", "!dot && ", [C]),
 ("digita o caminho", dae, "DiveInputOp::TypeText { text } if is_settings_file(text)", "DiveInputOp::TypeText { text } if is_settings_file(text) && false", [D]),
 ("a janela da chave aparece", saf, "        || shows_key_file(&title_lower)\n", "", [C]),
 ("skydive-gemini.key conta", saf, "any(|(at, _)| !title[..at].ends_with(part))", "any(|(at, _)| at < usize::MAX || title[..at].ends_with(part))", [C]),
 ("digita o nome da chave", saf, "name.starts_with(KEY_FILE)", "name.is_empty() && name.starts_with(KEY_FILE)", [C]),
 ("só o nome exato da chave", saf, "name.starts_with(KEY_FILE)", "name == KEY_FILE", [C]),
 ("frase com o caminho da chave conta", saf, "if !text.contains(' ') && text.rsplit", "if text.rsplit", [C]),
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
