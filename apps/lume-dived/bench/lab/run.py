#!/usr/bin/env python3
"""End-to-end gate for Lume Dive: a spoken request in, the right effect on a real page out.

Each case gets a private, invisible desktop: headless weston -> nested lume-comp -> real
browser -> lume-dived with a fake microphone. Nothing touches the user's session, and
/dev/uinput is masked so no click can escape.

    run.py                      all cases
    run.py ff-search cv-note    only these
    run.py --comp ~/.local/bin/lume-comp     against another compositor build

Exits 1 when a case misses its effect or a latency budget. Every result is appended to
~/.local/state/lumeos/dive/bench.jsonl, so two builds can be compared.
"""
import argparse, concurrent.futures as cf, contextlib, glob, json, os, pathlib, shutil, signal, socket
import subprocess, sys, tempfile, time, urllib.request

HERE = pathlib.Path(__file__).resolve().parent
HOME = pathlib.Path.home()
STATE = HOME / ".local/state/lumeos/dive"
CACHE = HOME / ".cache/lume-dive-bench"
KEYS = {
    "OPENAI_API_KEY": HOME / ".config/lumeos/openai.key",
    "ELEVENLABS_API_KEY": HOME / ".config/mt/elevenlabs.key",
}
SAY = {
    "search": "Pesquisa webcam na busca dessa loja aqui.",
    "account": "Clica em criar a sua conta.",
    "note": "Clica no botão azul de nova nota.",
}
# name: (browser, sentence, text the window title must start with, ms allowed from the end of
# speech to the first input)
CASES = {
    "ff-search": ("firefox", "search", "SEARCH:webcam", 2000),
    "ch-search": ("chrome", "search", "SEARCH:webcam", 2000),
    "ff-account": ("firefox", "account", "CLICK:conta", 2000),
    "ch-account": ("chrome", "account", "CLICK:conta", 2000),
    # Electron hosts the page in a view that answers hit tests for the whole window.
    "el-note": ("electron", "note", "CLICK:nota", 2000),
    "el-search": ("electron", "search", "SEARCH:webcam", 2000),
    "ff-note": ("firefox", "note", "CLICK:nota", 2000),
    # Chrome without its accessibility tree: only the visual specialist can find the target.
    "cv-note": ("chrome-blind", "note", "CLICK:nota", 4000),
}
# Same 613 elements as the full mode on a heavy page, at 44 instead of 25 frames per second.
TREE = "--force-renderer-accessibility=basic"
ELECTRON = next((e for e in sorted(glob.glob("/usr/lib/electron*/electron"), reverse=True)), None)
FIREFOX_PREFS = """
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("termsofuse.bypassNotification", true);
"""


def voice(name):
    """Speech for a sentence, synthesized once and cached outside the repository."""
    path = CACHE / f"{name}.pcm"
    if not path.exists():
        CACHE.mkdir(parents=True, exist_ok=True)
        request = urllib.request.Request(
            "https://api.elevenlabs.io/v1/text-to-speech/21m00Tcm4TlvDq8ikWAM?output_format=pcm_24000",
            json.dumps({"text": SAY[name], "model_id": "eleven_multilingual_v2"}).encode(),
            {"xi-api-key": KEYS["ELEVENLABS_API_KEY"].read_text().strip(), "Content-Type": "application/json"},
        )
        path.write_bytes(urllib.request.urlopen(request, timeout=30).read())
    return path


def until(check, seconds, step=0.2):
    deadline = time.time() + seconds
    while time.time() < deadline:
        if value := check():
            return value
        time.sleep(step)
    return None


def title(runtime):
    """Title of the first window, straight from the nested compositor."""
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(2)
            s.connect(f"{runtime}/lume-comp.sock")
            s.sendall(b'{"op":"snapshot"}\n')
            return json.loads(s.makefile().readline())["state"]["windows"][0]["title"]
    except (OSError, LookupError, ValueError):
        return ""


def browser_command(kind, root):
    url = (HERE / "shop.html").as_uri()
    if kind == "firefox":
        profile = root / "firefox"
        profile.mkdir()
        (profile / "user.js").write_text(FIREFOX_PREFS)
        return ["firefox", "--no-remote", "--profile", str(profile), url]
    if kind == "electron":
        return [ELECTRON, "--ozone-platform=wayland", TREE, f"--user-data-dir={root / 'electron'}", url]
    flags = ["--ozone-platform=wayland", "--no-first-run", "--password-store=basic", "--no-proxy-server"]
    if kind == "chrome":
        flags.append(TREE)
    return ["google-chrome-stable", *flags, f"--user-data-dir={root / 'chrome'}", url]


@contextlib.contextmanager
def desktop(name, comp, width=1600, height=1000, fill=False):
    """A private headless session: weston, accessibility bus and a nested lume-comp.

    Yields `(root, env, start)`. With `fill`, lume-comp's only output takes the whole size. Must already run inside its own D-Bus session (`jail`).
    """
    root = pathlib.Path(tempfile.mkdtemp(prefix=f"dive-lab-{name}-"))
    runtime, config, state = root / "run", root / "config", root / "state"
    for d in (runtime, config / "lumeos", state):
        d.mkdir(parents=True, mode=0o700)
    if (cfg := HOME / ".config/lumeos/dive.json").exists():
        shutil.copy(cfg, config / "lumeos")
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "LUME_COMP_SOCK")}
    env |= {
        "XDG_RUNTIME_DIR": str(runtime), "XDG_CONFIG_HOME": str(config), "XDG_STATE_HOME": str(state),
        "LUME_DIVE_SOCK": f"{runtime}/lume-dive.sock", "GTK_USE_PORTAL": "0", "MOZ_ENABLE_WAYLAND": "1",
        "PATH": f"{HERE / 'bin'}:{os.environ['PATH']}",
    }
    started = []

    def start(cmd, log, **extra):
        out = open(root / f"{log}.log", "wb")
        started.append(subprocess.Popen(cmd, env=env | extra, stdin=subprocess.DEVNULL, stdout=out, stderr=out))
        return started[-1]

    try:
        shell = ["--shell=kiosk"] if fill else []
        start(["weston", "--backend=headless", *shell, "--renderer=gl", "--socket=outer", f"--width={width}", f"--height={height}"], "weston")
        until((runtime / "outer").exists, 5)
        start(["/usr/lib/at-spi-bus-launcher", "--launch-immediately"], "a11y")
        start([comp], "comp", WAYLAND_DISPLAY="outer", COSMIC_BACKEND="winit")
        if not until(lambda: (runtime / "lume-comp.sock").exists() and (runtime / "wayland-1").exists(), 8):
            raise RuntimeError("lume-comp did not start")
        env["WAYLAND_DISPLAY"] = "wayland-1"
        bus = ["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method"]
        address = until(lambda: subprocess.run([*bus, "org.a11y.Bus.GetAddress"], env=env, capture_output=True, text=True).stdout, 4)
        address = (address or "").strip().removeprefix("('").removesuffix("',)")
        start(["/usr/lib/at-spi2-registryd"], "registry", AT_SPI_BUS_ADDRESS=address, DBUS_SESSION_BUS_ADDRESS=address)
        subprocess.run([*bus, "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>"], env=env, capture_output=True)
        yield root, env, start
    finally:
        for p in reversed(started):
            p.terminate()
        time.sleep(0.4)
        for p in started:
            if p.poll() is None:
                p.kill()


def inside(name, comp, dived):
    """Runs one case. Already inside a private D-Bus session with /dev/uinput masked."""
    kind, sentence, expected, budget = CASES[name]
    result, root = {"case": name, "ok": False}, None
    try:
        with desktop(name, comp) as (root, env, start):
            env["UTTER"] = str(CACHE / f"{sentence}.pcm")
            runtime, state = root / "run", root / "state"

            def scene_ready():
                out = subprocess.run([dived, "--scene"], env=env, capture_output=True, text=True).stdout
                return "Loja Teste" in out.partition("\n")[0]

            start(browser_command(kind, root), "browser")
            if not until(scene_ready, 14, 0.3):
                raise RuntimeError("the page did not open")
            time.sleep(0.8)
            start([dived], "dived", **{k: p.read_text().strip() for k, p in KEYS.items()})
            until((runtime / "lume-dive.sock").exists, 4)
            time.sleep(2)
            subprocess.run([dived, "--voice-toggle"], env=env, capture_output=True)
            # A turn is over when its summary is written; a wrong click can still come after the right one.
            events = lambda: [json.loads(l) for f in glob.glob(f"{state}/lumeos/dive/trace-*.jsonl") for l in open(f)]
            until(lambda: any(e["ev"] == "turn.summary" and e.get("heard") for e in events()), 14, 0.3)
            turns = [e for e in events() if e["ev"] == "turn.summary" and e.get("heard")]
            turn = turns[0] if turns else {}
            result |= {k: turn.get(k) for k in ("heard", "to_first_tool_ms", "to_first_input_ms", "to_first_reply_ms", "errors")}
            result |= {"title": title(runtime)[:60], "calls": len(turn.get("tools") or []), "methods": [a["method"] or "not found" for a in turn.get("aims") or []]}
            late = (turn.get("to_first_input_ms") or 1e9) > budget
            right = result["title"].startswith(expected)
            result |= {"ok": right and not late, "why": "" if right and not late else "too slow" if right else f"expected {expected}"}
    except Exception as err:  # a broken lab must be reported as a failed case, not hide the others
        result["why"] = str(err)
    if root and result["ok"]:
        shutil.rmtree(root, ignore_errors=True)
    elif root:
        result["logs"] = str(root)
    print("RESULT " + json.dumps(result, ensure_ascii=False))


def jail(script, *args):
    """Command that runs a lab script in a private D-Bus session, away from the real input devices."""
    return ["bwrap", "--dev-bind", "/", "/", "--bind", "/dev/null", "/dev/uinput", "--die-with-parent", "--unshare-pid",
            "--proc", "/proc", "dbus-run-session", "--", sys.executable, str(script), *args]


def outside(name, comp, dived):
    cmd = jail(__file__, "--inside", name, "--comp", comp, "--dived", dived)
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, start_new_session=True)
    try:
        out, _ = p.communicate(timeout=60)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        return {"case": name, "ok": False, "why": "the lab hung for 60 s"}
    lines = [l for l in out.splitlines() if l.startswith("RESULT ")]
    return json.loads(lines[-1][7:]) if lines else {"case": name, "ok": False, "why": "the lab crashed"}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("cases", nargs="*", metavar="case", help=", ".join(CASES))
    ap.add_argument("--comp", default=str(HOME / ".local/bin/lume-comp"))
    ap.add_argument("--dived", default=str(HOME / ".local/bin/lume-dived"))
    ap.add_argument("--jobs", type=int, default=3, help="desktops at the same time")
    ap.add_argument("--inside", help=argparse.SUPPRESS)
    a = ap.parse_args()
    if a.inside:
        return inside(a.inside, a.comp, a.dived)
    names = a.cases or list(CASES)
    if unknown := [n for n in names if n not in CASES]:
        ap.error(f"unknown case {unknown[0]}; use {', '.join(CASES)}")
    for sentence in {CASES[n][1] for n in names}:
        voice(sentence)
    if not ELECTRON:
        print("no system Electron: its cases are skipped")
        names = [n for n in names if CASES[n][0] != "electron"]
    if b"dive_acquire" not in pathlib.Path(a.comp).read_bytes():
        # Without native input only the app's own actions are left, and a blind app has none.
        for n in [n for n in names if CASES[n][0] == "chrome-blind"]:
            print(f"{n}: skipped, this compositor has no native input and /dev/uinput is masked here")
            names.remove(n)
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        results = list(pool.map(lambda n: outside(n, a.comp, a.dived), names))
    STATE.mkdir(parents=True, exist_ok=True)
    with open(STATE / "bench.jsonl", "a") as f:
        for r in results:
            f.write(json.dumps({"ts": time.strftime("%FT%T%z"), "comp": a.comp, "dived": a.dived, **r}, ensure_ascii=False) + "\n")
    print(f"{'case':<12}{'':<6}{'tool':>6}{'input':>7}{'reply':>7}  how")
    for r in results:
        ms = [str(r.get(k) if r.get(k) is not None else "-") for k in ("to_first_tool_ms", "to_first_input_ms", "to_first_reply_ms")]
        how = ",".join(r.get("methods") or []) + (f"  {r['why']}" if r.get("why") else "") + (f"  logs: {r['logs']}" if r.get("logs") else "")
        print(f"{r['case']:<12}{'ok' if r['ok'] else 'FAIL':<6}{ms[0]:>6}{ms[1]:>7}{ms[2]:>7}  {how}")
    passed = sum(r["ok"] for r in results)
    print(f"{passed}/{len(results)} passed")
    sys.exit(passed != len(results))


if __name__ == "__main__":
    main()
