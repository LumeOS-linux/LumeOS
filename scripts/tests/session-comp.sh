#!/usr/bin/env bash
# Isolated test suite for scripts/lume-session-comp.
# Refuses to run unless both HOME and XDG_RUNTIME_DIR point to temporary
# subdirectories, and stubs dbus-update-activation-environment, systemctl,
# gsettings, lume-comp and session daemons so the live desktop is never touched.
set -euo pipefail

_is_temp_subdir() {
    local p=$1 real_home="" td=""
    [[ -n "$p" && -d "$p" ]] || return 1
    p=$(cd "$p" && pwd -P) || return 1
    if command -v getent >/dev/null 2>&1; then
        real_home=$(getent passwd "$(id -un)" 2>/dev/null | cut -d: -f6 || true)
    fi
    if [[ -n "$real_home" && ( "$p" == "$real_home" || "$p" == "$real_home"/* ) ]]; then
        return 1
    fi
    case "$p" in
        /run/user|/run/user/*|/home|/home/*|/root|/root/*)
            return 1 ;;
        /tmp/*|/var/tmp/*)
            return 0 ;;
    esac
    if [[ -n "${TMPDIR:-}" && -d "$TMPDIR" ]]; then
        td=$(cd "$TMPDIR" && pwd -P || true)
        if [[ -n "$td" && "$p" == "$td"/* ]]; then
            return 0
        fi
    fi
    return 1
}

if ! _is_temp_subdir "${HOME:-}" || ! _is_temp_subdir "${XDG_RUNTIME_DIR:-}"; then
    cat >&2 <<'MSG'
session-comp.sh: refusing to run without temporary HOME and XDG_RUNTIME_DIR
(both must be existing subdirectories under /tmp, /var/tmp, or $TMPDIR).
Example:
  t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
  mkdir -p "$t/home" "$t/run"
  HOME="$t/home" XDG_RUNTIME_DIR="$t/run" scripts/tests/session-comp.sh
MSG
    exit 2
fi

REPO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
SCRIPT="$REPO_ROOT/scripts/lume-session-comp"

bash -n "$SCRIPT"
echo "[OK] bash -n scripts/lume-session-comp"

exec python3 - "$SCRIPT" "$HOME" "$XDG_RUNTIME_DIR" <<'PY'
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

script = Path(sys.argv[1])
base_home = Path(sys.argv[2])
base_run = Path(sys.argv[3])

work = Path(tempfile.mkdtemp(prefix="case-", dir=str(base_home)))
run_work = Path(tempfile.mkdtemp(prefix="run-", dir=str(base_run)))
extra_pids = []
extra_procs = []

def reset_signals():
    for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM, signal.SIGQUIT):
        signal.signal(sig, signal.SIG_DFL)

def is_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    try:
        status = Path(f"/proc/{pid}/status").read_text()
        for line in status.splitlines():
            if line.startswith("State:") and "\tZ" in line:
                return False
    except (FileNotFoundError, ProcessLookupError):
        return False
    return True

def wait_for_pids(pids_file: Path, want: int, timeout: float = 3.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if pids_file.exists():
            lines = [l for l in pids_file.read_text().splitlines() if l.strip()]
            if len(lines) >= want:
                return [(int(l.split()[0]), l.split(None, 1)[1]) for l in lines]
        time.sleep(0.02)
    got = pids_file.read_text().splitlines() if pids_file.exists() else []
    raise AssertionError(f"Expected {want} pids in {pids_file}, got {len(got)}: {got}")

def assert_all_dead(pids, label: str, timeout: float = 2.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if not any(is_alive(p) for p, _ in pids):
            return
        time.sleep(0.02)
    alive = [(p, desc) for p, desc in pids if is_alive(p)]
    raise AssertionError(f"[{label}] surviving children: {alive}")

try:
    # Sterile minimal system tools: deliberately excludes real
    # dbus-update-activation-environment, systemctl, wl-paste, cliphist, etc.
    sys_bin = work / "sysbin"
    sys_bin.mkdir()
    for tool in ("bash", "env", "mkdir", "awk", "sleep", "setpriv", "tr", "chmod", "cat", "touch", "rm", "mv", "rmdir", "readlink", "stat"):
        p = shutil.which(tool)
        assert p, f"missing required tool: {tool}"
        (sys_bin / tool).symlink_to(p)

    def make_env(name: str, mode: str = "stay", with_wl: bool = True, with_clip: bool = True, spawn_user_app: bool = False):
        home = work / name / "home"
        run = run_work / name
        fbin = work / name / "bin"
        rec = work / name / "records"
        (home / ".config" / "hypr").mkdir(parents=True)
        run.mkdir(parents=True)
        fbin.mkdir(parents=True)
        rec.mkdir(parents=True)
        (home / "wall.jpg").write_bytes(b"fake")
        (home / ".config" / "hypr" / "wallpaper.conf").write_text(
            "wallpaper = ~/wall.jpg\nfit_mode = cover\n"
        )

        def write_exec(path: Path, body: str):
            path.write_text(body)
            path.chmod(0o755)

        write_exec(fbin / "gsettings", "#!/usr/bin/env bash\nexit 0\n")
        write_exec(
            fbin / "dbus-update-activation-environment",
            f'#!/usr/bin/env bash\nprintf "%s\\n" "$*" >> "{rec}/dbus.log"\nexit 0\n',
        )
        write_exec(
            fbin / "systemctl",
            f'#!/usr/bin/env bash\nprintf "%s\\n" "$*" >> "{rec}/systemctl.log"\nexit 0\n',
        )
        write_exec(fbin / "lume-comp", '#!/usr/bin/env bash\nprintf "%s\\n" "$1"\n')

        def make_daemon(dname: str, extra: str = ""):
            lines = [
                "#!/usr/bin/env bash",
                f'printf "%s %s\\n" "{dname}" "$*" >> "{rec}/order.log"',
                f'printf "%s %s %s\\n" "$$" "{dname}" "$*" >> "{rec}/pids.log"',
                f'echo "started {dname} $*"',
            ]
            if extra:
                lines.append(extra)
            if mode == "exit_fast":
                lines.append("sleep 0.1")
                lines.append("exit 0")
            elif mode == "ignore_term_launcherd" and dname == "lume-launcherd":
                lines.append('trap "" TERM')
                lines.append("while true; do sleep 0.2; done")
            else:
                lines.append("exec sleep 60")
            write_exec(fbin / dname, "\n".join(lines) + "\n")

        make_daemon("fake-polkit")
        make_daemon("swaybg")
        make_daemon("hypridle")
        make_daemon("lume-launcherd")
        make_daemon("lume-launcher-ui")
        bar_extra = ""
        if spawn_user_app:
            bar_extra = (
                f'/usr/bin/python3 -c \'import subprocess; '
                f'p = subprocess.Popen(["/usr/bin/sleep", "60"], start_new_session=True, '
                f'stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); '
                f'open("{rec}/user_app.pid", "w").write(str(p.pid))\''
            )
        make_daemon("lume-bar", bar_extra)
        if with_wl:
            make_daemon("wl-paste")
        if with_clip:
            write_exec(fbin / "cliphist", "#!/usr/bin/env bash\nexit 0\n")

        gen_env = {"HOME": str(home), "XDG_RUNTIME_DIR": str(run), "PATH": f"{fbin}:{sys_bin}"}
        res = subprocess.run([str(script)], env=gen_env, capture_output=True, text=True, check=True)
        inner = Path(res.stdout.strip())
        assert inner.is_file(), f"inner script not created: {inner}"
        subprocess.run(["bash", "-n", str(inner)], check=True)
        run_env = dict(gen_env)
        run_env["LUME_POLKIT_AGENT"] = str(fbin / "fake-polkit")
        return inner, run_env, rec, run

    def wait_user_app(rec: Path) -> int:
        deadline = time.monotonic() + 3.0
        pf = rec / "user_app.pid"
        while time.monotonic() < deadline:
            if pf.exists() and pf.read_text().strip():
                pid = int(pf.read_text().strip())
                extra_pids.append(pid)
                return pid
            time.sleep(0.02)
        raise AssertionError("user_app.pid not written")

    unrel = subprocess.Popen(
        ["/usr/bin/sleep", "60"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    extra_pids.append(unrel.pid)

    # 1. Startup, logs, cliphist watchers, order, and SIGTERM (with one child ignoring TERM)
    inner, env, rec, run = make_env("term", mode="ignore_term_launcherd", spawn_user_app=True)
    print("[OK] bash -n generated inner script")
    proc = subprocess.Popen(
        [str(inner)],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        preexec_fn=reset_signals,
    )
    pids = wait_for_pids(rec / "pids.log", 8)
    uapp = wait_user_app(rec)

    order_text = (rec / "order.log").read_text()
    assert "wl-paste --type text --watch cliphist store" in order_text
    assert "wl-paste --type image --watch cliphist store" in order_text
    for log_name in (
        "polkit.log",
        "wallpaper.log",
        "idle.log",
        "launcherd.log",
        "launcher-ui.log",
        "bar.log",
        "cliphist-text.log",
        "cliphist-image.log",
    ):
        lf = run / "lume-session" / log_name
        assert lf.is_file() and lf.stat().st_size > 0, f"missing/empty {lf}"
    inner_src = inner.read_text()
    positions = [
        inner_src.index(tok)
        for tok in (
            "polkit.log",
            "wallpaper.log",
            "idle.log",
            "bar.log",
            "launcherd.log",
            "launcher-ui.log",
            "cliphist-text.log",
            "cliphist-image.log",
        )
    ]
    assert positions == sorted(positions), f"startup order changed: {positions}"
    assert (rec / "dbus.log").is_file(), "fake dbus-update-activation-environment was not invoked"
    print("[OK] all 8 daemons + both cliphist watchers started in order and logged to $LOGDIR")

    proc.send_signal(signal.SIGTERM)
    _, err = proc.communicate(timeout=5)
    assert err == "", f"unexpected stderr on SIGTERM: {err!r}"
    assert_all_dead(pids, "SIGTERM")
    assert is_alive(unrel.pid) and is_alive(uapp), "user app or unrelated proc was killed"
    print(f"[OK] SIGTERM (rc={proc.returncode}) killed all 8 children, left user app + unrelated alive")

    # 2. SIGHUP and SIGINT
    for sig_name, sig in (("HUP", signal.SIGHUP), ("INT", signal.SIGINT)):
        inner, env, rec, _ = make_env(sig_name.lower(), mode="stay", spawn_user_app=True)
        proc = subprocess.Popen(
            [str(inner)],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            preexec_fn=reset_signals,
        )
        pids = wait_for_pids(rec / "pids.log", 8)
        uapp = wait_user_app(rec)
        proc.send_signal(sig)
        _, err = proc.communicate(timeout=5)
        assert err == "", f"unexpected stderr on SIG{sig_name}: {err!r}"
        assert_all_dead(pids, f"SIG{sig_name}")
        assert is_alive(uapp), f"user app killed on SIG{sig_name}"
        print(f"[OK] SIG{sig_name} (rc={proc.returncode}) killed all 8 children, left user app alive")

    # 3. SIGKILL (simulating lume-comp child.kill())
    inner, env, rec, _ = make_env("kill", mode="stay", spawn_user_app=True)
    proc = subprocess.Popen(
        [str(inner)],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        preexec_fn=reset_signals,
    )
    pids = wait_for_pids(rec / "pids.log", 8)
    uapp = wait_user_app(rec)
    proc.send_signal(signal.SIGKILL)
    proc.wait(timeout=5)
    assert_all_dead(pids, "SIGKILL")
    assert is_alive(uapp) and is_alive(unrel.pid), "user app or unrelated proc killed on SIGKILL"
    print(f"[OK] SIGKILL (rc={proc.returncode}) killed all 8 children via pdeathsig, user app alive")

    # 4a. Normal exit (all daemons exit cleanly -> wait returns 0)
    inner, env, rec, _ = make_env("normal", mode="exit_fast")
    res = subprocess.run(
        [str(inner)],
        env=env,
        capture_output=True,
        text=True,
        timeout=5,
        check=True,
        preexec_fn=reset_signals,
    )
    pids = wait_for_pids(rec / "pids.log", 8)
    assert res.stderr == "", f"unexpected stderr on normal exit: {res.stderr!r}"
    assert_all_dead(pids, "normal_exit")
    print("[OK] normal exit (rc=0) finished cleanly with 0 children remaining")

    # 4b. Early normal exit (EXIT trap while 8 children are still alive)
    inner, env, rec, _ = make_env("early", mode="stay", spawn_user_app=True)
    early_inner = inner.with_suffix(".early.sh")
    src = inner.read_text()
    assert src.rstrip().endswith("\nwait")
    early_inner.write_text(src.rsplit("\nwait", 1)[0] + "\nsleep 0.25\nexit 0\n")
    early_inner.chmod(0o700)
    res = subprocess.run(
        [str(early_inner)],
        env=env,
        capture_output=True,
        text=True,
        timeout=5,
        check=True,
        preexec_fn=reset_signals,
    )
    pids = wait_for_pids(rec / "pids.log", 8)
    uapp = wait_user_app(rec)
    assert res.stderr == "", f"unexpected stderr on early exit: {res.stderr!r}"
    assert_all_dead(pids, "early_normal_exit")
    assert is_alive(uapp) and is_alive(unrel.pid)
    print("[OK] early normal exit (EXIT trap, rc=0) killed all 8 live children, user app alive")

    # 5. Conditional cliphist watchers (missing cliphist or missing wl-paste)
    inner, env, rec, run = make_env("no_clip", mode="exit_fast", with_wl=True, with_clip=False)
    subprocess.run(
        [str(inner)],
        env=env,
        capture_output=True,
        text=True,
        timeout=5,
        check=True,
        preexec_fn=reset_signals,
    )
    assert not (run / "lume-session" / "cliphist-text.log").exists()
    assert not (run / "lume-session" / "cliphist-image.log").exists()
    assert "wl-paste" not in (rec / "order.log").read_text()
    print("[OK] without cliphist: neither clipboard watcher starts")

    inner, env, _, run = make_env("no_wl", mode="exit_fast", with_wl=False, with_clip=True)
    subprocess.run(
        [str(inner)],
        env=env,
        capture_output=True,
        text=True,
        timeout=5,
        check=True,
        preexec_fn=reset_signals,
    )
    assert not (run / "lume-session" / "cliphist-text.log").exists()
    assert not (run / "lume-session" / "cliphist-image.log").exists()
    print("[OK] without wl-paste: neither clipboard watcher starts")

    # 6. Portal refresh: runtime drop-in zz-lumeos.conf (including crash leftover),
    #    unset Hyprland env, daemon-reload, stop active stale portals, try-restart
    #    xdg-desktop-portal without blocking wallpaper/bar or failing on missing units,
    #    and remove drop-in + daemon-reload on exit (both SIGTERM and SIGKILL).
    inner, env, rec, run = make_env("portals", mode="stay")
    fbin = work / "portals" / "bin"
    dropin_dir = run / "systemd" / "user" / "xdg-desktop-portal.service.d"
    dropin = dropin_dir / "zz-lumeos.conf"
    stale_tmp = dropin_dir / "zz-lumeos.conf.tmp.99999"
    dropin_dir.mkdir(parents=True)
    dropin.write_text("[Service]\nEnvironment=XDG_CURRENT_DESKTOP=CRASH_LEFTOVER\n")
    stale_tmp.write_text("partial")

    systemctl_fake = fbin / "systemctl"
    systemctl_fake.write_text(
        f"""#!/usr/bin/env bash
printf "%s\\n" "$*" >> "{rec}/systemctl.log"
case "$*" in
    "--user is-active --quiet xdg-desktop-portal-hyprland.service"|"--user is-active --quiet xdg-desktop-portal-gtk.service")
        exit 0 ;;
    "--user is-active --quiet "*)
        exit 4 ;;
    "--user try-restart xdg-desktop-portal.service")
        sleep 0.4
        printf "done\\n" > "{rec}/portal_restarted"
        exit 0 ;;
esac
exit 0
"""
    )
    systemctl_fake.chmod(0o755)
    # Record whether Hyprland env leaked into lume-bar
    bar_path = fbin / "lume-bar"
    bar_src = bar_path.read_text()
    bar_path.write_text(
        bar_src.replace(
            'exec sleep 60',
            f'printf "cmd=%s sig=%s\\n" "${{HYPRLAND_CMD:-}}" "${{HYPRLAND_INSTANCE_SIGNATURE:-}}" > "{rec}/bar_hypr_env"\nexec sleep 60',
        )
    )
    bar_path.chmod(0o755)

    env_with_hypr = dict(env)
    env_with_hypr["HYPRLAND_CMD"] = "Hyprland"
    env_with_hypr["HYPRLAND_INSTANCE_SIGNATURE"] = "stale-sig-123"
    t0 = time.monotonic()
    proc = subprocess.Popen(
        [str(inner)],
        env=env_with_hypr,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        preexec_fn=reset_signals,
    )
    pids = wait_for_pids(rec / "pids.log", 8)
    startup_dt = time.monotonic() - t0
    # Bar and wallpaper must start BEFORE the 0.4s slow portal restart finishes.
    assert startup_dt < 0.35, f"portal restart delayed session startup ({startup_dt:.3f}s)"
    assert not (rec / "portal_restarted").exists(), "session startup waited for portal try-restart"
    assert dropin.is_file(), "runtime portal drop-in zz-lumeos.conf was not created"
    assert dropin.read_text() == "[Service]\nEnvironment=XDG_CURRENT_DESKTOP=LumeOS\n", (
        f"unexpected drop-in contents: {dropin.read_text()!r}"
    )
    assert not stale_tmp.exists(), "crash leftover .tmp file was not cleaned"

    deadline = time.monotonic() + 3.0
    while time.monotonic() < deadline and not (rec / "portal_restarted").exists():
        time.sleep(0.02)
    assert (rec / "portal_restarted").exists(), "xdg-desktop-portal try-restart did not finish"

    sc_lines = (rec / "systemctl.log").read_text().splitlines()
    unset_cmd = "--user unset-environment HYPRLAND_CMD HYPRLAND_INSTANCE_SIGNATURE"
    reload_cmd = "--user daemon-reload"
    stop_hypr = "--user stop xdg-desktop-portal-hyprland.service"
    stop_gtk = "--user stop xdg-desktop-portal-gtk.service"
    restart_xdp = "--user try-restart xdg-desktop-portal.service"
    assert unset_cmd in sc_lines, f"missing unset-environment in {sc_lines}"
    assert reload_cmd in sc_lines, f"missing daemon-reload in {sc_lines}"
    assert stop_hypr in sc_lines, f"active hyprland portal was not stopped: {sc_lines}"
    assert stop_gtk in sc_lines, f"active gtk portal was not stopped: {sc_lines}"
    assert "--user stop xdg-desktop-portal-kde.service" not in sc_lines, "inactive/missing unit was stopped"
    assert restart_xdp in sc_lines, f"missing xdg-desktop-portal try-restart: {sc_lines}"
    assert (
        sc_lines.index(unset_cmd)
        < sc_lines.index(reload_cmd)
        < sc_lines.index(stop_hypr)
        < sc_lines.index(restart_xdp)
    ), f"unexpected systemctl order: {sc_lines}"
    assert (rec / "bar_hypr_env").read_text().strip() == "cmd= sig=", "Hyprland env leaked into lume-bar"

    proc.send_signal(signal.SIGTERM)
    _, err = proc.communicate(timeout=5)
    assert err == "", f"unexpected stderr in portal test: {err!r}"
    assert_all_dead(pids, "portals")
    assert not dropin.exists(), "zz-lumeos.conf was not removed on SIGTERM"
    assert not dropin_dir.exists(), "empty drop-in directory was not removed on SIGTERM"
    sc_after = (rec / "systemctl.log").read_text().splitlines()
    assert sc_after.count(reload_cmd) == 2, f"expected 2 daemon-reloads (start+exit), got {sc_after}"
    assert sc_after[-1] == reload_cmd, f"expected final daemon-reload after exit, got {sc_after}"
    print(f"[OK] portal drop-in + refresh ran asynchronously ({startup_dt*1000:.0f}ms to daemons), replaced crash leftover, cleaned up on SIGTERM")

    # 6b. Portal drop-in cleanup even on SIGKILL (simulating lume-comp child.kill())
    inner, env, rec, run = make_env("portals_kill", mode="stay")
    dropin_dir = run / "systemd" / "user" / "xdg-desktop-portal.service.d"
    dropin = dropin_dir / "zz-lumeos.conf"
    proc = subprocess.Popen(
        [str(inner)],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        preexec_fn=reset_signals,
    )
    pids = wait_for_pids(rec / "pids.log", 8)
    deadline = time.monotonic() + 3.0
    while time.monotonic() < deadline:
        if (rec / "systemctl.log").exists() and "--user try-restart xdg-desktop-portal.service" in (rec / "systemctl.log").read_text():
            break
        time.sleep(0.02)
    assert dropin.is_file(), "zz-lumeos.conf missing before SIGKILL"
    proc.send_signal(signal.SIGKILL)
    proc.wait(timeout=5)
    assert_all_dead(pids, "portals_kill")
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline:
        if not dropin.exists() and (rec / "systemctl.log").read_text().splitlines().count("--user daemon-reload") >= 2:
            break
        time.sleep(0.02)
    assert not dropin.exists(), "zz-lumeos.conf survived SIGKILL"
    assert not dropin_dir.exists(), "empty drop-in dir survived SIGKILL"
    sc_kill = (rec / "systemctl.log").read_text().splitlines()
    assert sc_kill[-1] == "--user daemon-reload", f"missing daemon-reload after SIGKILL: {sc_kill}"
    print("[OK] portal drop-in removed and daemon-reload ran even after SIGKILL")

    # 7. Stale lume-launcherd verified per-PID via /proc/<pid>/exe (never loose name):
    #    7a) in-place upgraded binary (/proc/<pid>/exe ends with "(deleted)") replaced
    #        via SIGTERM without delaying lume-bar, while spoofed-comm and other-XDG
    #        decoys stay untouched;
    #    7b) different-path ELF binary replaced via SIGTERM;
    #    7c) same ELF binary (same inode, not deleted) kept untouched.
    real_py = os.path.realpath(sys.executable)

    def query_sock(path: Path, timeout: float = 1.0) -> str:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(timeout)
            s.connect(str(path))
            return s.recv(128).decode().strip()

    def live_launcherd_by_exe(target_xrd: str):
        uid_str = str(os.getuid())
        found = []
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit():
                continue
            try:
                status = (entry / "status").read_text()
                ruid = None
                state = ""
                for line in status.splitlines():
                    if line.startswith("Uid:"):
                        ruid = line.split()[1]
                    elif line.startswith("State:"):
                        state = line.split()[1]
                if ruid != uid_str or not state or state == "Z":
                    continue
                exe = os.readlink(entry / "exe")
                exe_clean = exe[:-10] if exe.endswith(" (deleted)") else exe
                if os.path.basename(exe_clean) != "lume-launcherd":
                    continue
                xrd = "/tmp"
                for item in (entry / "environ").read_bytes().split(b"\x00"):
                    if item.startswith(b"XDG_RUNTIME_DIR="):
                        val = item.split(b"=", 1)[1].decode("utf-8", "replace")
                        if val:
                            xrd = val
                        break
                if xrd != "/":
                    xrd = xrd.rstrip("/")
                if xrd == target_xrd.rstrip("/"):
                    found.append(int(entry.name))
            except (FileNotFoundError, ProcessLookupError, PermissionError, OSError):
                continue
        return found

    def make_sock_server_py(label: str, term_delay: float, exited_marker: Path | None, rec_dir: Path | None) -> str:
        return f"""import os, signal, socket, sys, time
from pathlib import Path

sock_path = Path(os.environ.get("XDG_RUNTIME_DIR", "/tmp")) / "lume-launcher.sock"
probe = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
try:
    probe.connect(str(sock_path))
    probe.close()
    sys.stderr.write(f"lume-launcherd: already running on {{sock_path}}\\n")
    sys.stderr.flush()
    sys.exit(0)
except OSError:
    probe.close()

try:
    sock_path.unlink()
except FileNotFoundError:
    pass
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(str(sock_path))
srv.listen(8)

if {rec_dir is not None!r}:
    with open({str(rec_dir / "order.log") if rec_dir else ""!r}, "a") as f:
        f.write("lume-launcherd serve\\n")
    with open({str(rec_dir / "pids.log") if rec_dir else ""!r}, "a") as f:
        f.write(f"{{os.getpid()}} lume-launcherd serve\\n")
    print("started lume-launcherd serve", flush=True)

if {term_delay > 0!r}:
    def on_term(_sig, _frame):
        time.sleep({term_delay!r})
        try:
            srv.close()
        except Exception:
            pass
        if {exited_marker is not None!r}:
            Path({str(exited_marker) if exited_marker else ""!r}).write_text("exited\\n")
        os._exit(0)
    signal.signal(signal.SIGTERM, on_term)

while True:
    conn, _ = srv.accept()
    with conn:
        try:
            conn.sendall(f"{label}:{{os.getpid()}}\\n".encode())
        except OSError:
            pass
"""

    def wait_sock_answer(sock_path: Path, expected: str, timeout: float = 3.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if sock_path.exists():
                try:
                    if query_sock(sock_path) == expected:
                        return
                except OSError:
                    pass
            time.sleep(0.02)
        raise AssertionError(f"socket {sock_path} never answered {expected!r}")

    # 7a. In-place replaced binary (/proc/<pid>/exe ends in "(deleted)") + decoys
    inner, env, rec, run = make_env("stale_deleted", mode="stay")
    case_dir = work / "stale_deleted"
    fbin = case_dir / "bin"
    other_bin = case_dir / "other_bin"
    other_bin.mkdir()
    other_run = run_work / "stale_deleted_other"
    other_run.mkdir()
    sock_path = run / "lume-launcher.sock"

    old_exited = rec / "old_exited"
    old_py = case_dir / "old_serve.py"
    old_py.write_text(make_sock_server_py("old", 0.45, old_exited, None))
    (case_dir / "serve").write_text(make_sock_server_py("new", 0.0, None, rec))

    # Install old ELF binary at fbin/lume-launcherd, start it, then replace in place.
    launcherd_elf = fbin / "lume-launcherd"
    launcherd_elf.unlink()
    shutil.copy2(real_py, launcherd_elf)
    launcherd_elf.chmod(0o755)
    stale_env = {"HOME": env["HOME"], "XDG_RUNTIME_DIR": str(run), "PATH": env["PATH"]}
    old_proc = subprocess.Popen(
        [str(launcherd_elf), str(old_py)],
        env=stale_env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    extra_pids.append(old_proc.pid)
    extra_procs.append(old_proc)
    wait_sock_answer(sock_path, f"old:{old_proc.pid}")

    # Replace fbin/lume-launcherd in place (new inode -> old_proc's /proc/pid/exe is "(deleted)").
    launcherd_elf.unlink()
    shutil.copy2(real_py, launcherd_elf)
    launcherd_elf.chmod(0o755)
    old_exe = os.readlink(f"/proc/{old_proc.pid}/exe")
    assert old_exe.endswith("/lume-launcherd (deleted)"), f"expected (deleted) exe, got {old_exe!r}"

    # Decoy 1: spoofed comm == "lume-launcherd" via #! script (exe is real python3, NOT lume-launcherd).
    decoy_comm_bin = other_bin / "lume-launcherd"
    decoy_comm_bin.write_text(f"#!{real_py}\nimport time\ntime.sleep(60)\n")
    decoy_comm_bin.chmod(0o755)
    decoy_comm = subprocess.Popen(
        [str(decoy_comm_bin)],
        env=stale_env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    extra_pids.append(decoy_comm.pid)
    extra_procs.append(decoy_comm)

    # Decoy 2: real ELF lume-launcherd in a different XDG_RUNTIME_DIR.
    decoy_xrd_bin = other_bin / "other_xrd" / "lume-launcherd"
    decoy_xrd_bin.parent.mkdir()
    shutil.copy2(real_py, decoy_xrd_bin)
    decoy_xrd_bin.chmod(0o755)
    decoy_xrd_env = dict(stale_env)
    decoy_xrd_env["XDG_RUNTIME_DIR"] = str(other_run)
    decoy_xrd = subprocess.Popen(
        [str(decoy_xrd_bin), "-c", "import time; time.sleep(60)"],
        env=decoy_xrd_env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    extra_pids.append(decoy_xrd.pid)
    extra_procs.append(decoy_xrd)

    deadline = time.monotonic() + 3.0
    while time.monotonic() < deadline:
        c1 = Path(f"/proc/{decoy_comm.pid}/comm").read_text().strip()
        e2 = os.readlink(f"/proc/{decoy_xrd.pid}/exe")
        if c1 == "lume-launcherd" and e2 == str(decoy_xrd_bin):
            break
        time.sleep(0.02)
    assert Path(f"/proc/{decoy_comm.pid}/comm").read_text().strip() == "lume-launcherd"
    assert os.readlink(f"/proc/{decoy_comm.pid}/exe") == real_py
    assert os.readlink(f"/proc/{decoy_xrd.pid}/exe") == str(decoy_xrd_bin)
    assert live_launcherd_by_exe(str(run)) == [old_proc.pid]

    t0 = time.monotonic()
    proc = subprocess.Popen(
        [str(inner)],
        env=env,
        cwd=str(case_dir),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        preexec_fn=reset_signals,
    )
    bar_deadline = time.monotonic() + 3.0
    bar_dt = None
    while time.monotonic() < bar_deadline:
        pf = rec / "pids.log"
        if pf.exists() and " lume-bar" in pf.read_text():
            bar_dt = time.monotonic() - t0
            break
        time.sleep(0.01)
    assert bar_dt is not None, "lume-bar never started"
    assert bar_dt < 0.35, f"stale lume-launcherd delayed lume-bar ({bar_dt:.3f}s)"
    assert not old_exited.exists(), "lume-bar waited for stale lume-launcherd shutdown"

    pids = wait_for_pids(rec / "pids.log", 8, timeout=4.0)
    new_pids = [p for p, desc in pids if desc.startswith("lume-launcherd")]
    assert len(new_pids) == 1, f"expected 1 new lume-launcherd, got {new_pids}"
    new_pid = new_pids[0]
    assert new_pid != old_proc.pid
    assert old_exited.exists(), "stale deleted lume-launcherd did not exit via SIGTERM"
    assert not is_alive(old_proc.pid), "stale deleted lume-launcherd still alive"
    assert os.readlink(f"/proc/{new_pid}/exe") == str(launcherd_elf)
    assert query_sock(sock_path) == f"new:{new_pid}"
    assert live_launcherd_by_exe(str(run)) == [new_pid]
    assert is_alive(decoy_comm.pid), "spoofed-comm process (different /proc/pid/exe) was killed!"
    assert is_alive(decoy_xrd.pid), "lume-launcherd in another XDG_RUNTIME_DIR was killed!"

    proc.send_signal(signal.SIGTERM)
    _, err = proc.communicate(timeout=5)
    assert err == "", f"unexpected stderr in stale_deleted test: {err!r}"
    assert_all_dead(pids, "stale_deleted")
    assert live_launcherd_by_exe(str(run)) == []
    print(f"[OK] deleted stale lume-launcherd replaced via /proc/pid/exe (lume-bar up in {bar_dt*1000:.0f}ms), spoofed-comm + other-XDG decoys intact")

    # 7b. Different-path ELF binary (not deleted, different inode) is also replaced
    inner, env, rec, run = make_env("stale_other_path", mode="stay")
    case_dir = work / "stale_other_path"
    fbin = case_dir / "bin"
    old_dir = case_dir / "old_bin"
    old_dir.mkdir()
    sock_path = run / "lume-launcher.sock"

    old_py = case_dir / "old_serve.py"
    old_py.write_text(make_sock_server_py("oldpath", 0.0, None, None))
    (case_dir / "serve").write_text(make_sock_server_py("newpath", 0.0, None, rec))

    old_elf = old_dir / "lume-launcherd"
    shutil.copy2(real_py, old_elf)
    old_elf.chmod(0o755)
    new_elf = fbin / "lume-launcherd"
    new_elf.unlink()
    shutil.copy2(real_py, new_elf)
    new_elf.chmod(0o755)

    stale_env = {"HOME": env["HOME"], "XDG_RUNTIME_DIR": str(run), "PATH": env["PATH"]}
    old_path_proc = subprocess.Popen(
        [str(old_elf), str(old_py)],
        env=stale_env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    extra_pids.append(old_path_proc.pid)
    extra_procs.append(old_path_proc)
    wait_sock_answer(sock_path, f"oldpath:{old_path_proc.pid}")
    assert os.readlink(f"/proc/{old_path_proc.pid}/exe") == str(old_elf)

    proc = subprocess.Popen(
        [str(inner)],
        env=env,
        cwd=str(case_dir),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        preexec_fn=reset_signals,
    )
    pids = wait_for_pids(rec / "pids.log", 8, timeout=4.0)
    new_pid = [p for p, desc in pids if desc.startswith("lume-launcherd")][0]
    assert not is_alive(old_path_proc.pid), "different-path lume-launcherd survived"
    assert query_sock(sock_path) == f"newpath:{new_pid}"
    assert live_launcherd_by_exe(str(run)) == [new_pid]
    proc.send_signal(signal.SIGTERM)
    _, err = proc.communicate(timeout=5)
    assert err == "", f"unexpected stderr in stale_other_path test: {err!r}"
    assert_all_dead(pids, "stale_other_path")
    print("[OK] different-path lume-launcherd replaced via /proc/pid/exe, only 1 alive")

    # 7c. Same ELF binary (same inode, not deleted) is kept untouched
    inner, env, rec, run = make_env("same_launcherd", mode="stay")
    case_dir = work / "same_launcherd"
    fbin = case_dir / "bin"
    sock_path = run / "lume-launcher.sock"

    same_py = case_dir / "same_serve.py"
    same_py.write_text(make_sock_server_py("same", 0.0, None, None))
    (case_dir / "serve").write_text(make_sock_server_py("dup", 0.0, None, rec))

    same_elf = fbin / "lume-launcherd"
    same_elf.unlink()
    shutil.copy2(real_py, same_elf)
    same_elf.chmod(0o755)

    stale_env = {"HOME": env["HOME"], "XDG_RUNTIME_DIR": str(run), "PATH": env["PATH"]}
    same_proc = subprocess.Popen(
        [str(same_elf), str(same_py)],
        env=stale_env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    extra_pids.append(same_proc.pid)
    extra_procs.append(same_proc)
    wait_sock_answer(sock_path, f"same:{same_proc.pid}")
    assert os.readlink(f"/proc/{same_proc.pid}/exe") == str(same_elf)

    proc = subprocess.Popen(
        [str(inner)],
        env=env,
        cwd=str(case_dir),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        preexec_fn=reset_signals,
    )
    pids = wait_for_pids(rec / "pids.log", 7, timeout=4.0)
    log_path = run / "lume-session" / "launcherd.log"
    deadline = time.monotonic() + 3.0
    while time.monotonic() < deadline:
        if log_path.exists() and "already running" in log_path.read_text():
            break
        time.sleep(0.02)
    assert "already running" in log_path.read_text(), f"expected already running in {log_path.read_text()!r}"
    assert is_alive(same_proc.pid), "same-binary lume-launcherd was killed unnecessarily"
    assert query_sock(sock_path) == f"same:{same_proc.pid}"
    assert live_launcherd_by_exe(str(run)) == [same_proc.pid]

    proc.send_signal(signal.SIGTERM)
    _, err = proc.communicate(timeout=5)
    assert err == "", f"unexpected stderr in same_launcherd test: {err!r}"
    assert_all_dead(pids, "same_launcherd")
    assert is_alive(same_proc.pid), "same-binary lume-launcherd was killed on session exit"
    print("[OK] same-binary lume-launcherd kept untouched, only 1 alive")

    # 9. lume-ui.slice scoping (bar first with 50 ms cap, launcherd + launcher-ui
    #    afterward, PPid + pdeathsig preserved, failure + hang fallbacks, and real
    #    systemd-run verification when available).
    ui_socks = []

    def ppid_of(pid: int) -> int:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("PPid:"):
                return int(line.split()[1])
        raise AssertionError(f"no PPid for {pid}")

    def setup_ui_slice_case(name: str, srun_mode: str = "exec", real_srun: bool = False):
        inner_u, env_u, rec_u, run_u = make_env(name, mode="stay")
        fbin_u = work / name / "bin"
        sd_dir = run_u / "systemd"
        sd_dir.mkdir(exist_ok=True)
        if real_srun:
            real_xrd = Path(f"/run/user/{os.getuid()}")
            (sd_dir / "private").symlink_to(real_xrd / "systemd" / "private")
            if (real_xrd / "bus").exists():
                (run_u / "bus").symlink_to(real_xrd / "bus")
                env_u["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={real_xrd / 'bus'}"
            (fbin_u / "systemd-run").symlink_to(shutil.which("systemd-run"))
        else:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.bind(str(sd_dir / "private"))
            ui_socks.append(s)
            srun_bin = fbin_u / "systemd-run"
            if srun_mode == "exec":
                srun_bin.write_text(
                    f"""#!/usr/bin/env bash
flags=()
while [[ $# -gt 0 ]]; do
    if [[ "$1" == "--" ]]; then shift; break; fi
    flags+=("$1")
    shift
done
printf "%s -- %s %s\\n" "${{flags[*]}}" "${{1:-}}" "${{!#}}" >> "{rec_u}/srun.log"
exec "$@"
"""
                )
            elif srun_mode == "fail_msg":
                srun_bin.write_text(
                    f'#!/usr/bin/env bash\nprintf "%s\\n" "$*" >> "{rec_u}/srun.log"\necho "Failed to start transient scope unit" >&2\nexit 1\n'
                )
            elif srun_mode == "fail_silent":
                srun_bin.write_text(
                    f'#!/usr/bin/env bash\nprintf "%s\\n" "$*" >> "{rec_u}/srun.log"\nexit 1\n'
                )
            elif srun_mode == "hang_bar_only":
                srun_bin.write_text(
                    f"""#!/usr/bin/env bash
printf "%s\\n" "$*" >> "{rec_u}/srun.log"
while [[ $# -gt 0 ]]; do
    if [[ "$1" == "--" ]]; then shift; break; fi
    shift
done
if [[ "${{1:-}}" == "lume-bar" ]]; then
    setpriv --pdeathsig=KILL -- sleep 30
fi
exec "$@"
"""
                )
            srun_bin.chmod(0o755)
        return inner_u, env_u, rec_u, run_u

    # 9a. Stub systemd-run: bar first, only the 3 UI daemons scoped, PPid + SIGTERM + SIGKILL
    for sig_name, sig in (("SIGTERM", signal.SIGTERM), ("SIGKILL", signal.SIGKILL)):
        inner, env, rec, _ = setup_ui_slice_case(f"uislice_stub_{sig_name.lower()}", srun_mode="exec")
        proc = subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
        pids = wait_for_pids(rec / "pids.log", 8)
        srun_lines = (rec / "srun.log").read_text().splitlines()
        assert len(srun_lines) == 3, f"expected 3 systemd-run calls, got {srun_lines}"
        assert srun_lines[0] == "--user --scope --slice=lume-ui.slice --collect --quiet --description=lume-bar -- lume-bar lume-bar", (
            f"lume-bar must enter lume-ui.slice first, got {srun_lines}"
        )
        assert any("--slice=lume-ui.slice" in l and "--description=lume-launcher-ui" in l and "lume-launcher-ui" in l for l in srun_lines[1:])
        assert any("--slice=lume-ui.slice" in l and "--description=" in l and "lume-launcherd" in l for l in srun_lines[1:])
        for p, desc in pids:
            assert ppid_of(p) == proc.pid, f"PPid mismatch for {desc}: {ppid_of(p)} != {proc.pid}"
        proc.send_signal(sig)
        if sig == signal.SIGTERM:
            _, err = proc.communicate(timeout=5)
            assert err == "", f"unexpected stderr: {err!r}"
        else:
            proc.wait(timeout=5)
        assert_all_dead(pids, f"uislice_stub_{sig_name}")
    print("[OK] lume-ui.slice stub (SIGTERM + SIGKILL): bar first, only 3 UI daemons scoped, PPid==inner")

    # 9b. Failure fallbacks (explicit error + silent exit 1)
    for mode in ("fail_msg", "fail_silent"):
        inner, env, rec, run = setup_ui_slice_case(f"uislice_{mode}", srun_mode=mode)
        proc = subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
        pids = wait_for_pids(rec / "pids.log", 8)
        for p, desc in pids:
            assert ppid_of(p) == proc.pid, f"fallback PPid broken for {desc}"
        assert "falling back to direct spawn" in (run / "lume-session" / "bar.log").read_text()
        proc.send_signal(signal.SIGKILL)
        proc.wait(timeout=5)
        assert_all_dead(pids, f"uislice_{mode}")
    print("[OK] lume-ui.slice failure fallbacks (fail_msg + fail_silent): all 3 UI daemons started directly and reaped")

    # 9c. Hung systemd-run on lume-bar: 50 ms cap lets launcherd + launcher-ui start
    #     promptly, then fallback starts lume-bar directly after LUME_UI_SLICE_TICKS.
    inner, env, rec, run = setup_ui_slice_case("uislice_hang_bar", srun_mode="hang_bar_only")
    env["LUME_UI_SLICE_TICKS"] = "35"  # 350 ms fallback cap, clearly > 50 ms bar-wait cap
    t0 = time.monotonic()
    proc = subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
    # launcherd and launcher-ui must start well before the 350 ms bar fallback triggers!
    others_dt = None
    deadline = time.monotonic() + 3.0
    while time.monotonic() < deadline:
        pf = rec / "pids.log"
        if pf.exists():
            txt = pf.read_text()
            if " lume-launcherd " in txt and " lume-launcher-ui " in txt:
                others_dt = time.monotonic() - t0
                break
        time.sleep(0.01)
    assert others_dt is not None, "launcherd and launcher-ui never started"
    assert others_dt < 0.25, f"hung bar systemd-run held back launcherd/launcher-ui ({others_dt:.3f}s)"
    pids = wait_for_pids(rec / "pids.log", 8, timeout=4.0)
    assert "timed out" in (run / "lume-session" / "bar.log").read_text()
    for p, desc in pids:
        assert ppid_of(p) == proc.pid, f"hang fallback PPid broken for {desc}"
    proc.send_signal(signal.SIGTERM)
    _, err = proc.communicate(timeout=5)
    assert err == "", f"unexpected stderr on hang fallback: {err!r}"
    assert_all_dead(pids, "uislice_hang_bar")
    print(f"[OK] lume-ui.slice 50ms cap + hang fallback: launcherd/launcher-ui up in {others_dt*1000:.0f}ms, hung bar fell back cleanly")

    # 9d. Real systemd-run --user --scope --slice=lume-ui.slice when user manager is live
    if Path(f"/run/user/{os.getuid()}/systemd/private").exists() and shutil.which("systemd-run"):
        inner, env, rec, _ = setup_ui_slice_case("uislice_real", real_srun=True)
        proc = subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
        pids = wait_for_pids(rec / "pids.log", 8, timeout=5.0)
        ui_names = {"lume-bar", "lume-launcherd", "lume-launcher-ui"}
        for p, desc in pids:
            dname = desc.split()[0]
            assert ppid_of(p) == proc.pid, f"real systemd-run broke PPid for {dname}"
            cg = Path(f"/proc/{p}/cgroup").read_text().strip()
            if dname in ui_names:
                assert "/lume-ui.slice/" in cg and cg.endswith(".scope"), f"{dname} not in lume-ui.slice: {cg}"
            else:
                assert "/lume-ui.slice/" not in cg, f"non-UI daemon {dname} leaked into lume-ui.slice: {cg}"
        proc.send_signal(signal.SIGKILL)
        proc.wait(timeout=5)
        assert_all_dead(pids, "uislice_real_SIGKILL")
        print("[OK] real systemd-run: bar/launcherd/launcher-ui in lume-ui.slice/*.scope, others outside, PPid==inner, SIGKILL reaped all 8")

    for s in ui_socks:
        try:
            s.close()
        except Exception:
            pass

    print("ALL SESSION TESTS PASSED")
finally:
    for p in extra_pids:
        try:
            os.kill(p, signal.SIGKILL)
        except ProcessLookupError:
            pass
    for sp in [unrel, *extra_procs]:
        try:
            sp.wait(timeout=1)
        except Exception:
            pass
    shutil.rmtree(work, ignore_errors=True)
    shutil.rmtree(run_work, ignore_errors=True)
PY
