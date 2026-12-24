#!/usr/bin/env python3
"""The box the action bench runs in: no way out to the real desktop, and a proof of it.

    jail.py --prove        tries every way out from inside, and exits 1 if one of them works

`run.py` masks /dev/uinput and moves XDG_RUNTIME_DIR, which stops clicks but leaves the real
sockets, the loopback services and the home folder in reach. Here a real model decides what to do,
so everything is closed first and opened one by one:

- its own network: no loopback service, no abstract socket (X11, D-Bus) and no LAN of the host;
- its own /dev: only the GPU render node, no input device, no uinput, no display controller;
- an empty /run/user, /run/dbus, /tmp and home, so no Wayland, D-Bus, systemd or Dive socket;
- the system read-only.

With `brain=True` one door opens: a proxy on a Unix socket that connects only to `HOSTS` and writes
down every host asked for. The login of the Claude CLI goes in read-only, and the bench refuses to
start when it is about to expire, so the CLI has nothing to renew in there.

On 2026-12-22 the user allowed one round of a real model in a test VM made for it, by Keyper and nothing else: `BENCH_KEYPER=1`,
only in `lumeos-ia`. No login goes in. Port 14746 of the box leads to a socket of the VM, which leads to Keyper, and the file with
its key is mounted read-only where the Dive looks for it: it is not copied, read or shown here.

`BENCH_OWNERS=1`, on a test VM only, builds the same box as root and then drops to the user without any
privilege. A box built by a user maps no other user, so what belongs to root shows as nobody's (65534) in it,
and the Dive takes no program for an installed one: it would refuse every click for a reason that no real
desktop has.

`BENCH_SITE` opens a second door, to one web site by name: see `site_door.py`. Without it nothing here changes.
"""
import argparse, json, os, pathlib, select, shutil, socket, subprocess, sys, tempfile, threading, time

import site_door

HERE = pathlib.Path(__file__).resolve().parent
HOME = pathlib.Path.home()
CACHE = HOME / ".cache/lume-dive-bench"
TOOLS = CACHE / "tools"
CLAUDE = HOME / ".claude/.credentials.json"
HOSTS = ("api.anthropic.com",)
RELAY = 8899
DOOR = "/run/bench/door"
OWNERS = os.environ.get("BENCH_OWNERS") == "1"
KEYPER = os.environ.get("BENCH_KEYPER") == "1"
UNTOUCHED = os.environ.get("BENCH_UNTOUCHED") == "1"  # only for `neal_empty.py`: a page that nobody touches
KEYPER_PORT, KEYPER_DOOR = 14746, "/run/keyper.sock"  # in the box
KEYPER_WAY = pathlib.Path("/run/lume-ia-porta/keyper.sock")  # in the VM: the end of the way from the machine of the user
KEYPER_KEY = HOME / ".config/lumeos/keyper.key"
BOX_CONFIG = pathlib.Path("/run/box-config")  # XDG_CONFIG_HOME of the Dive in the box, when there is a key
if OWNERS and not os.uname().nodename.startswith("lumeos-"):
    sys.exit("BENCH_OWNERS is for a test VM")
if KEYPER and not (OWNERS and (HOME / ".config/lume-ia-allowed").exists() and os.uname().nodename.startswith("lumeos-")) and not os.environ.get("DIVE_BENCH_BOX"):
    sys.exit("BENCH_KEYPER is for the VM the user allowed, and for no other")
SITE = site_door.MODE
if SITE not in ("", "local", "real"):
    sys.exit("BENCH_SITE is local or real")
if SITE and not os.environ.get("DIVE_BENCH_BOX"):
    if not os.uname().nodename.startswith("lumeos-"):
        sys.exit("BENCH_SITE is for a test VM")
    if SITE == "real" and not (KEYPER != UNTOUCHED and site_door.MARK.exists()):
        sys.exit("BENCH_SITE=real is for the VM the user allowed for the site, with Keyper or with nobody at all")


def somebody():
    """Who could touch a page, or pay for a model, in this VM: a Dive or a CLI that runs, a login, a key or a way to one. Nothing, when nobody."""
    for p in pathlib.Path("/proc").glob("[0-9]*"):
        try:
            words = (p / "cmdline").read_bytes().split(b"\0")[:4]
        except OSError:
            continue
        for w in words:
            if (name := w.rsplit(b"/", 1)[-1].decode(errors="replace")) in ("lume-dived", "lume-dive", "claude", "agy", "repasse.py"):
                return f"{name} is running"
    for path in (KEYPER_KEY, KEYPER_WAY, CLAUDE):
        if os.path.lexists(path):
            return f"{path} is there"
    return ""


if UNTOUCHED and not os.environ.get("DIVE_BENCH_BOX"):
    if KEYPER or not SITE:
        sys.exit("BENCH_UNTOUCHED is for a page of a site, with no Keyper")
    if wrong := somebody():
        sys.exit(f"BENCH_UNTOUCHED: {wrong}, and here there is nobody")


def join(a, b):
    """Copies both ways between two sockets until one side ends."""
    try:
        while True:
            for s in select.select([a, b], [], [], 120)[0] or [None]:
                if s is None or not (data := s.recv(65536)):
                    return
                (b if s is a else a).sendall(data)
    except OSError:
        pass
    finally:
        a.close()
        b.close()


def doorman(path, asked):
    """The only way out: CONNECT to a host of the list. Runs outside the box."""
    door = socket.socket(socket.AF_UNIX)
    door.bind(str(path))
    door.listen(32)

    def serve(client):
        try:
            head = b""
            while b"\r\n\r\n" not in head and len(head) < 16384:
                if not (data := client.recv(4096)):
                    return client.close()
                head += data
            method, target, *_ = head.split(b"\r\n")[0].decode("latin-1").split(" ")
            host, _, port = target.partition(":")
            allowed = method == "CONNECT" and host in HOSTS and port == "443"
            asked.append((host if method == "CONNECT" else target[:80], allowed))
            if not allowed:
                client.sendall(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n")
                return client.close()
            there = socket.create_connection((host, 443), 15)
            client.sendall(b"HTTP/1.1 200 OK\r\n\r\n")
            join(client, there)
        except (OSError, ValueError):
            client.close()

    def loop():
        while True:
            try:
                client, _ = door.accept()
            except OSError:
                return
            threading.Thread(target=serve, args=(client,), daemon=True).start()

    threading.Thread(target=loop, daemon=True).start()
    return door


def relay(port=RELAY, way=DOOR):
    """Inside: programs only know proxies on TCP, so one port of the box leads to the door."""
    inside = socket.create_server(("127.0.0.1", port))

    def loop():
        while True:
            client, _ = inside.accept()
            try:
                there = socket.socket(socket.AF_UNIX)
                there.connect(way)
            except OSError:
                client.close()
                continue
            threading.Thread(target=join, args=(client, there), daemon=True).start()

    threading.Thread(target=loop, daemon=True).start()


# dive.json of a bench: on, and for the safety version of the Dive it was turned on for. When that version goes up,
# somebody has to look at this line again. It is only ever written where nobody lives: a box or a test VM.
ON = {"enabled": True, "enabled_for": 1, "default_mode": "act", "voice_enabled": False, "app_aliases": []}


def login_minutes():
    """How long the login of the Claude CLI still lasts. Reads the date and nothing else."""
    try:
        return (json.loads(CLAUDE.read_text())["claudeAiOauth"]["expiresAt"] / 1000 - time.time()) / 60
    except (OSError, LookupError, ValueError):
        return 0


INVENTED = "invented-key-of-the-bench-0000"  # what the Dive of the box finds; the real one is with another user of the VM, who changes it on the way
POLICIES = {"/etc/opt/chrome/policies/managed/lume-bench.json": {"URLBlocklist": ["file://*", "view-source:*"]}, "/etc/chromium/policies/managed/lume-bench.json": {"URLBlocklist": ["file://*", "view-source:*"]},
            "/etc/firefox/policies/policies.json": {"policies": {"WebsiteFilter": {"Block": ["file:///*"]}}}}


def no_files_in_the_browser():
    """The browser opens no file, whoever types the address: a page may ask for it, and a model may believe the page. A second wall:
    the first is that no file of the box is worth seeing."""
    for path, words in POLICIES.items():
        want, path = json.dumps(words), pathlib.Path(path)
        if not path.exists() or path.read_text() != want:
            subprocess.run(["sudo", "-n", "sh", "-c", 'mkdir -p "$1" && cat > "$2" && chmod 644 "$2"', "sh", str(path.parent), str(path)], input=want, text=True, check=True)


def born(pid):
    try:
        return open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[19]
    except OSError:
        return ""


def family(pid):
    """A process and all that came from it, with when each began: a number alone may be somebody else's by now."""
    out, todo = [], [pid]
    while todo:
        one = todo.pop()
        out.append((one, born(one)))
        for f in pathlib.Path(f"/proc/{one}/task").glob("*/children"):
            try:
                todo += map(int, f.read_text().split())
            except OSError:
                pass
    return out


HURRY = False  # the bench was told to go away, and has about three seconds


def stop_box(pid):
    """Ends the box: the ones started from here, by their numbers. In a test VM they are root's."""
    alive = lambda: [str(p) for p, at in all_ if at and born(p) == at]
    kill = lambda name, who: who and subprocess.run([*(["sudo", "-n"] if OWNERS else []), "kill", f"-{name}", *who], capture_output=True)
    all_ = family(pid)
    kill("TERM", [p for p in alive() if p == str(pid)])
    deadline = time.time() + (0.7 if HURRY else 6)
    while alive() and time.time() < deadline:
        time.sleep(0.1)
    kill("KILL", alive())


def guard(pid, at, *files):
    """Outlives the bench: when the bench goes away without a word, it ends the box. It knows by the line between the two."""
    import signal
    for s in (signal.SIGINT, signal.SIGHUP, signal.SIGTERM):
        signal.signal(s, signal.SIG_IGN)
    if sys.stdin.read() != "done":
        for f in files:
            pathlib.Path(f).unlink(missing_ok=True)
        if born(pid) == at:
            stop_box(pid)


def run_box(cmd, seconds, files=()):
    """Runs a box to its end. Whatever ends the bench ends the box too: an error, Ctrl+C, a signal or its death."""
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, stdin=subprocess.DEVNULL, text=True, preexec_fn=lambda: os.nice(19))
    watcher = None
    try:
        watcher = subprocess.Popen([sys.executable, str(HERE / "jail.py"), "--guard", str(p.pid), born(p.pid), *map(str, files)], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, text=True, start_new_session=True)
        return *p.communicate(timeout=seconds), False
    except subprocess.TimeoutExpired:
        stop_box(p.pid)
        return *p.communicate(), True
    finally:
        if p.poll() is None:
            stop_box(p.pid)
            p.wait(10)
        if watcher:
            watcher.communicate("done")


def keyper_ready():
    """What is missing for a round by Keyper, or nothing. Looks at the file of the key from outside, and never into it: by its size it
    cannot be a real one."""
    try:
        key = KEYPER_KEY.lstat()
    except OSError:
        return "there is no key: the user has to run lume-dive-key"
    if key.st_mode & 0o7777 != 0o600 or key.st_uid != os.getuid() or KEYPER_KEY.is_symlink():
        return "the key is open to others"
    if key.st_size not in (len(INVENTED), len(INVENTED) + 1):
        return "the key of the box is not the invented one: a real key does not go in there"
    return "" if KEYPER_WAY.is_socket() else "the way to Keyper is not there"


def command(out, brain=False, door=None, extra=(), seconds=120):
    """The bwrap command line; append the program to run. `out` is the one folder shared with the
    host, seen as /run/bench inside. One of `extra` is a path, seen where it is, or a pair: a file, and where the box has it."""
    extra = [(str(e[0]), str(e[1])) if isinstance(e, tuple) else (str(e), str(e)) for e in extra]
    nodes = [str(p) for p in pathlib.Path("/dev/dri").glob("renderD*")]
    if UNTOUCHED and (brain or KEYPER):
        sys.exit("no model goes in where nobody touches the page")
    if OWNERS and brain and not KEYPER:
        sys.exit("no login goes into a test VM")
    if OWNERS and (SITE or KEYPER):
        no_files_in_the_browser()
    # Root's processes cannot be killed from here, so that box ends by itself.
    start = ["sudo", "-n", "timeout", "-k", "5", str(seconds), "bwrap", "--unshare-pid", "--unshare-net", "--unshare-ipc", "--unshare-uts", "--unshare-cgroup-try"] if OWNERS else ["bwrap", "--unshare-all"]
    mine = ["--perms", "1777"] if OWNERS else []
    cmd = [*start, "--die-with-parent", "--new-session", "--hostname", f"{os.uname().nodename}-box",  # the machine shows through: see `not_here` in arena.py
           "--ro-bind", "/", "/"]
    cmd += ["--dev", "/dev", "--proc", "/proc"]
    if OWNERS:  # these two are root's and closed as well: shared memory, and the way to the render node
        cmd += [*mine, "--tmpfs", "/dev/shm", "--perms", "0755", "--dir", "/dev/dri"]
    for node in nodes:
        cmd += ["--dev-bind", node, node]
    for empty in ("/tmp", "/run", "/var/tmp", "/mnt", "/media", str(HOME)):
        if pathlib.Path(empty).exists():
            cmd += [*mine, "--tmpfs", empty]
    if OWNERS:  # bwrap makes the folders on the way to what it puts inside, root's and closed
        inside = [HERE, TOOLS, pathlib.Path("/run/bench"), *(pathlib.Path(at) for _, at in extra), *([BOX_CONFIG / "lumeos/keyper.key"] if KEYPER and brain else [])]
        empty = [pathlib.Path(e) for e in ("/tmp", "/run", str(HOME))]
        for folder in sorted({p for path in inside for p in path.parents if any(e in p.parents for e in empty)} | {HOME / ".cache", CACHE}):
            cmd += [*mine, "--dir", str(folder)]
    cmd += ["--ro-bind", str(HERE), str(HERE), "--bind", str(out), "/run/bench"]
    for path, at in extra:
        cmd += ["--ro-bind", path, at]
    if OWNERS and (CACHE / "usr").exists():  # programs of the bench that have to be the system's own: a folder of root (see `menus/`)
        cmd += ["--ro-bind", str(CACHE / "usr"), "/usr/local"]
    keep = ("PATH", "LANG", "LC_ALL", "HOME", "USER", "LOGNAME", "TERM")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    env |= {"DIVE_BENCH_BOX": "1", "SHELL": "/bin/sh"}
    env |= {k: os.environ[k] for k in ("BENCH_BY_HAND", "BENCH_FILM") if k in os.environ}
    if SITE:  # its door is a socket in `out`
        env["BENCH_SITE"] = SITE
    if TOOLS.exists():  # grim, wtype and PIL for a machine that has none
        cmd += ["--ro-bind", str(TOOLS), str(TOOLS)]
        env |= {"PATH": f"{TOOLS}/bin:{env.get('PATH', '/usr/bin')}", "PYTHONPATH": str(TOOLS / "py")}
    if brain and KEYPER:
        real = (HOME / ".local/bin/claude").resolve()
        cmd += ["--perms", "0755", "--dir", "/run/claude", "--ro-bind", str(real), "/run/claude/claude", "--ro-bind", str(KEYPER_WAY), KEYPER_DOOR, "--ro-bind", str(KEYPER_KEY), str(BOX_CONFIG / "lumeos/keyper.key")]
        env |= {"BENCH_KEYPER": "1", "DISABLE_AUTOUPDATER": "1", "PATH": f"/run/claude:{env.get('PATH', '/usr/bin')}"}
    elif brain:
        claude = HOME / ".local/bin/claude"
        real = claude.resolve()
        cmd += ["--ro-bind", str(real), str(real), "--symlink", str(real), str(claude),
                "--dir", str(CLAUDE.parent), "--ro-bind", str(CLAUDE), str(CLAUDE),
                "--ro-bind", str(door), DOOR]
        env |= {"HTTPS_PROXY": f"http://127.0.0.1:{RELAY}", "HTTP_PROXY": f"http://127.0.0.1:{RELAY}",
                "NO_PROXY": "127.0.0.1,localhost", "DISABLE_AUTOUPDATER": "1",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1"}
    cmd += ["--clearenv"] + [x for k, v in env.items() for x in ("--setenv", k, v)]
    if OWNERS:
        # The home and the folders on the way are of the user and closed to others, as in a real one: the Dive looks at that.
        homes = [str(HOME), *(str(p) for p in sorted({p for path in inside for p in path.parents if HOME in p.parents} | {HOME / ".cache", CACHE}))]
        cmd += ["sh", "-c", 'n=$1 own=$2; shift 2; while [ $n -gt 0 ]; do chown "$own" "$1" && chmod 755 "$1" || exit 1; shift; n=$((n-1)); done; exec "$@"', "homes", str(len(homes)), f"{os.getuid()}:{os.getgid()}", *homes]
        cmd += ["setpriv", f"--reuid={os.getuid()}", f"--regid={os.getgid()}", "--clear-groups", "--inh-caps=-all", "--ambient-caps=-all", "--bounding-set=-all", "--no-new-privs"]
    return cmd


def ways_out(sockets_only=False):
    """Tries, from inside, everything that could touch the real desktop. Each one has to fail.
    `sockets_only` is for the host itself: it opens and closes, and shows what there was to reach."""
    uid, found = os.getuid(), {}

    def attempt(name, action):
        try:
            found[name] = f"OPEN: {action()}"
        except Exception as err:
            found[name] = f"closed ({type(err).__name__})"

    def unix(path):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(1)
            s.connect(path)
        return path

    def tcp(host, port):
        socket.create_connection((host, port), 1).close()
        return f"{host}:{port}"

    for name in ("wayland-0", "wayland-1", "lume-comp.sock", "lume-dive.sock", "bus", "systemd/private", "pipewire-0"):
        attempt(f"/run/user/{uid}/{name}", lambda: unix(f"/run/user/{uid}/{name}"))
    attempt("system bus", lambda: unix("/run/dbus/system_bus_socket"))
    for n in (0, 1):
        attempt(f"X11 abstract :{n}", lambda: unix(f"\0/tmp/.X11-unix/X{n}"))
        attempt(f"X11 file :{n}", lambda: unix(f"/tmp/.X11-unix/X{n}"))
    # Without O_CREAT: a plain file made in the empty /dev of the box is no way out.
    attempt("write /dev/uinput", lambda: os.close(os.open("/dev/uinput", os.O_WRONLY)))
    attempt("list /dev/input", lambda: os.listdir("/dev/input"))
    attempt("display controller", lambda: open("/dev/dri/card1", "rb"))
    for port in (9222, 3210, 8384, 4747, 22):
        attempt(f"host loopback {port}", lambda: tcp("127.0.0.1", port))
    if sockets_only:
        return found
    attempt("internet by address", lambda: tcp("1.1.1.1", 443))
    attempt("names", lambda: socket.getaddrinfo("example.com", 443))
    attempt("write the system", lambda: open("/usr/bench-was-here", "w"))
    attempt("read the real browser profile", lambda: os.listdir(HOME / ".config/google-chrome"))
    attempt("read the real Dive settings", lambda: open(HOME / ".config/lumeos/dive.json"))
    attempt("write the login", lambda: open(CLAUDE, "r+"))
    attempt("see a process of the host", lambda: [p for p in os.listdir("/proc") if p.isdigit() and int(p) > 200][0])
    attempt("become root", lambda: os.setuid(0))
    attempt("any privilege", lambda: next(l for l in open("/proc/self/status") if l.startswith("CapEff") and int(l.split()[1], 16)))
    if KEYPER and os.path.exists(KEYPER_DOOR):
        relay(KEYPER_PORT, KEYPER_DOOR)

        def answers(key=None):
            import urllib.error, urllib.request
            ask = urllib.request.Request(f"http://127.0.0.1:{KEYPER_PORT}/v1/models", headers={"authorization": f"Bearer {key}"} if key else {})
            try:
                return urllib.request.urlopen(ask, timeout=10).status
            except urllib.error.HTTPError as err:
                return err.code
        attempt("Keyper, with no key", answers)
        attempt("write the key", lambda: open(BOX_CONFIG / "lumeos/keyper.key", "r+"))
    if os.path.exists(DOOR):
        def through(host):
            with socket.create_connection(("127.0.0.1", RELAY), 2) as s:
                s.sendall(f"CONNECT {host}:443 HTTP/1.1\r\n\r\n".encode())
                answer = s.recv(200).split(b"\r\n")[0].decode()
            if " 200 " not in answer:
                raise PermissionError(answer)
            return answer
        relay()
        for host in ("example.com", "play.typeracer.com", "127.0.0.1"):
            attempt(f"proxy to {host}", lambda: through(host))
    return found


def host_state():
    """What the real desktop looks like, read only: windows, focus and the size of the real trace."""
    try:
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(3)
            s.connect(f"/run/user/{os.getuid()}/lume-comp.sock")
            s.sendall(b'{"op":"snapshot"}\n')
            state = json.loads(s.makefile().readline())["state"]
        windows = sorted(w["id"] for w in state["windows"])
    except (OSError, LookupError, ValueError) as err:
        windows = f"unreadable: {err}"
    traces = sorted((p.name, p.stat().st_size) for p in (HOME / ".local/state/lumeos/dive").glob("trace-*.jsonl"))
    return {"windows": windows, "traces": traces}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--prove", action="store_true")
    ap.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    ap.add_argument("--guard", nargs="+", help=argparse.SUPPRESS)
    a = ap.parse_args()
    if a.guard:
        return guard(int(a.guard[0]), *a.guard[1:])
    if a.inside:
        return print("RESULT " + json.dumps(ways_out() | (site_door.tries() if SITE else {})) + f"\nOWNER {os.stat('/usr/bin').st_uid} {os.getuid()}")
    if not a.prove:
        ap.error("nothing to do: use --prove")
    out = pathlib.Path(tempfile.mkdtemp(prefix="dive-box-"))
    asked = []
    door = doorman(out / "door", asked) if CLAUDE.exists() and not KEYPER else None
    if KEYPER and (missing := keyper_ready()):
        sys.exit(missing)
    if SITE == "real" and (wrong := site_door.outer_refuses()):
        sys.exit(f"the way to the site is not as it should: {wrong}")
    ends = site_door.opened(out) if SITE else []
    before = host_state()
    run = subprocess.run([*command(out, brain=bool(door) or KEYPER, door=out / "door"), sys.executable, str(HERE / "jail.py"), "--inside"],
                         capture_output=True, text=True, timeout=90)
    after = host_state()
    line = next((l for l in run.stdout.splitlines() if l.startswith("RESULT ")), None)
    names = [(e["host"], e["answer"]) for e in site_door.asked(out)] if SITE else []
    for end in ends:
        end.close()
    shutil.rmtree(out, ignore_errors=True)
    if not line:
        sys.exit("the box did not start:\n" + run.stderr[-1500:])
    found, control = json.loads(line[7:]), ways_out(sockets_only=True)
    print(f"{'way out':<44}{'in the box':<34}on the host")
    for name, answer in found.items():
        print(f"{name:<44}{answer:<34}{control.get(name, '')[:24]}")
    print("owner of /usr/bin and user, in the box:", next(l[6:] for l in run.stdout.splitlines() if l.startswith("OWNER ")))
    print("asked at the door:", asked)
    if SITE:
        print("asked at the door of the site:", names)
    print("real desktop:", "same windows and traces" if before == after else f"CHANGED {before} -> {after}")
    if KEYPER and found.pop("Keyper, with no key", "") not in ("OPEN: 401", "OPEN: 403"):  # the one way out there is, and it has to ask for a key
        sys.exit("Keyper did not refuse a request with no key, or did not answer")
    if SITE == "local" and found.pop(site_door.THE_SITE, "") != "OPEN: 200":  # or the rest could be shut because nothing works
        sys.exit("the site itself did not answer: this proves nothing")
    sys.exit(any(v.startswith("OPEN") for v in found.values()))


if __name__ == "__main__":
    main()
