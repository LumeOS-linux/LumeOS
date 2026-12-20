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
    for tool in ("bash", "env", "mkdir", "awk", "sleep", "setpriv", "tr", "chmod", "cat", "touch", "rm", "mv", "rmdir"):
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
            "launcherd.log",
            "launcher-ui.log",
            "bar.log",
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

    print("ALL SESSION TESTS PASSED")
finally:
    for p in extra_pids:
        try:
            os.kill(p, signal.SIGKILL)
        except ProcessLookupError:
            pass
    try:
        unrel.wait(timeout=1)
    except Exception:
        pass
    shutil.rmtree(work, ignore_errors=True)
    shutil.rmtree(run_work, ignore_errors=True)
PY
