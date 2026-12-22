# BANCADA. Aplica, testa e desfaz cada mutante, com limite de tempo e resultado separado.
import re, subprocess, sys, time
C, D, W = "lume-dive-core", "lume-dived", "lume-wm"
cfg, saf = "crates/lume-dive-core/src/config.rs", "crates/lume-dive-core/src/safety.rs"
dae, peer = "apps/lume-dived/src/daemon.rs", "apps/lume-dived/src/peer.rs"
M = [
 ("comp velho aceito", "crates/lume-wm/src/lume_comp.rs", "if counts { Ok(())", "if counts || true { Ok(())", [W, D]),
 ("UpdateConfig liga", cfg, "enabled: enabled && own.enabled,", "enabled,", [C, D]),
 ("SetControl de qualquer um", peer, " | R::SetControl { .. } | R::Grant", " | R::Grant", [D]),
 ("a versão não conta", cfg, "if config.enabled && config.enabled_for != Some(SAFETY_VERSION) {", "if false {", [C, D]),
 ("o arquivo não é corrigido", cfg, 'if file.get("enabled") != Some(&json!(true)) || ', "if true || ", [C, D]),
 ("desligado não barra o pedido", dae, "if !switch::needs_dive_on(&req) {", "if true {", [D]),
 ("modelo aquecido fica", dae, "tokio::join!(pool.rest(), aimer.rest(), eyes.rest());", "let _ = (pool, aimer, eyes);", [D]),
 ("um clique dá tudo", cfg, "let may = |what| granted == Some(what);", "let may = |_what| granted.is_some();", [C, D]),
 ("gerenciador de arquivos aceito", saf, "PARTS.iter().any(|part| name.contains(part)) || name.split(|c: char| !c.is_alphanumeric()).any(|word| WORDS.contains(&word))\n}\n\n/// Why the Dive leaves", "let _ = (PARTS, WORDS, name);\n    false\n}\n\n/// Why the Dive leaves", [C, D]),
 ("diálogo aceito", dae, "dialog_refusal(shared, target.as_deref(), ops).await", "dialog_refusal(shared, target.as_deref(), &[]).await", [D]),
 ("sem a camada do portal", dae, "if SceneClient::portal_programs().await.is_none_or(|programs| comes_from(window.pid, &programs)) {", "if false {", [D]),
 ("erro do barramento ignorado", "apps/lume-dived/src/scene.rs", "matches!(answer, Err(zbus::fdo::Error::NameHasNoOwner(_)))", "answer.is_err()", [D]),
 ("sem a última conferência", dae, "Ok(now) => (now.target != target).then(|| ANOTHER_IN_FRONT.to_string()),\n            Err(why) => Some(why),", "_ => None,", [D]),
 ("lote sem olhar de novo", dae, "update_wm_state(&mut *shared.lock().await, now);\n            }\n        }", "let _ = now;\n            }\n        }", [D]),
 ("lote enviado aos pedaços", dae, "    Brake::admit(shared, &Action::Input(ops)).await?;\n", "", [D]),
 ("atalhos de arquivo aceitos", dae, "if handles_files(keys) => return", "if handles_files(keys) && false => return", [D]),
 ("true antigo de keep_pictures vale", cfg, "config.keep_pictures &= config.keep_pictures_for == Some(SAFETY_VERSION);", "", [C]),
]
def test(args, limit):
    t = time.time()
    # Nunca os testes de integração do lume-dive-core: este roteiro é um deles.
    if "--lib" not in args: args = [*args[:0], *(["--lib"] if C in args or W in args else []), *(["--bins"] if D in args else []), *args]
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
