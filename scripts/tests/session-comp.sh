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
    for tool in ("bash", "env", "mkdir", "awk", "sleep", "tail", "setpriv", "tr", "chmod", "cat", "touch", "rm", "mv", "cp", "rmdir", "readlink", "stat"):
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
        write_exec(fbin / "lume-comp", '#!/usr/bin/env bash\nprintf "%s\\n" "${@: -1}"\n')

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
        make_daemon("lume-idle")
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

        gen_env = {
            "HOME": str(home),
            "XDG_RUNTIME_DIR": str(run),
            "PATH": f"{fbin}:{sys_bin}",
            "LUME_FIRSTBOOT_SETUP": "",
        }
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
            "bar.log",
            "polkit.log",
            "wallpaper.log",
            "idle.log",
            "launcherd.log",
            "launcher-ui.log",
            "cliphist-text.log",
            "cliphist-image.log",
        )
    ]
    assert positions == sorted(positions), f"startup order changed: {positions}"
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline and not (rec / "dbus.log").is_file():
        time.sleep(0.01)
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

    dbus_fake = fbin / "dbus-update-activation-environment"
    dbus_fake.write_text(
        f"""#!/usr/bin/env bash
sleep 0.2
printf "dbus %s\\n" "$*" >> "{rec}/env_order.log"
printf "%s\\n" "$*" >> "{rec}/dbus.log"
exit 0
"""
    )
    dbus_fake.chmod(0o755)
    systemctl_fake = fbin / "systemctl"
    systemctl_fake.write_text(
        f"""#!/usr/bin/env bash
printf "systemctl %s\\n" "$*" >> "{rec}/env_order.log"
printf "%s\\n" "$*" >> "{rec}/systemctl.log"
case "$*" in
    "--user is-active --quiet xdg-desktop-portal-hyprland.service"|"--user is-active --quiet xdg-desktop-portal-gtk.service")
        exit 0 ;;
    "--user is-active --quiet "*)
        exit 4 ;;
    "--user try-restart xdg-desktop-portal.service")
        sleep 0.25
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
    env_order = (rec / "env_order.log").read_text().splitlines()
    assert env_order[0].startswith("dbus --systemd "), f"dbus export must precede systemctl portal ops: {env_order}"
    assert (rec / "bar_hypr_env").read_text().strip() == "cmd= sig=", "Hyprland env leaked into lume-bar"

    # The session's own target (lume-sidecar.service hangs on it, gated by its opt-in) is
    # restarted after the environment reached systemd: graphical-session.target never
    # comes up under lume-comp.
    target_up = "--user restart lume-comp-session.target"
    target_down = "--user stop --no-block lume-comp-session.target"
    deadline = time.monotonic() + 3.0
    while time.monotonic() < deadline and target_up not in (rec / "systemctl.log").read_text().splitlines():
        time.sleep(0.02)
    sc_lines = (rec / "systemctl.log").read_text().splitlines()
    assert target_up in sc_lines, f"lume-comp-session.target was not started: {sc_lines}"
    assert sc_lines.index(reload_cmd) < sc_lines.index(target_up), f"session target before daemon-reload: {sc_lines}"
    env_order = (rec / "env_order.log").read_text().splitlines()
    assert env_order.index("systemctl " + target_up) > 0 and env_order[0].startswith("dbus --systemd "), (
        f"session target started before the environment was exported: {env_order}"
    )
    assert target_down not in sc_lines, f"session target stopped while the session runs: {sc_lines}"

    proc.send_signal(signal.SIGTERM)
    _, err = proc.communicate(timeout=5)
    assert err == "", f"unexpected stderr in portal test: {err!r}"
    assert_all_dead(pids, "portals")
    assert not dropin.exists(), "zz-lumeos.conf was not removed on SIGTERM"
    assert not dropin_dir.exists(), "empty drop-in directory was not removed on SIGTERM"
    sc_after = (rec / "systemctl.log").read_text().splitlines()
    assert sc_after.count(reload_cmd) == 2, f"expected 2 daemon-reloads (start+exit), got {sc_after}"
    assert sc_after[-1] == reload_cmd, f"expected final daemon-reload after exit, got {sc_after}"
    assert sc_after.count(target_down) == 1 and sc_after.index(target_down) > sc_after.index(target_up), (
        f"lume-comp-session.target not stopped once at the end of the session: {sc_after}"
    )
    print(f"[OK] portal drop-in + refresh ran asynchronously ({startup_dt*1000:.0f}ms to daemons), replaced crash leftover, cleaned up on SIGTERM; lume-comp-session.target up after the env, down at the end")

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
    assert "--user stop --no-block lume-comp-session.target" in sc_kill, (
        f"lume-comp-session.target survived SIGKILL: {sc_kill}"
    )
    print("[OK] portal drop-in removed, session target stopped and daemon-reload ran even after SIGKILL")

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

    # 8. Single gsettings batch reads cursor-theme (with spaces), cursor-size,
    #    icon-theme, and color-scheme in one call without leaking internal vars.
    gs_home = work / "gs_batch" / "home"
    gs_run = run_work / "gs_batch"
    gs_bin = work / "gs_batch" / "bin"
    gs_rec = work / "gs_batch" / "rec"
    (gs_home / ".config" / "hypr").mkdir(parents=True)
    gs_run.mkdir(parents=True)
    gs_bin.mkdir(parents=True)
    gs_rec.mkdir(parents=True)
    (gs_home / "dark.jpg").write_bytes(b"dark")
    (gs_home / "light.jpg").write_bytes(b"light")
    (gs_home / ".config" / "hypr" / "wallpaper.conf").write_text(
        "per_scheme = on\nwallpaper_dark = ~/dark.jpg\nwallpaper_light = ~/light.jpg\n"
    )
    gs_stub = gs_bin / "gsettings"
    gs_stub.write_text(
        f"""#!/usr/bin/env bash
printf "%s\\n" "$*" >> "{gs_rec}/gsettings.calls"
cat <<'OUT'
org.gnome.desktop.interface color-scheme 'prefer-dark'
org.gnome.desktop.interface cursor-size 32
org.gnome.desktop.interface cursor-theme 'Bibata Modern Ice'
org.gnome.desktop.interface icon-theme 'WhiteSur-yaru-dark'
OUT
"""
    )
    gs_stub.chmod(0o755)
    comp_stub = gs_bin / "lume-comp"
    comp_stub.write_text(
        f"""#!/usr/bin/env bash
printf "XCURSOR_THEME=%s\\nXCURSOR_SIZE=%s\\nQS_ICON_THEME=%s\\nBOOT_SCHEME=%s\\n" \
    "$XCURSOR_THEME" "$XCURSOR_SIZE" "$QS_ICON_THEME" "${{_LUME_BOOT_COLOR_SCHEME:-}}" > "{gs_rec}/comp.env"
printf "%s\\n" "${{@: -1}}"
"""
    )
    comp_stub.chmod(0o755)
    swaybg_stub = gs_bin / "swaybg"
    swaybg_stub.write_text(
        f"""#!/usr/bin/env bash
printf "ARGS=%s\\nBOOT_SCHEME=%s\\n" "$*" "${{_LUME_BOOT_COLOR_SCHEME:-}}" > "{gs_rec}/swaybg.out"
exit 0
"""
    )
    swaybg_stub.chmod(0o755)
    gs_env = {"HOME": str(gs_home), "XDG_RUNTIME_DIR": str(gs_run), "PATH": f"{gs_bin}:{sys_bin}"}
    res = subprocess.run([str(script)], env=gs_env, capture_output=True, text=True, check=True)
    gs_inner = Path(res.stdout.strip())
    comp_env_txt = (gs_rec / "comp.env").read_text()
    assert "XCURSOR_THEME=Bibata Modern Ice\n" in comp_env_txt, comp_env_txt
    assert "XCURSOR_SIZE=32\n" in comp_env_txt, comp_env_txt
    assert "QS_ICON_THEME=WhiteSur-yaru-dark\n" in comp_env_txt, comp_env_txt
    run_gs_env = dict(gs_env)
    run_gs_env["_LUME_BOOT_COLOR_SCHEME"] = "prefer-dark"
    run_gs_env["LUME_POLKIT_AGENT"] = ""
    subprocess.run([str(gs_inner)], env=run_gs_env, capture_output=True, text=True, timeout=5, check=True, preexec_fn=reset_signals)
    gs_calls = (gs_rec / "gsettings.calls").read_text().splitlines()
    assert gs_calls == ["list-recursively org.gnome.desktop.interface"], f"expected 1 batched gsettings call, got {gs_calls}"
    swaybg_out = (gs_rec / "swaybg.out").read_text()
    assert f"{gs_home}/dark.jpg" in swaybg_out, swaybg_out
    assert "BOOT_SCHEME=\n" in swaybg_out, f"internal _LUME_BOOT_COLOR_SCHEME leaked: {swaybg_out}"
    print("[OK] single batched gsettings call (spaces preserved, dark wallpaper selected, no env leak)")

    # 9. lume-ui.slice scoping (stubbed systemd-run only — never touches host systemd):
    #    9a) bar first, 3 UI daemons scoped, no SYSTEMD_BUS_TIMEOUT, portals wait for UI slice;
    #    9b) early crash printing "Failed to ..." is NOT relaunched (marker-based);
    #    9c) hung bar (50 ms cap) + failed launcherd fall back with PPid==inner.
    ui_socks = []
    ppid_of = lambda p: int(next(l.split()[1] for l in Path(f"/proc/{p}/status").read_text().splitlines() if l.startswith("PPid:")))

    def setup_ui_slice(name: str, srun_body: str):
        inner, env, rec, run = make_env(name, mode="stay")
        fbin = work / name / "bin"
        (run / "systemd").mkdir(parents=True, exist_ok=True)
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.bind(str(run / "systemd" / "private")); sock.listen(4); ui_socks.append(sock)
        for tool_name, tag in (("dbus-update-activation-environment", "portal_dbus"), ("systemctl", "portal_sc")):
            p = fbin / tool_name
            p.write_text(f'#!/usr/bin/env bash\nprintf "%s %s\\n" "{tag}" "$*" >> "{rec}/events.log"\n')
            p.chmod(0o755)
        srun = fbin / "systemd-run"
        srun.write_text(srun_body.replace("{rec}", str(rec))); srun.chmod(0o755)
        return inner, env, rec, fbin

    def wait_portal_reload(rec: Path):
        dl = time.monotonic() + 3.0
        while time.monotonic() < dl:
            if (rec / "events.log").exists() and "portal_sc --user daemon-reload" in (rec / "events.log").read_text():
                return
            time.sleep(0.01)
        raise AssertionError("portal daemon-reload never ran")

    def assert_children(proc, pids):
        # lume-bar and lume-idle have the one that brings them back in between.
        for p, desc in pids:
            up = ppid_of(p)
            assert (ppid_of(up) if desc.startswith(("lume-bar", "lume-idle")) else up) == proc.pid, (p, desc)

    srun_ok = '#!/usr/bin/env bash\nopts=(); desc=""\nwhile (( $# > 0 )); do case "$1" in --description=*) desc="${1#--description=}"; opts+=("$1"); shift;; --) shift; break;; *) opts+=("$1"); shift;; esac; done\nprintf "timeout=%s opts=%s\\n" "${SYSTEMD_BUS_TIMEOUT:-}" "${opts[*]}" >> "{rec}/srun.log"\nprintf "ui_enter %s\\n" "$desc" >> "{rec}/events.log"\nexec "$@"\n'
    inner, env, rec, fbin = setup_ui_slice("uislice_ok", srun_ok)
    bar_p = fbin / "lume-bar"
    bar_p.write_text(bar_p.read_text().replace("exec sleep 60", f'printf "sbt=%s\\n" "${{SYSTEMD_BUS_TIMEOUT:-}}" > "{rec}/bar.env"\nexec sleep 60'))
    proc = subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
    pids = wait_for_pids(rec / "pids.log", 8)
    wait_portal_reload(rec)
    srun_lines = (rec / "srun.log").read_text().splitlines()
    assert len(srun_lines) == 3 and all("timeout= " in l and "--slice=lume-ui.slice" in l for l in srun_lines), srun_lines
    assert srun_lines[0].endswith("--description=lume-bar"), srun_lines
    assert (rec / "bar.env").read_text().strip() == "sbt=", "SYSTEMD_BUS_TIMEOUT leaked"
    events = (rec / "events.log").read_text().splitlines()
    ui_idx = [i for i, l in enumerate(events) if l.startswith("ui_enter ")]
    portal_idx = [i for i, l in enumerate(events) if l.startswith("portal_")]
    assert len(ui_idx) == 3 and portal_idx and max(ui_idx) < min(portal_idx), events
    assert_children(proc, pids)
    proc.send_signal(signal.SIGKILL); proc.wait(timeout=5); assert_all_dead(pids, "uislice_ok")

    inner, env, rec, fbin = setup_ui_slice("uislice_crash", srun_ok)
    (fbin / "lume-bar").write_text(f'#!/usr/bin/env bash\nprintf "bar\\n" >> "{rec}/bar_runs.log"\necho "Failed to connect" >&2\nexit 1\n')
    (fbin / "lume-bar").chmod(0o755)
    proc = subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
    pids = wait_for_pids(rec / "pids.log", 7); wait_portal_reload(rec)
    assert (rec / "bar_runs.log").read_text().splitlines() == ["bar"], "crashed bar relaunched"
    proc.send_signal(signal.SIGTERM); _, err = proc.communicate(timeout=5); assert err == ""; assert_all_dead(pids, "uislice_crash")

    srun_fb = '#!/usr/bin/env bash\ndesc=""\nwhile (( $# > 0 )); do case "$1" in --description=*) desc="${1#--description=}"; shift;; --) shift; break;; *) shift;; esac; done\ncase "$desc" in lume-bar) exec sleep 60;; lume-launcherd) exit 1;; *) exec "$@";; esac\n'
    inner, env, rec, _ = setup_ui_slice("uislice_fb", srun_fb)
    env["LUME_UI_SLICE_TICKS"] = "35"
    t0 = time.monotonic()
    proc = subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
    dl = time.monotonic() + 3.0
    while time.monotonic() < dl and not ((rec / "pids.log").exists() and " lume-launcherd " in (rec / "pids.log").read_text() and " lume-launcher-ui " in (rec / "pids.log").read_text()):
        time.sleep(0.01)
    assert time.monotonic() - t0 < 0.25, "hung bar held back others"
    pids = wait_for_pids(rec / "pids.log", 8, timeout=4.0)
    assert_children(proc, pids)
    proc.send_signal(signal.SIGTERM); _, err = proc.communicate(timeout=5); # Bash may say that it killed the hung one.
    assert all("Killed" in l for l in err.splitlines()), err; assert_all_dead(pids, "uislice_fb")

    #    9d) a living child is never taken for a dead one while it changes its name (it did: the login
    #        stayed in a wait for a program that does not end, with no session target);
    churn = work / "churn.sh"
    churn.write_text(
        "#!/usr/bin/env bash\n" + inner.read_text().split("\n_is_live_own_child() {", 1)[1].split("\n}\n", 1)[0].join(("_is_live_own_child() {", "\n}\n"))
        + """bash -c 'while :; do for n in setpriv systemd-run bash; do echo $n > /proc/self/comm; done; done' &
c=$!; sleep 0.2; wrong=0
for (( i = 0; i < 3000; i++ )); do _is_live_own_child "$c" || wrong=$(( wrong + 1 )); done
kill -0 "$c" || { echo "it ended"; exit 2; }
kill -KILL "$c"; sleep 0.2; _is_live_own_child "$c" && { echo "a dead one is told alive"; exit 3; }
echo "$wrong"
"""
    )
    r = subprocess.run(["bash", str(churn)], capture_output=True, text=True, timeout=60)
    assert r.returncode == 0 and r.stdout.strip() == "0", f"living child told dead: {r.returncode} {r.stdout!r} {r.stderr!r}"

    #    9e) the interface is waited for without an end, or one in it does not go even by KILL: the
    #        portals and the session's target come up all the same, and it gets no second copy;
    def restarted(rec: Path) -> int:
        ev = rec / "events.log"
        return ev.read_text().count("restart lume-comp-session.target") if ev.exists() else 0

    def stuck(name: str, srun: str, extra: str):
        inner, env, rec, _ = setup_ui_slice(name, srun)
        env["LUME_UI_SLICE_TICKS"] = "5"
        src = inner.read_text()
        assert src.count('\n_UI_DONE="') == 1
        inner.write_text(src.replace('\n_UI_DONE="', f'\n{extra}\n_UI_DONE="'))
        return subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals), rec, Path(env["XDG_RUNTIME_DIR"])

    no_end = '_watch_ui_slice_fallbacks() { wait "${_UI_PIDS[0]}"; }'
    proc, rec, run = stuck("uislice_stuck", srun_ok, no_end)
    pids = wait_for_pids(rec / "pids.log", 8)
    dl = time.monotonic() + 8.0
    while time.monotonic() < dl and not restarted(rec): time.sleep(0.02)
    assert restarted(rec) == 1, "no session target: the script waits for its interface"
    assert "after 3 s" in (run / "lume-session" / "portals.log").read_text()
    proc.send_signal(signal.SIGTERM); proc.communicate(timeout=5); assert_all_dead(pids, "uislice_stuck")

    proc, rec, run = stuck("uislice_deaf", srun_fb, "_is_live_own_child() { return 0; }")
    dl = time.monotonic() + 8.0
    while time.monotonic() < dl and not restarted(rec): time.sleep(0.02)
    assert restarted(rec) == 1, "no session target: one of the interface does not go"
    time.sleep(0.3)
    assert "does not end; going on" in (run / "lume-session" / "bar.log").read_text(), "not said in the log"
    assert " lume-bar " not in (rec / "pids.log").read_text(), "a second bar beside one that did not go"
    pids = wait_for_pids(rec / "pids.log", 5)
    proc.send_signal(signal.SIGKILL); proc.wait(timeout=5); assert_all_dead(pids, "uislice_deaf")

    #    9f) the session ends while they are waited for: nothing is left, and its target stays down.
    for sig in (signal.SIGTERM, signal.SIGKILL):
        proc, rec, run = stuck(f"uislice_end{sig}", srun_ok, no_end)
        pids = wait_for_pids(rec / "pids.log", 8)
        kids = [int(p) for p in Path(f"/proc/{proc.pid}/task/{proc.pid}/children").read_text().split()]
        time.sleep(0.5)
        proc.send_signal(sig); proc.communicate(timeout=5)
        assert_all_dead(pids + [(k, "child of the session") for k in kids], f"uislice_end{sig}")
        time.sleep(3.5)
        assert restarted(rec) == 0, f"signal {sig}: the target of a session that is over came up"

    #        The same with the portals being restarted already.
    inner, env, rec, fbin = setup_ui_slice("uislice_late", srun_ok)
    (fbin / "systemctl").write_text(
        f'#!/usr/bin/env bash\nprintf "portal_sc %s\\n" "$*" >> "{rec}/events.log"\n'
        'case "$*" in *try-restart*) sleep 0.3;; *daemon-reload*) sleep 0.6;; esac\n'
    )
    proc = subprocess.Popen([str(inner)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
    pids = wait_for_pids(rec / "pids.log", 8)
    dl = time.monotonic() + 5.0
    while time.monotonic() < dl and "try-restart" not in (rec / "events.log").read_text(): time.sleep(0.01)
    proc.send_signal(signal.SIGTERM); proc.communicate(timeout=8); assert_all_dead(pids, "uislice_late")
    time.sleep(0.5)
    events = (rec / "events.log").read_text()
    assert "stop --no-block lume-comp-session.target" in events and restarted(rec) == 0, f"the target came up as the session ended: {events}"
    for s in ui_socks: s.close()
    print("[OK] lume-ui.slice: scoped order, no timeout leak, portals after UI, crash no-relaunch, hang/fail fallback, never holds back the session target")

    # 10. lume-desktop: scoped in lume-ui.slice like the other UIs; a crash restarts it 1 s later,
    #     a clean exit ("already running") does not, nor a crash once the Wayland socket is gone,
    #     and 5 restarts a minute at most; the session's TERM takes the restarted copy down too.
    #     The real systemd-run replaces ${...} in its arguments, so the stub flags any in the program.
    wl_socks = []
    srun_desk = srun_ok.replace(
        'exec "$@"\n',
        'if [[ "$desc" == lume-desktop || "$desc" == lume-bar ]]; then for a in "$@"; do [[ "$a" == *\'${\'* ]] && printf "%s\\n" "$a" >> "{rec}/expanded.log"; done; fi\nexec "$@"\n',
    )
    assert srun_desk != srun_ok

    def desktop_case(name: str, body: str, with_sock: bool = True, prog: str = "lume-desktop", short=(), display: str = "wayland-t", comp: bool = False):
        inner, env, rec, fbin = setup_ui_slice(name, srun_desk)
        runs = rec / "desktop_runs.log"
        (fbin / prog).write_text(
            f'#!/usr/bin/env bash\nprintf "%s\\n" "$$" >> "{runs}"\nmapfile -t r < "{runs}"; n=${{#r[@]}}\n{body}\n'
        )
        (fbin / prog).chmod(0o755)
        env["WAYLAND_DISPLAY"] = display
        if short:
            text = inner.read_text()
            for a, b in short:
                assert text.count(a) == 1, a
                text = text.replace(a, b)
            inner.write_text(text)
        if with_sock:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            s.bind(str(Path(env["XDG_RUNTIME_DIR"]) / display)); wl_socks.append(s)
        cmd = ["bash", "-c", '"$1" & wait', "a-lume-comp", str(inner)] if comp else [str(inner)]
        proc = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
        pids = wait_for_pids(rec / "pids.log", 8 if prog == "lume-desktop" else 7)
        return proc, pids, rec, runs, Path(env["XDG_RUNTIME_DIR"]) / "lume-session" / f"{prog.removeprefix('lume-')}.log"

    def desktop_runs(runs: Path, want: int, timeout: float):
        dl = time.monotonic() + timeout
        while time.monotonic() < dl:
            got = [int(l) for l in runs.read_text().split()] if runs.exists() else []
            if len(got) >= want:
                return got
            time.sleep(0.02)
        raise AssertionError(f"it ran {runs.read_text().split() if runs.exists() else []}, wanted {want} runs")

    def stop_session(proc, pids, label: str, more=()):
        proc.send_signal(signal.SIGTERM); _, err = proc.communicate(timeout=5)
        assert err == "", f"[{label}] stderr: {err!r}"
        assert_all_dead(list(pids) + [(p, "lume-desktop") for p in more], label)

    proc, pids, rec, runs, dlog = desktop_case("desk_crash", 'if (( n == 1 )); then exit 101; fi\nexec sleep 60')
    first, second = desktop_runs(runs, 2, 3.0)[:2]
    srun_lines = (rec / "srun.log").read_text().splitlines()
    assert any(l.endswith("--description=lume-desktop") and "--slice=lume-ui.slice" in l for l in srun_lines), srun_lines
    assert "lume-desktop exited with 101; restarting" in dlog.read_text(), dlog.read_text()
    assert not (rec / "expanded.log").exists(), "systemd-run would expand ${...} in the lume-desktop program"
    assert is_alive(second), "restarted lume-desktop is not running"
    stop_session(proc, pids, "desk_crash", [second])

    proc, pids, rec, runs, dlog = desktop_case("desk_zero", "exit 0")
    desktop_runs(runs, 1, 3.0); time.sleep(1.5)
    assert len(runs.read_text().split()) == 1, "clean exit (already running) was restarted"
    stop_session(proc, pids, "desk_zero")

    proc, pids, rec, runs, dlog = desktop_case("desk_nowl", "exit 101", with_sock=False)
    desktop_runs(runs, 1, 3.0); time.sleep(1.5)
    assert len(runs.read_text().split()) == 1, "restarted without a Wayland socket"
    stop_session(proc, pids, "desk_nowl")

    proc, pids, rec, runs, dlog = desktop_case("desk_loop", "exit 1")
    desktop_runs(runs, 6, 9.0); time.sleep(1.5)
    assert len(runs.read_text().split()) == 6, f"crash loop not capped: {runs.read_text().split()}"
    assert "5 restarts in a minute; giving up" in dlog.read_text(), dlog.read_text()
    stop_session(proc, pids, "desk_loop")
    print("[OK] lume-desktop: lume-ui.slice, crash restarts, clean exit / no Wayland / 5 a minute stop, TERM takes it down")

    # 10b. lume-bar comes back the same way, and from an exit 0 too (it has no second copy that
    #      gives way); never beside another bar of this session, which it waits for; the others
    #      (another session's, a --preview) do not hold it.
    proc, pids, rec, runs, blog = desktop_case("bar_back", 'if (( n == 1 )); then exit 0; fi\nif (( n == 2 )); then exit 1; fi\nexec sleep 60', prog="lume-bar")
    third = desktop_runs(runs, 3, 5.0)[2]
    assert not (rec / "expanded.log").exists(), "systemd-run would expand ${...} in the lume-bar program"
    for rc in (0, 1):
        assert f"lume-bar exited with {rc}; restarting" in blog.read_text(), blog.read_text()
    assert is_alive(third)
    os.kill(third, signal.SIGKILL)
    fourth = desktop_runs(runs, 4, 3.0)[3]
    stop_session(proc, pids, "bar_back", [fourth])

    proc, pids, rec, runs, blog = desktop_case("bar_nowl", "exit 1", with_sock=False, prog="lume-bar")
    desktop_runs(runs, 1, 3.0); time.sleep(1.5)
    assert len(runs.read_text().split()) == 1, "lume-bar restarted without a Wayland socket"
    stop_session(proc, pids, "bar_nowl")

    proc, pids, rec, runs, blog = desktop_case("bar_loop", "exit 1", prog="lume-bar", short=[("rest sleep 30", "rest sleep 3")])
    desktop_runs(runs, 6, 9.0); time.sleep(2)
    assert len(runs.read_text().split()) == 6, f"lume-bar's loop does not slow down: {runs.read_text().split()}"
    slow = "lume-bar exited with 1, 5 restarts in a minute; now one every 30 s"
    assert slow in blog.read_text(), blog.read_text()
    desktop_runs(runs, 8, 9.0)
    assert blog.read_text().count("lume-session: ") == 6, "the slow retries fill the log: " + blog.read_text()
    stop_session(proc, pids, "bar_loop")

    # Slow, it stays slow while the bar does not last (a minute, here 5 s); once it did, a fall is as the first.
    proc, pids, rec, runs, blog = desktop_case("bar_lasts", "if (( n < 8 )); then exit 1; fi\nif (( n == 8 )); then sleep 6; exit 1; fi\nexec sleep 60",
        prog="lume-bar", short=[("rest sleep 30", "rest sleep 3"), ("SECONDS - since >= 60", "SECONDS - since >= 5"), ("SECONDS - ran )) -ge 60", "SECONDS - ran )) -ge 5")])
    last = desktop_runs(runs, 9, 30.0)[8]
    assert blog.read_text().rstrip().endswith("lume-bar exited with 1; restarting"), blog.read_text()
    stop_session(proc, pids, "bar_lasts", [last])

    # Another bar: a real program of that name, as /proc sees it. `echo` stays, with any argument,
    # while nobody reads what it wrote.
    real_bar = work / "realbar" / "lume-bar"
    real_bar.parent.mkdir()
    shutil.copy2(os.path.realpath(shutil.which("echo")), real_bar)
    full_r, full_w = os.pipe()
    os.set_blocking(full_w, False)
    try:
        while True:
            os.write(full_w, b"x" * 4096)
    except BlockingIOError:
        os.set_blocking(full_w, True)

    def other_bar(run_dir: str, *args, display="wayland-t"):
        env = {"PATH": "/usr/bin", "XDG_RUNTIME_DIR": run_dir} | ({"WAYLAND_DISPLAY": display} if display else {})
        p = subprocess.Popen(["echo", *(args or ("bar",))], executable=str(real_bar), env=env, stdin=subprocess.DEVNULL, stdout=full_w)
        extra_procs.append(p)
        time.sleep(0.1)
        assert p.poll() is None and Path(f"/proc/{p.pid}/comm").read_text().strip() == "lume-bar"
        return p
    # The socket is the same however it is named: {run} is the session's runtime dir.
    for name, session, run_dir, display, args, waits in (
        ("bar_beside", "wayland-t", "{run}", "wayland-t", (), True),
        ("bar_whole", "wayland-t", "/elsewhere", "{run}/wayland-t", (), True),
        ("bar_slash", "wayland-t", "{run}/", "wayland-t", (), True),
        ("bar_unset", "wayland-0", "{run}", None, (), True),
        ("bar_far", "wayland-t", "/elsewhere", "wayland-t", (), False),
        ("bar_preview", "wayland-t", "{run}", "wayland-t", ("--preview",), False),
    ):
        proc, pids, rec, runs, blog = desktop_case(name, "exec sleep 60", prog="lume-bar", display=session)
        first = desktop_runs(runs, 1, 3.0)[0]
        here = lambda t: t and t.replace("{run}", str(blog.parent.parent))
        other = other_bar(here(run_dir), *args, display=here(display))
        os.kill(first, signal.SIGTERM)
        if waits:
            time.sleep(2.5)
            assert len(runs.read_text().split()) == 1, "two lume-bars at once"
            assert f"another lume-bar is running ({other.pid})" in blog.read_text(), blog.read_text()
            other.kill(); other.wait()
            second = desktop_runs(runs, 2, 8.0)[1]
        else:
            second = desktop_runs(runs, 2, 3.0)[1]
            other.kill(); other.wait()
        t0 = time.monotonic()
        stop_session(proc, pids, name, [second])
        assert time.monotonic() - t0 < 1.0, f"[{name}] the session's end was held back"
    # The session ends while it waits for the other one.
    proc, pids, rec, runs, blog = desktop_case("bar_end", "exec sleep 60", prog="lume-bar")
    other = other_bar(str(blog.parent.parent))
    os.kill(desktop_runs(runs, 1, 3.0)[0], signal.SIGTERM); time.sleep(1.6)
    t0 = time.monotonic()
    stop_session(proc, pids, "bar_end")
    assert time.monotonic() - t0 < 1.0, "the session's end waited for the other bar"
    assert other.poll() is None, "the other bar was killed"
    other.kill(); other.wait()
    # Killed outright, or with a bar deaf to TERM: the bar, and what it waits with, go too.
    def children_of(pid: int):
        out = []
        for d in Path("/proc").glob("[0-9]*"):
            try:
                if ppid_of(d.name) == pid: out.append(int(d.name))
            except (OSError, StopIteration): pass
        return out

    proc, pids, rec, runs, blog = desktop_case("bar_deaf", "trap '' TERM\nwhile :; do sleep 0.2; done", prog="lume-bar")
    deaf = desktop_runs(runs, 1, 3.0)[0]
    proc.send_signal(signal.SIGTERM); proc.communicate(timeout=5)
    assert_all_dead([(deaf, "a lume-bar deaf to TERM")], "bar_deaf")
    for name, beside in (("bar_kill_wait", True), ("bar_kill_rest", False)):
        proc, pids, rec, runs, blog = desktop_case(name, "exec sleep 60", prog="lume-bar", short=[] if beside else [("rest sleep 1\n        elif", "rest sleep 50\n        elif")])
        first = desktop_runs(runs, 1, 3.0)[0]
        keeper = ppid_of(first)
        other = other_bar(str(blog.parent.parent)) if beside else None
        os.kill(first, signal.SIGTERM); time.sleep(1.6)
        waiting = children_of(keeper)
        assert len(waiting) == 1, (name, waiting)
        proc.send_signal(signal.SIGKILL); proc.wait(timeout=5)
        assert_all_dead([(p, "what it waits with") for p in waiting] + [(keeper, "keeper")], name)
        if other:
            other.kill(); other.wait()
    # lume-comp killed: the script is told, and nothing of the session is left behind. It opens with
    # a _LUME_COMP_PID of another session around, and only the script gets this one's.
    _, env, rec, fbin = setup_ui_slice("comp_killed", srun_ok)
    (fbin / "lume-comp").write_text('#!/usr/bin/env bash\n"$@" &\nwait\n')
    env["WAYLAND_DISPLAY"] = "wayland-t"; env["_LUME_COMP_PID"] = "1"
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(str(Path(env["XDG_RUNTIME_DIR"]) / "wayland-t")); wl_socks.append(s)
    proc = subprocess.Popen([str(script)], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=reset_signals)
    pids = wait_for_pids(rec / "pids.log", 8)
    keeper = ppid_of(next(p for p, desc in pids if desc.startswith("lume-bar")))
    script_pid = ppid_of(keeper)
    comp = ppid_of(script_pid)
    extra_pids.extend([proc.pid, comp, script_pid, keeper])
    assert ppid_of(comp) == proc.pid, f"lume-comp ({comp}) is not the child of the session ({proc.pid})"
    def comp_pid_of(pid: int):
        env_of = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
        return [v.split(b"=")[1].decode() for v in env_of if v.startswith(b"_LUME_COMP_PID=")]
    assert comp_pid_of(script_pid) == [str(comp)], comp_pid_of(script_pid)
    for p, desc in [(comp, "lume-comp"), (keeper, "keeper")] + list(pids):
        assert comp_pid_of(p) == [], f"_LUME_COMP_PID leaked to {desc}: {comp_pid_of(p)}"
    os.kill(comp, signal.SIGKILL)
    assert proc.wait(timeout=5) == 137, proc.returncode
    assert_all_dead(list(pids) + [(keeper, "keeper"), (script_pid, "session script")], "comp_killed")

    # lume-comp killed before setpriv is set to be told: the script starts under another parent,
    # with the socket still there, and runs nothing.
    _, env, rec, fbin = setup_ui_slice("comp_early", srun_ok)
    early = rec / "early.pid"
    (fbin / "lume-comp").write_text(f'''#!/usr/bin/env bash
bash -c 'echo $$ > "$0.new"; mv "$0.new" "$0"; while [[ -d /proc/$1 ]]; do sleep 0.02; done; shift; exec "$@"' "{early}" $$ "$@" &
wait
''')
    env["WAYLAND_DISPLAY"] = "wayland-t"
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(str(Path(env["XDG_RUNTIME_DIR"]) / "wayland-t")); wl_socks.append(s)
    with open(rec / "early.err", "w") as err:
        proc = subprocess.Popen([str(script)], env=env, stdout=err, stderr=err, preexec_fn=reset_signals)
    deadline = time.monotonic() + 5.0
    while not early.exists() and time.monotonic() < deadline: time.sleep(0.02)
    assert early.exists(), "comp_early: the stub lume-comp never ran: " + (rec / "early.err").read_text()
    script_pid = int(early.read_text()); comp = ppid_of(script_pid)
    extra_pids.extend([script_pid, comp])
    assert ppid_of(comp) == proc.pid, f"lume-comp ({comp}) is not the child of the session ({proc.pid})"
    os.kill(comp, signal.SIGKILL)
    assert proc.wait(timeout=5) == 137, proc.returncode
    try:
        assert_all_dead([(script_pid, "session script")], "comp_early")
    except AssertionError:
        try:
            os.kill(script_pid, signal.SIGTERM)  # it takes down what it started
            time.sleep(1.0)
        except ProcessLookupError: pass
        raise
    assert "is gone" in (rec / "early.err").read_text(), (rec / "early.err").read_text()
    log = rec / "pids.log"
    assert not log.exists() or not log.read_text().strip(), log.read_text()

    # The same with no setpriv to tell it: the script stays, but no bar is brought back.
    (work / "fake_comp").write_text("self")
    proc, pids, rec, runs, blog = desktop_case("bar_nocomp", 'while [[ -d /proc/$FAKE_COMP ]]; do sleep 0.1; done\nexit 1'.replace("$FAKE_COMP", "$(cat %s)" % (work / "fake_comp")), prog="lume-bar", comp=True)
    first = desktop_runs(runs, 1, 3.0)[0]
    keeper = ppid_of(first); script_pid = ppid_of(keeper)
    (work / "fake_comp").write_text(str(proc.pid))
    extra_pids.append(script_pid)
    assert ppid_of(script_pid) == proc.pid
    proc.kill(); proc.wait()
    assert_all_dead([(first, "lume-bar"), (keeper, "keeper")], "bar_nocomp", timeout=4.0)
    time.sleep(1.5)
    assert len(runs.read_text().split()) == 1, "a lume-bar was brought back with no lume-comp"
    os.kill(script_pid, signal.SIGTERM)
    assert_all_dead([(script_pid, "session script")] + list(pids), "bar_nocomp")
    for s in wl_socks: s.close()
    print("[OK] lume-bar: comes back from any exit, after 5 in a minute every 30 s, never beside another of this session, and does not hold its end")

    # 10c. lume-idle too: without it the screen is not locked before sleep.
    proc, pids, rec, runs, ilog = desktop_case("idle_back", 'if (( n == 1 )); then exit 1; fi\nif (( n == 2 )); then exit 0; fi\nexec sleep 60', prog="lume-idle")
    third = desktop_runs(runs, 3, 5.0)[2]
    for rc in (1, 0):
        assert f"lume-idle exited with {rc}; restarting" in ilog.read_text(), ilog.read_text()
    os.kill(third, signal.SIGKILL)
    fourth = desktop_runs(runs, 4, 3.0)[3]
    stop_session(proc, pids, "idle_back", [fourth])

    proc, pids, rec, runs, ilog = desktop_case("idle_nowl", "exit 1", with_sock=False, prog="lume-idle")
    desktop_runs(runs, 1, 3.0); time.sleep(1.5)
    assert len(runs.read_text().split()) == 1, "lume-idle restarted without a Wayland socket"
    stop_session(proc, pids, "idle_nowl")
    print("[OK] lume-idle: any exit brings it back, not without Wayland, TERM takes it down")

    # 10d. The session does not keep the capability pam_systemd gives it: with it lumed could not tell
    # what lume-comp is, and refused it. A setpriv that cannot drop it does not cost the session.
    def caps_case(name: str, wrap, setpriv: str = ""):
        home, run, fbin = work / name / "home", run_work / name, work / name / "bin"
        for d in (home, run, fbin): d.mkdir(parents=True)
        seen = work / name / "caps"
        for prog, body in (("gsettings", "exit 0"), ("lume-comp", f'cat /proc/self/status > "{seen}"'), *([("setpriv", setpriv)] if setpriv else [])):
            (fbin / prog).write_text(f"#!/usr/bin/env bash\n{body}\n"); (fbin / prog).chmod(0o755)
        env = {"HOME": str(home), "XDG_RUNTIME_DIR": str(run), "PATH": f"{fbin}:{sys_bin}", "LUME_FIRSTBOOT_SETUP": ""}
        subprocess.run([*wrap, str(script)], env=env, capture_output=True, text=True, check=True, timeout=20)
        return {l.split()[0]: int(l.split()[1], 16) for l in seen.read_text().splitlines() if l.startswith("Cap")}
    own = next(int(l.split()[1], 16) for l in Path("/proc/self/status").read_text().splitlines() if l.startswith("CapAmb:"))
    WAKE = 1 << 35
    unshare, real_setpriv = shutil.which("unshare"), shutil.which("setpriv")
    wrap = [unshare, "-U", "--map-current-user", "--keep-caps", real_setpriv, "--inh-caps=-all,+wake_alarm", "--ambient-caps=-all,+wake_alarm", "--"]
    if own:  # started with one already, as a container may need: any will do
        WAKE, wrap, unshare = own, [], "-"
    probe = subprocess.run([*wrap, shutil.which("cat"), "/proc/self/status"], capture_output=True, text=True) if unshare and os.getuid() else None  # root gets them back at every exec
    if probe and probe.returncode == 0 and any(l.split()[0] == "CapAmb:" and int(l.split()[1], 16) & WAKE for l in probe.stdout.splitlines() if l):
        got = caps_case("caps", wrap)
        assert not any(got[k] & WAKE for k in ("CapInh:", "CapPrm:", "CapEff:", "CapAmb:")), got
        got = caps_case("caps_stuck", wrap, f'case "$1" in --inh-caps=*) exit 1;; esac\nexec {real_setpriv} "$@"')
        assert got["CapPrm:"] & WAKE, f"the control did not have the capability: {got}"
        print("[OK] lume-comp starts without the session's capabilities, and starts all the same when they cannot be dropped")
    else:
        print("[SKIP] NOT TESTED: root, or no user namespace here to give the session a capability in")
    got = caps_case("caps_none", [real_setpriv, "--inh-caps=-all", "--ambient-caps=-all", "--"])
    assert got["CapPrm:"] == 0, got
    print("[OK] a session that has none starts as before")

    # 11. Optional clean-install hooks:
    #     11a) lume-firstboot-setup runs once before lume-comp (after settings.json seed),
    #          logs to $XDG_RUNTIME_DIR/lume-session/firstboot.log, is non-fatal on rc!=0,
    #          and is skipped once firstboot-v1.done exists;
    #     11b) swayidle wires lock + before-sleep to lume-lock-session --now --detach when present;
    #     11c) swayidle preserves exact fallback when lume-lock-session is absent;
    #     11d) LUMEOS_SCRIPTS_DIR exports /usr/local/share/lumeos/scripts only when unset
    #          and ~/.local/share/lumeos/scripts does not exist.
    fb_home = work / "firstboot" / "home"
    fb_run = run_work / "firstboot"
    fb_bin = work / "firstboot" / "bin"
    fb_rec = work / "firstboot" / "rec"
    fb_home.mkdir(parents=True)
    fb_run.mkdir(parents=True)
    fb_bin.mkdir(parents=True)
    fb_rec.mkdir(parents=True)
    (fb_bin / "gsettings").write_text("#!/usr/bin/env bash\nexit 0\n")
    (fb_bin / "gsettings").chmod(0o755)
    (fb_bin / "lume-firstboot-setup").write_text(
        f"""#!/usr/bin/env bash
printf "firstboot settings=%d\\n" "$([[ -f "$HOME/.config/lumeos/settings.json" ]] && echo 1 || echo 0)" >> "{fb_rec}/order.log"
echo "firstboot-ran"
exit 1
"""
    )
    (fb_bin / "lume-firstboot-setup").chmod(0o755)
    (fb_bin / "lume-comp").write_text(
        f"""#!/usr/bin/env bash
printf "lume-comp\\n" >> "{fb_rec}/order.log"
printf "%s\\n" "${{@: -1}}"
"""
    )
    (fb_bin / "lume-comp").chmod(0o755)
    fb_env = {"HOME": str(fb_home), "XDG_RUNTIME_DIR": str(fb_run), "PATH": f"{fb_bin}:{sys_bin}"}
    res = subprocess.run([str(script)], env=fb_env, capture_output=True, text=True, check=True)
    fb_inner = Path(res.stdout.strip())
    assert fb_inner.is_file()
    fb_order = (fb_rec / "order.log").read_text().splitlines()
    assert fb_order == ["firstboot settings=1", "lume-comp"], f"unexpected firstboot order: {fb_order}"
    fb_log = fb_run / "lume-session" / "firstboot.log"
    assert fb_log.is_file() and "firstboot-ran" in fb_log.read_text(), "firstboot output not logged"
    # Once stamped, lume-firstboot-setup is skipped completely
    stamp = fb_home / ".local" / "state" / "lumeos" / "firstboot-v1.done"
    stamp.parent.mkdir(parents=True, exist_ok=True)
    stamp.write_text("done\n")
    (fb_rec / "order.log").write_text("")
    subprocess.run([str(script)], env=fb_env, capture_output=True, text=True, check=True)
    assert (fb_rec / "order.log").read_text().splitlines() == ["lume-comp"], "stamped firstboot still ran"
    print("[OK] lume-firstboot-setup ran once after settings.json seed, logged to firstboot.log, skipped when stamped")

    def run_swayidle_case(name: str, with_locker: bool):
        shome = work / name / "home"
        srun = run_work / name
        sbin = work / name / "bin"
        srec = work / name / "rec"
        shome.mkdir(parents=True)
        srun.mkdir(parents=True)
        sbin.mkdir(parents=True)
        srec.mkdir(parents=True)
        (sbin / "gsettings").write_text("#!/usr/bin/env bash\nexit 0\n")
        (sbin / "gsettings").chmod(0o755)
        (sbin / "lume-comp").write_text('#!/usr/bin/env bash\nprintf "%s\\n" "${@: -1}"\n')
        (sbin / "lume-comp").chmod(0o755)
        (sbin / "swayidle").write_text(
            f'#!/usr/bin/env bash\nprintf "%s\\n" "$@" > "{srec}/swayidle.argv"\nexit 0\n'
        )
        (sbin / "swayidle").chmod(0o755)
        if with_locker:
            (sbin / "lume-lock-session").write_text("#!/usr/bin/env bash\nexit 0\n")
            (sbin / "lume-lock-session").chmod(0o755)
        senv = {
            "HOME": str(shome),
            "XDG_RUNTIME_DIR": str(srun),
            "PATH": f"{sbin}:{sys_bin}",
            "LUME_FIRSTBOOT_SETUP": "",
            "LUME_POLKIT_AGENT": "",
        }
        if not with_locker:
            senv["LUME_LOCK_SESSION"] = ""
        r = subprocess.run([str(script)], env=senv, capture_output=True, text=True, check=True)
        sinner = Path(r.stdout.strip())
        subprocess.run([str(sinner)], env=senv, capture_output=True, text=True, timeout=5, check=True, preexec_fn=reset_signals)
        return (srec / "swayidle.argv").read_text().splitlines()

    argv_locked = run_swayidle_case("swayidle_locked", with_locker=True)
    assert argv_locked == [
        "-w",
        "timeout",
        "600",
        "loginctl lock-session",
        "lock",
        "lume-lock-session --now --detach",
        "before-sleep",
        "lume-lock-session --now --detach",
    ], f"unexpected swayidle locked argv: {argv_locked}"

    argv_fallback = run_swayidle_case("swayidle_fallback", with_locker=False)
    assert argv_fallback == [
        "-w",
        "timeout",
        "600",
        "loginctl lock-session",
    ], f"unexpected swayidle fallback argv: {argv_fallback}"
    print("[OK] swayidle wires lock + before-sleep to lume-lock-session --now --detach when present and preserves fallback when absent")

    # 11e. lume-idle wins over swayidle, hypridle is never started; the old
    #      ~/.config/hypr/wallpaper.conf is copied to ~/.config/lumeos once and
    #      the session reads the new one from then on.
    li_home = work / "lume_idle" / "home"
    li_run = run_work / "lume_idle"
    li_bin = work / "lume_idle" / "bin"
    li_rec = work / "lume_idle" / "rec"
    for d in (li_home / ".config" / "hypr", li_run, li_bin, li_rec):
        d.mkdir(parents=True)
    (li_home / "old.jpg").write_bytes(b"fake")
    (li_home / "new.jpg").write_bytes(b"fake")
    (li_home / ".config" / "hypr" / "wallpaper.conf").write_text("wallpaper = ~/old.jpg\nfit_mode = contain\n")
    for name, body in (
        ("gsettings", "exit 0"),
        ("lume-comp", 'printf "%s\\n" "${@: -1}"'),
        ("lume-idle", f'printf "lume-idle %s\\n" "$*" >> "{li_rec}/idle"; exit 0'),
        ("swayidle", f'printf "swayidle\\n" >> "{li_rec}/idle"; exit 0'),
        ("hypridle", f'printf "hypridle\\n" >> "{li_rec}/idle"; exit 0'),
        ("swaybg", f'printf "%s\\n" "$@" > "{li_rec}/swaybg"; exit 0'),
    ):
        (li_bin / name).write_text(f"#!/usr/bin/env bash\n{body}\n")
        (li_bin / name).chmod(0o755)
    li_env = {
        "HOME": str(li_home),
        "XDG_RUNTIME_DIR": str(li_run),
        "PATH": f"{li_bin}:{sys_bin}",
        "LUME_FIRSTBOOT_SETUP": "",
        "LUME_POLKIT_AGENT": "",
    }
    r = subprocess.run([str(script)], env=li_env, capture_output=True, text=True, check=True)
    li_inner = Path(r.stdout.strip())
    subprocess.run([str(li_inner)], env=li_env, capture_output=True, text=True, timeout=5, check=True, preexec_fn=reset_signals)
    assert (li_rec / "idle").read_text().splitlines() == ["lume-idle "], (li_rec / "idle").read_text()
    new_conf = li_home / ".config" / "lumeos" / "wallpaper.conf"
    assert new_conf.read_text() == "wallpaper = ~/old.jpg\nfit_mode = contain\n"
    swaybg_argv = (li_rec / "swaybg").read_text().splitlines()
    assert swaybg_argv[-1] == str(li_home / "old.jpg") and "fit" in swaybg_argv, swaybg_argv
    # From now on the new file rules; the old one is left as it was.
    new_conf.write_text("wallpaper = ~/new.jpg\n")
    subprocess.run([str(li_inner)], env=li_env, capture_output=True, text=True, timeout=5, check=True, preexec_fn=reset_signals)
    assert (li_rec / "swaybg").read_text().splitlines()[-1] == str(li_home / "new.jpg")
    assert (li_home / ".config" / "hypr" / "wallpaper.conf").read_text().startswith("wallpaper = ~/old.jpg")
    # Without lume-idle and swayidle, hypridle is still never started.
    (li_bin / "lume-idle").unlink()
    (li_bin / "swayidle").unlink()
    (li_rec / "idle").unlink()
    subprocess.run([str(li_inner)], env=li_env, capture_output=True, text=True, timeout=5, check=True, preexec_fn=reset_signals)
    assert not (li_rec / "idle").exists(), (li_rec / "idle").read_text()
    print("[OK] lume-idle preferred over swayidle; hypridle never started; wallpaper.conf migrated to ~/.config/lumeos once")

    # 11d. LUMEOS_SCRIPTS_DIR fallback to /usr/local/share/lumeos/scripts when ~/.local scripts absent
    sd_home = work / "scripts_dir" / "home"
    sd_run = run_work / "scripts_dir"
    sd_bin = work / "scripts_dir" / "bin"
    sd_usr_local = work / "scripts_dir" / "usr_local_scripts"
    sd_rec = work / "scripts_dir" / "rec"
    for d in (sd_home, sd_run, sd_bin, sd_usr_local, sd_rec):
        d.mkdir(parents=True)
    (sd_bin / "gsettings").write_text("#!/usr/bin/env bash\nexit 0\n")
    (sd_bin / "gsettings").chmod(0o755)
    (sd_bin / "lume-comp").write_text(
        f'#!/usr/bin/env bash\nprintf "%s\\n" "${{LUMEOS_SCRIPTS_DIR:-}}" > "{sd_rec}/env.out"\nprintf "%s\\n" "${{@: -1}}"\n'
    )
    (sd_bin / "lume-comp").chmod(0o755)
    sd_env = {
        "HOME": str(sd_home),
        "XDG_RUNTIME_DIR": str(sd_run),
        "PATH": f"{sd_bin}:{sys_bin}",
        "LUME_FIRSTBOOT_SETUP": "",
        "LUME_USR_LOCAL_SCRIPTS_DIR": str(sd_usr_local),
    }
    subprocess.run([str(script)], env=sd_env, capture_output=True, text=True, check=True)
    assert (sd_rec / "env.out").read_text().strip() == str(sd_usr_local)
    # When ~/.local/share/lumeos/scripts exists (gr08 case), LUMEOS_SCRIPTS_DIR is left unset
    (sd_home / ".local" / "share" / "lumeos" / "scripts").mkdir(parents=True)
    subprocess.run([str(script)], env=sd_env, capture_output=True, text=True, check=True)
    assert (sd_rec / "env.out").read_text().strip() == ""
    print("[OK] LUMEOS_SCRIPTS_DIR exported for /usr/local installs and untouched when ~/.local scripts exist")

    # 12. How the session ends, as the display manager sees it: never with 1, which SDDM takes for a
    #     wrong password; and lume-comp, a child now, is told to stop, or goes away with the script.
    ex_home = work / "exit_code" / "home"
    ex_run = run_work / "exit_code"
    ex_bin = work / "exit_code" / "bin"
    ex_rec = work / "exit_code" / "rec"
    for d in (ex_home, ex_run, ex_bin, ex_rec):
        d.mkdir(parents=True)
    ex_env = {
        "HOME": str(ex_home),
        "XDG_RUNTIME_DIR": str(ex_run),
        "PATH": f"{ex_bin}:{sys_bin}",
        "LUME_FIRSTBOOT_SETUP": "",
    }
    (ex_bin / "gsettings").write_text("#!/usr/bin/env bash\nexit 0\n")
    (ex_bin / "gsettings").chmod(0o755)

    def ex_comp(body: str):
        (ex_bin / "lume-comp").write_text(f"#!/usr/bin/env bash\n{body}\n")
        (ex_bin / "lume-comp").chmod(0o755)

    def ex_session():
        return subprocess.Popen([str(script)], env=ex_env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, preexec_fn=reset_signals)

    r = subprocess.run([str(script)], env=ex_env, capture_output=True, text=True)
    assert r.returncode == 70, f"no lume-comp: {r.returncode}"
    r = subprocess.run([str(script)], env={**ex_env, "XDG_RUNTIME_DIR": "/nowhere"}, capture_output=True, text=True)
    assert r.returncode == 70, f"no XDG_RUNTIME_DIR: {r.returncode}"
    for ended, want in ((0, 0), (1, 70), (2, 2), (101, 101)):
        ex_comp(f"exit {ended}")
        got = subprocess.run([str(script)], env=ex_env, capture_output=True).returncode
        assert got == want, f"lume-comp ended with {ended}: the session with {got}, not {want}"
    ex_comp("kill -KILL $$")
    got = subprocess.run([str(script)], env=ex_env, capture_output=True).returncode
    assert got == 137, f"lume-comp killed: the session ended with {got}"

    # HUP before lume-comp is there: signal 1, that the helper of SDDM would tell as a 1.
    (ex_bin / "firstboot").write_text("#!/usr/bin/env bash\nkill -HUP $PPID\nsleep 0.1\n")
    (ex_bin / "firstboot").chmod(0o755)
    got = subprocess.run([str(script)], env={**ex_env, "LUME_FIRSTBOOT_SETUP": str(ex_bin / "firstboot")},
                         capture_output=True, preexec_fn=reset_signals).returncode
    assert got == 129, f"HUP before lume-comp: the session ended with {got}"

    # The script written over while the session is open: what it read before is what ends it.
    over = work / "exit_code" / "over"
    over.write_text(script.read_text())
    over.chmod(0o755)
    ex_comp(f': > "{over}"; echo "exit 5" > "{over}"; exit 1')
    got = subprocess.run([str(over)], env=ex_env, capture_output=True).returncode
    assert got == 70, f"script written over: the session ended with {got}"

    # What it is given: its own pid for the script, and INT and QUIT not ignored. The stub is a bash, which
    # ignores QUIT for itself: what a program it starts inherits is what tells.
    ex_comp(f'printf "%s\\n" "$$" "$@" > "{ex_rec}/args"; cat /proc/self/status > "{ex_rec}/status"')
    subprocess.run([str(script)], env=ex_env, capture_output=True, check=True, preexec_fn=reset_signals)
    ex_args = (ex_rec / "args").read_text().splitlines()
    assert f"_LUME_COMP_PID={ex_args[0]}" in ex_args[1:], f"not lume-comp's own pid: {ex_args}"
    ign = int(next(l.split()[1] for l in (ex_rec / "status").read_text().splitlines() if l.startswith("SigIgn:")), 16)
    assert not ign & (1 << (signal.SIGINT - 1) | 1 << (signal.SIGQUIT - 1)), f"lume-comp ignores INT or QUIT: {ign:x}"

    for sig in ("TERM", "HUP", "KILL"):
        for body in ('trap "sleep 0.3; exit 0" TERM; while :; do sleep 0.05; done', "exec sleep 60"):
            (ex_rec / "pid").unlink(missing_ok=True)
            ex_comp(f'echo $$ > "{ex_rec}/pid.new"; mv "{ex_rec}/pid.new" "{ex_rec}/pid"; {body}')
            ses = ex_session()
            extra_procs.append(ses)
            deadline = time.monotonic() + 5.0
            while not (ex_rec / "pid").exists():
                assert time.monotonic() < deadline, "lume-comp did not start"
                time.sleep(0.02)
            cpid = int((ex_rec / "pid").read_text())
            extra_pids.append(cpid)
            time.sleep(0.1)
            ses.send_signal(getattr(signal, f"SIG{sig}"))
            ses.wait(timeout=5)
            if sig != "KILL":
                # It waits for lume-comp: the login must not come back under one that is still leaving.
                assert not is_alive(cpid), f"SIG{sig}: the session ended before lume-comp"
                assert ses.returncode in (0, 143), f"SIG{sig}: {ses.returncode}"
            assert_all_dead([(cpid, "lume-comp")], f"SIG{sig} to the session")
    print("[OK] the session never ends with 1; lume-comp is told to stop, gone with the script, and ignores neither INT nor QUIT")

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
