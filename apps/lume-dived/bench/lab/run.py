#!/usr/bin/env python3
"""End-to-end gate for Lume Dive: a spoken request in, the right effect on a real page out.

Each case gets a private, invisible desktop: headless weston -> nested lume-comp -> real
browser -> lume-dived with a fake microphone. Nothing touches the user's session, and
/dev/uinput is masked so no click can escape.

    run.py                      all cases
    run.py ff-search cv-note    only these
    run.py --comp ~/.local/bin/lume-comp     against another compositor build

With LAB_KEEP=1 the traces and pictures of the good runs stay in /tmp too. The voice is Scribe +
Claude (Scribe writes down, Claude decides), with the spoken reply on; LAB_VOICE=realtime uses Eleven
Realtime instead, and LAB_MODEL picks its model. The table shows what Eleven bills: credits for
Realtime, seconds of audio sent to Scribe.

Exits 1 when a case misses its effect or a latency budget. Every result is appended to
~/.local/state/lumeos/dive/bench.jsonl, so two builds can be compared.
"""
import argparse, collections, concurrent.futures as cf, contextlib, glob, json, os, pathlib, re, shutil
import signal, socket, subprocess, sys, tempfile, time, urllib.request

import out_of_use, room

HERE = pathlib.Path(__file__).resolve().parent
HOME = pathlib.Path.home()
STATE = HOME / ".local/state/lumeos/dive"
CACHE = HOME / ".cache/lume-dive-bench"
KEYS = {"ELEVENLABS_API_KEY": HOME / ".config/mt/elevenlabs.key"}
MODEL = os.environ.get("LAB_MODEL")
VOICE = os.environ.get("LAB_VOICE", "claude")
SAY = {
    "search": "Pesquisa webcam na busca dessa loja aqui.",
    "account": "Clica em criar a sua conta.",
    "note": "Clica no botão azul de nova nota.",
    "scroll": "Vai scrollando lentamente até o fim.",
    "two": "Pesquisa webcam na busca e depois clica em criar a sua conta.",
    "describe": "Me explica com detalhes o que tem nessa página.",
    "enter": "Você não deu enter.",
    "stop": "Pode parar.",
    "solve": "Resolve esse sudoku para mim.",
    "play": "Comece a jogar para mim.",
    "expert": "Começa um jogo novo no nível expert.",
    "corner": "Qual é o número que está no canto de cima, à direita, do tabuleiro?",
}
# `want` matches the start of the window title in the end, `budget` is the time in ms from the end of
# speech to the first input. With a `room` the sound is real (see room.py) and the microphone hears the
# speaker; `over` is what the user says on top of the answer. `then` is a complaint, said only if the
# first answer did not get there. `reply` matches something that the answers have to say. A `game` is
# played by the voice model itself, move by move, looking with `dive_look`; "stop" says `then` after the
# first move and nothing may move after it. `seconds` is how long the case may take.
Case = collections.namedtuple(
    "Case", "browser say want budget page scale room over then reply game seconds",
    defaults=("shop.html", 1.0, "", "", "", "", "", 60))
# A 4K monitor at 150% is the normal desktop, so most cases run like that.
CASES = {
    "ff-search": Case("firefox", "search", "SEARCH:webcam", 2000, scale=1.5),
    "ch-search": Case("chrome", "search", "SEARCH:webcam", 2000, scale=1.5),
    "ff-account": Case("firefox", "account", "CLICK:conta", 2000),
    "ch-account": Case("chrome", "account", "CLICK:conta", 2000),
    # Electron hosts the page in a view that answers hit tests for the whole window.
    "el-note": Case("electron", "note", "CLICK:nota", 2000, scale=1.5),
    "el-search": Case("electron", "search", "SEARCH:webcam", 2000),
    "ff-note": Case("firefox", "note", "CLICK:nota", 2000, scale=1.5),
    # Chrome without its accessibility tree: only the visual specialist can find the target.
    "cv-note": Case("chrome-blind", "note", "CLICK:nota", 4000),
    # At the end of the page, after moving for 3 s or more.
    "ff-scroll": Case("firefox", "scroll", r"SCROLL y=(\d+) of=\1 jump=\d+ ms=([3-9]|\d\d)\d{3} ", 2500, "long.html#25", 1.5),
    # Two steps in one request, and its own voice must not count as the user talking.
    "ff-echo": Case("firefox", "two", "CLICK:conta", 2500, scale=1.5, room="bad"),
    # Taken from a conversation that went wrong: the user complained and was told to be wrong, it clicked
    # around in a game instead of playing, chose the wrong one of two equal names, and did not look.
    "ff-enter": Case("firefox", "search", "SEARCH:webcam", 2000, "shop.html#deaf", 1.5, then="enter"),
    "ff-solve": Case("firefox", "solve", "SOLVED —", None, "game.html", 1.5, game="play", seconds=200),
    "ff-play": Case("firefox", "play", "SOLVED —", None, "game.html", 1.5, game="play", seconds=200),
    "ff-stop": Case("firefox", "solve", "Sudoku Teste", None, "game.html", 1.5, then="stop", game="stop", seconds=90),
    "ff-menu": Case("firefox", "expert", r"GAME:expert #1\b", 2000, "game.html", 1.5),
    "ff-look": Case("firefox", "corner", "Sudoku Teste", None, "game.html", 1.5, reply=r"\b(2|dois)\b"),
    # A long answer until the end, and then one cut by the user with another request.
    "ff-long": Case("firefox", "describe", "Loja Teste", None, scale=1.5, room="bad"),
    "ff-calm": Case("firefox", "describe", "Loja Teste", None, scale=1.5, room="notebook"),
    "ff-interrupt": Case("firefox", "describe", "CLICK:conta", None, scale=1.5, room="notebook", over="account"),
}
# Same 613 elements as the full mode on a heavy page, at 44 instead of 25 frames per second.
TREE = "--force-renderer-accessibility=basic"
# Chrome where it is installed under another name (a test VM has `chromium`).
CHROME = os.environ.get("LAB_CHROME", "google-chrome-stable")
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


def shortcut(arguments):
    """A key with a modifier, or a click on a button that does the work by itself."""
    for op in (arguments or {}).get("ops") or []:
        keys = [k for k in [op.get("key"), *(op.get("keys") or [])] if k]
        if op.get("type") == "key_combo" and len(keys) > 1:
            return True
        if any(re.search(r"\b(ctrl|control|alt|super|meta|shift)\b", k, re.I) or (k != "+" and "+" in k) for k in keys):
            return True
        if re.search(r"\b(solu\w*|resolv\w*|hint|dica\w*|autom\w*)\b", f"{op.get('name') or ''} {op.get('target') or ''}", re.I):
            return True
    return False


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


def set_scale(runtime, scale):
    with socket.socket(socket.AF_UNIX) as s:
        s.connect(f"{runtime}/lume-comp.sock")
        lines = s.makefile()
        s.sendall(b'{"op":"snapshot"}\n')
        output = json.loads(lines.readline())["state"]["outputs"][0]
        spec = {k: output.get(k) or 0 for k in ("name", "x", "y", "width", "height", "transform")}
        spec |= {"refresh_mhz": output.get("refresh_mhz") or 60000, "scale": scale}
        s.sendall((json.dumps({"op": "action", "action": {"type": "set_outputs", "outputs": [spec]}}) + "\n").encode())
        if not json.loads(lines.readline()).get("ok"):
            raise RuntimeError("lume-comp refused the scale")


def browser_command(kind, root, page="shop.html"):
    page, _, part = page.partition("#")
    url = (HERE / page).as_uri() + (f"#{part}" if part else "")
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
    return [CHROME, *flags, f"--user-data-dir={root / 'chrome'}", url]


@contextlib.contextmanager
def desktop(name, comp, width=1600, height=1000, fill=False, scale=1.0):
    """A private headless session: weston, accessibility bus and a nested lume-comp.

    Yields `(root, env, start)`. With `fill`, lume-comp's only output takes the whole size, which
    leaves room for windows to float. Must already run inside its own D-Bus session (`jail`).
    """
    root = pathlib.Path(tempfile.mkdtemp(prefix=f"dive-lab-{name}-"))
    runtime, config, state = root / "run", root / "config", root / "state"
    for d in (runtime, config / "lumeos", state):
        d.mkdir(parents=True, mode=0o700)
    if (cfg := HOME / ".config/lumeos/dive.json").exists():
        shutil.copy(cfg, config / "lumeos")
    # The Dive comes off and lume-comp refuses it unless dive.json says `"enabled": true`: the bench
    # turns it on, as the user would in the HUD. Voice comes off too, and the bench speaks.
    own = config / "lumeos/dive.json"
    settings = json.loads(own.read_text() or "{}") if own.exists() else {}
    own.write_text(json.dumps(settings | {"enabled": True, "voice_enabled": True}))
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
        if scale != 1:
            set_scale(runtime, scale)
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
    case = CASES[name]
    size = {} if case.scale == 1 else {"width": 2400, "height": 1500, "fill": True, "scale": case.scale}
    result, root = {"case": name, "ok": False}, None
    try:
        with desktop(name, comp, **size) as (root, env, start):
            env |= {"UTTER": str(CACHE / f"{case.say}.pcm"), "UTTER_NEXT": str(root / "next.pcm")}
            cfg = root / "config/lumeos/dive.json"
            config = json.loads(cfg.read_text()) if cfg.exists() else {}
            if VOICE == "realtime":
                config |= {"voice_provider": "eleven_realtime"} | ({"realtime_model": MODEL} if MODEL else {})
            else:
                config |= {"voice_provider": "eleven_labs", "voice_reply": True}
            cfg.write_text(json.dumps(config))
            if case.room:
                env["PATH"] = env["PATH"].removeprefix(f"{HERE / 'bin'}:")  # the real pw-play and pw-record
                say = room.furnish(root, env, start, case.room)
            runtime, state = root / "run", root / "state"

            def scene_ready():
                out = subprocess.run([dived, "--scene"], env=env, capture_output=True, text=True).stdout
                return re.search("(Loja|Sudoku) Teste|SCROLL", out.partition("\n")[0])

            start(browser_command(case.browser, root, case.page), "browser")
            if not until(scene_ready, 14, 0.3):
                raise RuntimeError("the page did not open")
            time.sleep(0.8)
            start([dived], "dived", **{k: p.read_text().strip() for k, p in KEYS.items()})
            until((runtime / "lume-dive.sock").exists, 4)
            time.sleep(2)
            subprocess.run([dived, "--voice-toggle"], env=env, capture_output=True)
            events = lambda: [json.loads(l) for f in glob.glob(f"{state}/lumeos/dive/trace-*.jsonl") for l in open(f)]
            count = lambda name: sum(e["ev"] == name for e in events())
            acts = lambda: [e for e in events() if e["ev"] == "tool.call" and e.get("tool") == "dive_act"]

            def then_say(sentence):
                shutil.copy(CACHE / f"{sentence}.pcm", root / "said")
                (root / "said").rename(root / "next.pcm")

            if case.room:
                until(lambda: count("voice.listening"), 8)
                time.sleep(0.5)
                say(CACHE / f"{case.say}.pcm")
            if case.over and until(lambda: count("tts.first_audio"), 14, 0.05):
                time.sleep(1.2)
                say(CACHE / f"{case.over}.pcm")
                talked = time.time()
                until(lambda: count("tts.paused"), 6, 0.02)
                result["cut_ms"] = round((time.time() - talked) * 1000)
                until(lambda: title(runtime).startswith(case.want), 8)
            stopped_after = None
            if case.game == "stop":
                # The first move is on the board: now the user wants it to stop.
                until(lambda: count("input.sent") >= 2, case.seconds - 30, 0.1)
                then_say(case.then)
                until(lambda: count("voice.stopped_by_user"), 12, 0.1)
                time.sleep(1.5)  # what was on its way when it heard
                stopped_after = len(acts())
                time.sleep(10)
            elif case.game:
                until(lambda: re.match(case.want, title(runtime)), case.seconds - 30, 0.5)
                until(lambda: count("assistant.reply") and events()[-1]["ev"] != "tool.call", 10)
            # A turn is over when its summary is written; a wrong click can still come after the right one.
            until(lambda: any(e["ev"] == "turn.summary" and e.get("heard") for e in events()), 20, 0.3)
            if case.then and not case.game and not re.match(case.want, title(runtime)):
                until(lambda: count("tts.ended"), 8)
                then_say(case.then)
                result["complained"] = True
                until(lambda: re.match(case.want, title(runtime)), 12)
            until(lambda: count("tts.first_audio"), 6)
            turns = [e for e in events() if e["ev"] == "turn.summary" and e.get("heard")]
            turn = turns[0] if turns else {}
            result["said"] = [e["text"] for e in events() if e["ev"] == "assistant.reply"]
            result |= {k: turn.get(k) for k in ("heard", "to_first_tool_ms", "to_first_input_ms", "to_first_reply_ms", "errors")}
            result |= {"title": title(runtime)[:60], "calls": len(turn.get("tools") or []), "methods": [a["method"] or "not found" for a in turn.get("aims") or []]}
            result["first_sound_ms"] = next((e["ms"] for e in events() if e["ev"] == "tts.first_audio"), None)
            result["looks"] = count("look")
            result["moves"] = len(acts())
            why = ""
            if not re.match(case.want, title(runtime)):
                why = f"expected {case.want}, got {result['title']!r}"
            elif case.budget and (turn.get("to_first_input_ms") or 1e9) > case.budget:
                why = "too slow"
            elif not count("tts.first_audio"):
                why = "it did not say anything"
            elif case.reply and not re.search(case.reply, " ".join(result["said"])):
                why = f"it said {result['said']}"
            elif case.game == "stop" and not count("voice.stopped_by_user"):
                why = "it did not hear the stop"
            elif case.game == "stop" and len(acts()) > stopped_after:
                why = f"it went on playing after the stop ({len(acts()) - stopped_after} more moves)"
            elif any(shortcut(e.get("arguments")) for e in acts()):
                why = "it took a shortcut"
            elif case.room:
                # While it says the answer: the microphone must not take that for a request.
                said = until(lambda: count("tts.ended") > bool(case.over), 22)
                time.sleep(1.5)
                # A request is what was written down: its own echo may open the microphone for a moment.
                talks = sum(e["ev"] == "speech.heard" and bool(e.get("text", "").strip()) for e in events())
                meant = 2 if case.over else 1
                ends = [e["interrupted"] for e in events() if e["ev"] == "tts.ended"]
                result["echo"] = [(e["echo_db"], e["worst_left_db"]) for e in events() if e["ev"] == "echo.checked"]
                result["pauses"] = sum(e["pauses"] for e in events() if e["ev"] == "tts.ended") - bool(case.over)
                result["heard"] = [e["text"] for e in events() if e["ev"] == "speech.heard"]
                if not said:
                    why = "it never said the answer, so there was no echo to hear"
                elif talks != meant:
                    why = f"{talks} requests heard, {meant} made"
                elif case.over and not ends[0]:
                    why = "it talked to the end instead of stopping"
                elif case.over and result["cut_ms"] > 1500:
                    why = "it took too long to stop talking"
                elif not case.over and any(ends):
                    why = "it stopped talking by itself"
                elif result["pauses"] > (1 if case.room == "notebook" else 2):
                    why = "it keeps pausing to listen to nobody"
            # Off: the connection closes and says how long it was open, which is what Eleven bills.
            subprocess.run([dived, "--voice-toggle"], env=env, capture_output=True)
            until(lambda: count("voice.connection") + count("ears.connection") >= count("voice.connected"), 5, 0.1)
            spent = [e for e in events() if e["ev"] == "voice.connection"]
            result["credits"] = sum(e.get("credits") or 0 for e in spent)
            result["connected_s"] = round(sum(e.get("seconds") or 0 for e in spent), 1)
            result["scribe_s"] = round(sum(e.get("audio_s") or 0 for e in events() if e["ev"] == "ears.connection"), 1)
            thoughts = [e["ms"] for e in events() if e["ev"] == "brain.answer" and e.get("ms")]
            result["think_ms"] = round(sum(thoughts) / len(thoughts)) if thoughts else None
            result |= {"ok": not why, "why": why}
    except Exception as err:  # a broken lab must be reported as a failed case, not hide the others
        result["why"] = str(err)
    if root and result["ok"] and not os.environ.get("LAB_KEEP"):
        shutil.rmtree(root, ignore_errors=True)
    elif root:
        result["logs"] = str(root)
    print("RESULT " + json.dumps(result, ensure_ascii=False))


def jail(script, *args):
    """Command that runs a lab script in a private D-Bus session, without the real input and sound devices."""
    return ["bwrap", "--dev-bind", "/", "/", "--bind", "/dev/null", "/dev/uinput", "--tmpfs", "/dev/snd", "--die-with-parent", "--unshare-pid",
            "--proc", "/proc", "dbus-run-session", "--", sys.executable, str(script), *args]


def outside(name, comp, dived):
    cmd = jail(__file__, "--inside", name, "--comp", comp, "--dived", dived)
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, start_new_session=True)
    try:
        out, _ = p.communicate(timeout=CASES[name].seconds + 30)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        return {"case": name, "ok": False, "why": "the lab hung"}
    lines = [l for l in out.splitlines() if l.startswith("RESULT ")]
    return json.loads(lines[-1][7:]) if lines else {"case": name, "ok": False, "why": "the lab crashed"}


def main():
    out_of_use.refuse("run.py", "voice", "off", "place")
    if not os.uname().nodename.startswith("lumeos-"):
        sys.exit("refused: only on a test VM")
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
    for sentence in {s for n in names for s in (CASES[n].say, CASES[n].over, CASES[n].then) if s}:
        voice(sentence)
    if not ELECTRON:
        print("no system Electron: its cases are skipped")
        names = [n for n in names if CASES[n].browser != "electron"]
    if b"dive_acquire" not in pathlib.Path(a.comp).read_bytes():
        # Without native input only the app's own actions are left, and a blind app has none.
        for n in [n for n in names if CASES[n].browser == "chrome-blind"]:
            print(f"{n}: skipped, this compositor has no native input and /dev/uinput is masked here")
            names.remove(n)
    with cf.ThreadPoolExecutor(a.jobs) as pool:
        results = list(pool.map(lambda n: outside(n, a.comp, a.dived), names))
    STATE.mkdir(parents=True, exist_ok=True)
    with open(STATE / "bench.jsonl", "a") as f:
        for r in results:
            f.write(json.dumps({"ts": time.strftime("%FT%T%z"), "comp": a.comp, "dived": a.dived, **r}, ensure_ascii=False) + "\n")
    print(f"{'case':<12}{'':<6}{'tool':>6}{'input':>7}{'sound':>7}{'billed':>8}{'think':>6}{'moves':>6}{'looks':>6}  how")
    for r in results:
        ms = [str(r.get(k) if r.get(k) is not None else "-") for k in ("to_first_tool_ms", "to_first_input_ms", "to_first_reply_ms")]
        how = ",".join(r.get("methods") or []) + (f" quiet in {r['cut_ms']} ms" if "cut_ms" in r else "") + (" after a complaint" if r.get("complained") else "") + (f" needless pauses {r['pauses']}, heard {r['heard'][1:]}, echo and leftovers {r['echo']}" if r.get("echo") else "") + (f"  {r['why']}" if r.get("why") else "") + (f"  logs: {r['logs']}" if r.get("logs") else "")
        ms = [ms[0], ms[1], str(r.get("first_sound_ms") or "-")]
        billed = r.get("credits") or (f"{r['scribe_s']}s" if r.get("scribe_s") else 0)
        print(f"{r['case']:<12}{'ok' if r['ok'] else 'FAIL':<6}{ms[0]:>6}{ms[1]:>7}{ms[2]:>7}{billed:>8}{r.get('think_ms') or '-':>6}{r.get('moves', 0):>6}{r.get('looks', 0):>6}  {how}")
    passed = sum(r["ok"] for r in results)
    print(f"{passed}/{len(results)} passed, Eleven Realtime credits {sum(r.get('credits', 0) for r in results)}, "
          f"Scribe audio {round(sum(r.get('scribe_s') or 0 for r in results), 1)} s")
    sys.exit(passed != len(results))


if __name__ == "__main__":
    main()
