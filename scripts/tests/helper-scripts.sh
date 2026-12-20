#!/usr/bin/env bash
# Smoke and validation tests for the 7 LumeOS runtime helper scripts.
# Runs entirely inside a temporary HOME and XDG_RUNTIME_DIR and never touches
# the caller's live session or real home directory.

set -euo pipefail

REPO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
SCRIPTS_DIR="$REPO_ROOT/scripts"

PY_SCRIPTS=(
    "procmon.py"
    "buds-status.py"
    "phone-status.py"
    "phone-send.py"
)

SH_SCRIPTS=(
    "idle-suspend.sh"
    "captive-portal.sh"
    "net-via.sh"
)

ALL_SCRIPTS=("${PY_SCRIPTS[@]}" "${SH_SCRIPTS[@]}")

TMP_SANDBOX=$(mktemp -d "${TMPDIR:-/tmp}/lume-helper-scripts-test.XXXXXX")
cleanup() {
    rm -rf "$TMP_SANDBOX"
}
trap cleanup EXIT

SANDBOX_HOME="$TMP_SANDBOX/home"
SANDBOX_RUN="$TMP_SANDBOX/run"
SANDBOX_CACHE="$TMP_SANDBOX/cache"
MINIMAL_BIN="$TMP_SANDBOX/minimal-bin"
mkdir -p "$SANDBOX_HOME" "$SANDBOX_RUN" "$SANDBOX_CACHE" "$MINIMAL_BIN"

BASH_BIN=$(command -v bash)
PYTHON_BIN=$(command -v python3)

# Populate MINIMAL_BIN with basic POSIX/coreutils only (no nmcli/dig/curl/ip/ssh/scp/tailscale).
for tool in awk basename cat cut grep head id readlink sed sleep sort tr wc; do
    if tool_path=$(command -v "$tool" 2>/dev/null); then
        ln -sf "$tool_path" "$MINIMAL_BIN/$tool"
    fi
done

fail() {
    echo "[FAIL] $*" >&2
    exit 1
}

pass() {
    echo "[OK] $*"
}

# 1. Presence, executable bits, and clean shebangs.
for name in "${PY_SCRIPTS[@]}"; do
    path="$SCRIPTS_DIR/$name"
    [ -f "$path" ] || fail "missing script: $path"
    [ -x "$path" ] || fail "not executable: $path"
    shebang=$(head -n 1 "$path")
    [ "$shebang" = "#!/usr/bin/env python3" ] || fail "$name: unexpected shebang: $shebang"
done

for name in "${SH_SCRIPTS[@]}"; do
    path="$SCRIPTS_DIR/$name"
    [ -f "$path" ] || fail "missing script: $path"
    [ -x "$path" ] || fail "not executable: $path"
    shebang=$(head -n 1 "$path")
    [ "$shebang" = "#!/usr/bin/env bash" ] || fail "$name: unexpected shebang: $shebang"
done
pass "all 7 scripts exist, are executable, and have clean shebangs"

# 2. Syntax checks: py_compile, bash -n, and shellcheck (when available).
PY_PATHS=()
for name in "${PY_SCRIPTS[@]}"; do
    PY_PATHS+=("$SCRIPTS_DIR/$name")
done
python3 -m py_compile "${PY_PATHS[@]}"
pass "python3 -m py_compile passed for all 4 Python scripts"

SH_PATHS=()
for name in "${SH_SCRIPTS[@]}"; do
    SH_PATHS+=("$SCRIPTS_DIR/$name")
    bash -n "$SCRIPTS_DIR/$name"
done
bash -n "${BASH_SOURCE[0]}"
pass "bash -n passed for all shell scripts"

if command -v shellcheck >/dev/null 2>&1; then
    shellcheck -S warning "${SH_PATHS[@]}" "${BASH_SOURCE[0]}"
    pass "shellcheck -S warning passed"
else
    echo "[SKIP] shellcheck not installed"
fi

# 3. Generic hygiene check: no hardcoded /home/<user> paths or non-comment CGNAT/Tailscale IPs.
# Optional private patterns may be supplied out-of-tree via $LUME_PRIVATE_DENYLIST.
for name in "${ALL_SCRIPTS[@]}"; do
    if grep -nE '/home/[A-Za-z0-9._-]+' "$SCRIPTS_DIR/$name" >/dev/null 2>&1; then
        grep -nE '/home/[A-Za-z0-9._-]+' "$SCRIPTS_DIR/$name" >&2 || true
        fail "$name contains a hardcoded /home/<user> path"
    fi
    if grep -nE '^[[:space:]]*[^#]' "$SCRIPTS_DIR/$name" \
        | grep -E '100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.[0-9]+\.[0-9]+' >/dev/null 2>&1; then
        fail "$name contains a hardcoded CGNAT/Tailscale IP in code"
    fi
    if [ -n "${LUME_PRIVATE_DENYLIST:-}" ] && [ -r "$LUME_PRIVATE_DENYLIST" ]; then
        if grep -nEf "$LUME_PRIVATE_DENYLIST" "$SCRIPTS_DIR/$name" >/dev/null 2>&1; then
            fail "$name matched external LUME_PRIVATE_DENYLIST"
        fi
    fi
done
pass "generic privacy check passed across all 7 scripts"

# 4. procmon.py smoke tests in a clean sandboxed environment (no Hyprland).
ONCE_OUT=$(
    env -u HYPRLAND_INSTANCE_SIGNATURE -u LUME_COMP_SOCK \
        HOME="$SANDBOX_HOME" XDG_RUNTIME_DIR="$SANDBOX_RUN" XDG_CACHE_HOME="$SANDBOX_CACHE" \
        python3 -I -u "$SCRIPTS_DIR/procmon.py" --once
)

python3 - "$ONCE_OUT" <<'PY'
import json, sys

raw = sys.argv[1].strip()
lines = [l for l in raw.splitlines() if l.strip()]
assert len(lines) == 1, f"expected 1 JSON line from --once, got {len(lines)}"
msg = json.loads(lines[0])
assert msg.get("ev") == "sample", f"unexpected ev: {msg.get('ev')}"
assert isinstance(msg.get("ncpu"), int) and msg["ncpu"] >= 1, "missing/invalid ncpu"
assert isinstance(msg.get("cpu"), (int, float)) and 0.0 <= msg["cpu"] <= 1.0, f"invalid cpu: {msg.get('cpu')}"
assert isinstance(msg.get("cores"), list) and len(msg["cores"]) >= 1, "missing cores"
mem = msg.get("mem")
assert isinstance(mem, dict) and mem.get("total", 0) > 0, f"invalid mem: {mem}"
assert mem.get("available", -1) >= 0 and mem.get("used", -1) >= 0, f"invalid mem fields: {mem}"
assert isinstance(msg.get("procCount"), int) and msg["procCount"] > 0, "invalid procCount"
assert isinstance(msg.get("groupCount"), int) and msg["groupCount"] > 0, "invalid groupCount"
groups = msg.get("groups")
assert isinstance(groups, list) and len(groups) > 0, "empty groups"
for g in groups:
    for field in ("key", "name", "kind", "cpu", "mem", "procs", "killable", "protected"):
        assert field in g, f"group missing field {field}: {g}"
    assert isinstance(g["procs"], list), f"group procs not list: {g}"
PY
pass "procmon.py --once emitted valid sample JSON with CPU, mem, and process groups (no Hyprland)"

TOP_OUT=$(
    env -u HYPRLAND_INSTANCE_SIGNATURE -u LUME_COMP_SOCK \
        HOME="$SANDBOX_HOME" XDG_RUNTIME_DIR="$SANDBOX_RUN" \
        python3 -I -u "$SCRIPTS_DIR/procmon.py" --top
)
python3 - "$TOP_OUT" <<'PY'
import json, sys

msg = json.loads(sys.argv[1].strip())
assert msg.get("ev") == "sample", f"unexpected ev: {msg.get('ev')}"
assert msg.get("mem", {}).get("total", 0) > 0, "missing mem.total in --top"
assert isinstance(msg.get("groups"), list) and len(msg["groups"]) > 0, "empty groups in --top"
PY
pass "procmon.py --top emitted valid lightweight sample JSON"

# Verify streaming mode: reads stdin op, emits sample, and exits cleanly on stdin EOF.
env -u HYPRLAND_INSTANCE_SIGNATURE -u LUME_COMP_SOCK \
    HOME="$SANDBOX_HOME" XDG_RUNTIME_DIR="$SANDBOX_RUN" \
    python3 - "$SCRIPTS_DIR/procmon.py" <<'PY'
import json, subprocess, sys

script = sys.argv[1]
proc = subprocess.Popen(
    ["python3", "-I", "-u", script, "--interval", "0.5", "--dry-run"],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.PIPE,
    text=True,
)
try:
    assert proc.stdin is not None and proc.stdout is not None
    proc.stdin.write('{"op":"full","value":true}\n{"op":"sample"}\n')
    proc.stdin.flush()
    line = proc.stdout.readline()
    assert line, "no sample line received from streaming procmon.py"
    msg = json.loads(line)
    assert msg.get("ev") == "sample", f"unexpected ev: {msg.get('ev')}"
    assert msg.get("full") is True, f"expected full=True, got {msg.get('full')}"
    proc.stdin.close()
    rc = proc.wait(timeout=5)
    assert rc == 0, f"expected clean exit 0 on stdin EOF, got {rc}"
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait(timeout=5)
PY
pass "procmon.py streaming protocol (full + sample + EOF clean exit) verified"

# Verify procmon.py unit behaviors:
#   - lume-comp detection, protection, app grouping, and app_from_unit prefix rules
#   - live Hyprland + nested lume-comp + stale LUME_COMP_SOCK (Hyprland must win)
#   - Intel xe DRM fdinfo (drm-total-gtt without drm-total-vram -> no KeyError)
python3 - "$SCRIPTS_DIR/procmon.py" "$SANDBOX_RUN" <<'PY'
import importlib.util, os, sys

spec = importlib.util.spec_from_file_location("procmon", sys.argv[1])
assert spec and spec.loader
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
sandbox_run = sys.argv[2]

def mk(m, pid, ppid, comm, start, uid=mod.MYUID):
    p = mod.Proc()
    p.pid = pid
    p.ppid = ppid
    p.comm = comm
    p.state = "S"
    p.flags = 0
    p.ticks = 0
    p.threads = 1
    p.start = start
    p.uid = uid
    p.anon = 1024
    p.swap = 0
    p.cpu = 0.0
    p.gpu = 0.0
    p.gpu_mem = 0
    p.gpu_vram = 0
    p.argv = [comm]
    p.root = None
    p.kernel = False
    m.argv_cache[(pid, start)] = [comm]
    m.cgroup_cache[(pid, start)] = "/user.slice/user-1000.slice/user@1000.service/wayland-wm@lume.service"
    return p

# 4a. lume-comp native session: primary protected, child apps grouped separately, lume- kept in appId.
m = mod.Monitor(dry_run=True)
m.compositor = -1
procs = {
    1: mk(m, 1, 0, "systemd", 1, uid=0),
    100: mk(m, 100, 1, "systemd", 10),
    200: mk(m, 200, 100, "lume-session-co", 20),
    201: mk(m, 201, 200, "lume-comp", 25),
    300: mk(m, 300, 201, "firefox", 40),
    301: mk(m, 301, 300, "Web Content", 45),
    350: mk(m, 350, 201, "lume-monitor", 46),
    400: mk(m, 400, 201, "lume-comp", 50),
}
m.cgroup_cache[(300, 40)] = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-lume-comp-firefox-300.scope"
m.cgroup_cache[(301, 45)] = m.cgroup_cache[(300, 40)]
m.cgroup_cache[(350, 46)] = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-lume-monitor-350.scope"
m.cgroup_cache[(400, 50)] = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-lume-comp-nested-400.scope"

groups = m.group_all(procs)
assert m.compositor == 201, f"expected primary lume-comp pid 201, got {m.compositor}"
assert "201:25" in groups and "200:20" not in groups
assert "300:40" in groups and "350:46" in groups and "400:50" in groups

comp_desc = m.describe(groups["201:25"], procs)
assert comp_desc["kind"] == "session" and comp_desc["protected"] is True and comp_desc["killable"] is False

app_desc = m.describe(groups["300:40"], procs)
assert app_desc["kind"] == "app" and app_desc["killable"] is True
assert app_desc["appId"] == "firefox", f"expected 'firefox', got {app_desc['appId']!r}"

lume_app_desc = m.describe(groups["350:46"], procs)
assert lume_app_desc["appId"] == "lume-monitor", f"lume- prefix must not be stripped: {lume_app_desc['appId']!r}"

nested_desc = m.describe(groups["400:50"], procs)
assert nested_desc["name"] == "lume-comp (nested)", f"expected nested name, got {nested_desc['name']!r}"

# 4b. Live Hyprland (under sddm-helper) + stale LUME_COMP_SOCK + nested lume-comp: Hyprland must win.
hypr_dir = os.path.join(sandbox_run, "hypr", "test-sig")
os.makedirs(hypr_dir, exist_ok=True)
lock_file = os.path.join(hypr_dir, "hyprland.lock")
with open(lock_file, "w") as f:
    f.write("500\n")
stale_sock = os.path.join(sandbox_run, "lume-comp.sock")
with open(stale_sock, "w") as f:
    f.write("")

orig_read = mod.read
orig_env = dict(os.environ)
try:
    os.environ["XDG_RUNTIME_DIR"] = sandbox_run
    os.environ["HYPRLAND_INSTANCE_SIGNATURE"] = "test-sig"
    os.environ["LUME_COMP_SOCK"] = stale_sock

    def fake_read(path, mode="r"):
        if path == "/proc/500/comm":
            return "Hyprland\n"
        return orig_read(path, mode)

    mod.read = fake_read
    m_hypr = mod.Monitor(dry_run=True)
    assert m_hypr.compositor == 500, f"live Hyprland must beat LUME_COMP_SOCK, got {m_hypr.compositor}"

    hprocs = {
        1: mk(m_hypr, 1, 0, "systemd", 1, uid=0),
        499: mk(m_hypr, 499, 1, "sddm-helper", 15, uid=0),
        500: mk(m_hypr, 500, 499, "Hyprland", 20),
        510: mk(m_hypr, 510, 500, "kitty", 30),
        511: mk(m_hypr, 511, 510, "bash", 31),
        512: mk(m_hypr, 512, 511, "lume-comp", 40),
        520: mk(m_hypr, 520, 500, "firefox", 35),
    }
    hgroups = m_hypr.group_all(hprocs)
    assert m_hypr.compositor == 500
    assert "500:20" in hgroups and "520:35" in hgroups and "512:40" in hgroups
    h_desc = m_hypr.describe(hgroups["500:20"], hprocs)
    assert h_desc["kind"] == "session" and h_desc["protected"] is True and h_desc["name"] == "Hyprland"
    n_desc = m_hypr.describe(hgroups["512:40"], hprocs)
    assert n_desc["name"] == "lume-comp (nested)", f"nested lume-comp mislabelled: {n_desc['name']!r}"
    f_desc = m_hypr.describe(hgroups["520:35"], hprocs)
    assert f_desc["kind"] == "app" and f_desc["killable"] is True

    # Also verify group_all fallback when lock lookup returned -1: nested lume-comp under Hyprland is not elected.
    m_fallback = mod.Monitor(dry_run=True)
    m_fallback.compositor = -1
    for p in hprocs.values():
        p.root = None
    m_fallback.group_all(hprocs)
    assert m_fallback.compositor == 500, f"fallback should pick Hyprland (500), got {m_fallback.compositor}"
finally:
    mod.read = orig_read
    os.environ.clear()
    os.environ.update(orig_env)

# 4c. Intel xe fdinfo: drm-total-gtt present without drm-total-vram must not raise KeyError.
m_gpu = mod.Monitor(dry_run=True)
gp = mk(m_gpu, 999, 1, "glxgears", 100)
m_gpu.drm_fds[(999, 100)] = ["7"]
xe_fdinfo = (
    "pos:\t0\n"
    "flags:\t02100002\n"
    "drm-driver:\txe\n"
    "drm-client-id:\t42\n"
    "drm-total-system:\t128 MiB\n"
    "drm-total-gtt:\t64 MiB\n"
    "drm-shared-gtt:\t8 MiB\n"
    "drm-engine-render:\t500000000 ns\n"
)
orig_read = mod.read
try:
    def fake_xe_read(path, mode="r"):
        if path == "/proc/999/fdinfo/7":
            return xe_fdinfo
        return orig_read(path, mode)

    mod.read = fake_xe_read
    m_gpu.read_gpu({999: gp}, 1.0)
    assert gp.gpu_mem == (64 - 8) * (1 << 20), f"unexpected xe gpu_mem: {gp.gpu_mem}"
    assert gp.gpu_vram == 0, f"unexpected xe gpu_vram: {gp.gpu_vram}"
finally:
    mod.read = orig_read
PY
pass "procmon.py lume-comp, live Hyprland precedence, and Intel xe fdinfo verified"

# 5. CLI contracts & graceful degradation of the other 6 scripts (no host side effects).
set +e
"$SCRIPTS_DIR/idle-suspend.sh" invalid-arg >/dev/null 2>&1
rc=$?
set -e
[ "$rc" -eq 2 ] || fail "idle-suspend.sh expected exit 2 on invalid arg, got $rc"
pass "idle-suspend.sh rejects invalid arguments with exit 2"

set +e
BUDS_ERR=$(HOME="$SANDBOX_HOME" XDG_CACHE_HOME="$SANDBOX_CACHE" python3 -I "$SCRIPTS_DIR/buds-status.py")
rc=$?
set -e
[ "$rc" -eq 1 ] || fail "buds-status.py expected exit 1 on missing args, got $rc"
python3 - "$BUDS_ERR" <<'PY'
import json, sys
d = json.loads(sys.argv[1])
assert "error" in d and d["error"], f"expected error JSON, got {d}"
PY
pass "buds-status.py emits valid error JSON on missing args"

set +e
"$SCRIPTS_DIR/captive-portal.sh" invalid-arg >/dev/null 2>&1
rc=$?
set -e
[ "$rc" -eq 2 ] || fail "captive-portal.sh expected exit 2 on invalid arg, got $rc"

CAPTIVE_OUT=$(PATH="$MINIMAL_BIN" "$BASH_BIN" "$SCRIPTS_DIR/captive-portal.sh" probe)
[ "$CAPTIVE_OUT" = "offline" ] || fail "captive-portal.sh probe without nmcli expected 'offline', got '$CAPTIVE_OUT'"

# Verify check_iface rejects '.' and '..' (no root required when invoking function directly).
"$BASH_BIN" -c '
    set -euo pipefail
    eval "$(sed -n "/^check_iface()/,/^}/p" "$1")"
    for bad in "." ".." ".hidden" "eth0/foo"; do
        if (check_iface "$bad") >/dev/null 2>&1; then
            echo "check_iface unexpectedly accepted: $bad" >&2
            exit 1
        fi
    done
' _ "$SCRIPTS_DIR/captive-portal.sh"
pass "captive-portal.sh probe degrades cleanly and check_iface rejects dot/invalid names"

set +e
python3 -I "$SCRIPTS_DIR/phone-status.py" >/dev/null 2>&1
rc=$?
set -e
[ "$rc" -eq 2 ] || fail "phone-status.py expected exit 2 on missing args, got $rc"

PHONE_OUT=$(
    PATH="$MINIMAL_BIN" HOME="$SANDBOX_HOME" XDG_RUNTIME_DIR="$SANDBOX_RUN" \
        LUME_SOCKET="$SANDBOX_RUN/missing.sock" \
        "$PYTHON_BIN" -I "$SCRIPTS_DIR/phone-status.py" example-phone --port 8022
)
python3 - "$PHONE_OUT" <<'PY'
import json, sys
d = json.loads(sys.argv[1])
assert d.get("reachable") is False, f"expected reachable=False: {d}"
assert d.get("error") == "ssh", f"expected error='ssh' when ssh missing: {d}"
PY

# Test phone-status.py over a mock Lume Connect socket (explicit LUME_DEVICE_ID + dynamic discovery)
# and with a mock PHONE_RESOLVER (valid IP and rejected leading-dash IP).
python3 - "$SCRIPTS_DIR/phone-status.py" "$SCRIPTS_DIR/phone-send.py" "$TMP_SANDBOX" "$MINIMAL_BIN" <<'PY'
import importlib.util, json, os, socket, subprocess, sys, threading

status_script, send_script, sandbox, minimal_bin = sys.argv[1:5]
sock_path = os.path.join(sandbox, "mock-lume.sock")
stop = threading.Event()
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(sock_path)
srv.listen(4)
srv.settimeout(0.2)

def serve():
    while not stop.is_set():
        try:
            conn, _ = srv.accept()
        except socket.timeout:
            continue
        with conn:
            data = conn.recv(65536).decode("utf-8", "replace").strip()
            req = json.loads(data)
            cmd = req.get("cmd")
            if cmd == "status":
                resp = {
                    "ok": True,
                    "data": {
                        "device_id": "pc-local",
                        "online": [{"device_id": "peer-phone", "name": "Demo Phone"}],
                    },
                }
            elif cmd == "phone_status" and req.get("device") == "peer-phone":
                resp = {
                    "ok": True,
                    "data": {
                        "status": {
                            "airplane": False,
                            "mobile_data": True,
                            "battery": {"level": 84, "charging": True, "full": False, "plugged": "USB", "temp_c": 31.4},
                            "wifi": {"on": True, "connected": True, "ssid": "TestNet", "rssi": -55},
                            "cell": {"level": 4, "net_type": "5G", "operator": "Carrier"},
                        }
                    },
                }
            else:
                resp = {"ok": False, "error": "unknown device"}
            conn.sendall((json.dumps(resp) + "\n").encode("utf-8"))

t = threading.Thread(target=serve, daemon=True)
t.start()
try:
    base_env = {
        "PATH": minimal_bin,
        "HOME": os.path.join(sandbox, "home"),
        "XDG_RUNTIME_DIR": os.path.join(sandbox, "run"),
        "LUME_SOCKET": sock_path,
    }
    # 1. Explicit LUME_DEVICE_ID works even when host is an IP not present in lumed PeerInfo.
    out = subprocess.check_output(
        [sys.executable, "-I", status_script, "192.0.2.10", "--port", "8022"],
        env={**base_env, "LUME_DEVICE_ID": "peer-phone"},
        text=True,
    )
    d = json.loads(out)
    assert d["reachable"] is True and d["link"] == "lume", f"unexpected LUME_DEVICE_ID reply: {d}"
    assert d["battery"]["level"] == 84 and d["wifi"]["ssid"] == "TestNet"

    # 2. Dynamic peer discovery by device_id/name when LUME_DEVICE_ID is unset.
    out2 = subprocess.check_output(
        [sys.executable, "-I", status_script, "Demo Phone", "--port", "8022"],
        env=base_env,
        text=True,
    )
    d2 = json.loads(out2)
    assert d2["reachable"] is True and d2["link"] == "lume", f"unexpected dynamic lumed reply: {d2}"

    # 3. Mock PHONE_RESOLVER with valid IP vs leading-dash rejection.
    good_res = os.path.join(sandbox, "resolver-good.sh")
    with open(good_res, "w") as f:
        f.write('#!/bin/sh\necho \'{"ip":"192.0.2.99","via":"relay"}\'\n')
    os.chmod(good_res, 0o755)
    bad_res = os.path.join(sandbox, "resolver-bad.sh")
    with open(bad_res, "w") as f:
        f.write('#!/bin/sh\necho \'{"ip":"-oProxyCommand=evil","via":"relay"}\'\n')
    os.chmod(bad_res, 0o755)

    out3 = subprocess.check_output(
        [sys.executable, "-I", status_script, "example-phone", "--port", "8022"],
        env={**base_env, "LUME_SOCKET": os.path.join(sandbox, "none.sock"), "PHONE_RESOLVER": good_res},
        text=True,
    )
    d3 = json.loads(out3)
    assert d3["reachable"] is False and d3["link"] == "relay" and d3["error"] == "ssh", f"unexpected resolver reply: {d3}"

    spec = importlib.util.spec_from_file_location("ps_check", status_script)
    assert spec and spec.loader
    ps_mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(ps_mod)
    ps_mod.RESOLVER = bad_res
    assert ps_mod.resolve_path() is None, "resolver returning leading-dash IP must be rejected"

    # 4. Leading-dash host rejection in ssh_args / phone-send.
    try:
        ps_mod.ssh_args("-oProxyCommand=bad", 8022)
        raise AssertionError("ssh_args accepted leading-dash host")
    except ValueError:
        pass
    assert "--" in ps_mod.ssh_args("192.0.2.10", 8022)
finally:
    stop.set()
    t.join(timeout=2)
    srv.close()
PY
pass "phone-status.py Lume Connect (LUME_DEVICE_ID + dynamic), PHONE_RESOLVER, and host guards verified"

set +e
python3 -I "$SCRIPTS_DIR/phone-send.py" >/dev/null 2>&1
rc=$?
set -e
[ "$rc" -eq 2 ] || fail "phone-send.py expected exit 2 on missing args, got $rc"

SEND_OUT=$(
    PATH="$MINIMAL_BIN" HOME="$SANDBOX_HOME" XDG_RUNTIME_DIR="$SANDBOX_RUN" \
        "$PYTHON_BIN" -I "$SCRIPTS_DIR/phone-send.py" example-phone -- "$TMP_SANDBOX/does-not-exist.txt"
)
python3 - "$SEND_OUT" <<'PY'
import json, sys
d = json.loads(sys.argv[1])
assert d.get("ok") is False, f"expected ok=False: {d}"
assert d.get("failed") and d["failed"][0].get("error") == "missing", f"expected missing error: {d}"
PY
pass "phone-send.py degrades cleanly to JSON on missing file and absent tools"

set +e
"$SCRIPTS_DIR/net-via.sh" invalid-mode >/dev/null 2>&1
rc=$?
set -e
[ "$rc" -eq 2 ] || fail "net-via.sh expected exit 2 on invalid mode, got $rc"

for mode in wifi lan cabo cel celular auto; do
    set +e
    PATH="$MINIMAL_BIN" "$BASH_BIN" "$SCRIPTS_DIR/net-via.sh" "$mode" >/dev/null 2>"$TMP_SANDBOX/net.err"
    rc=$?
    set -e
    NET_ERR=$(cat "$TMP_SANDBOX/net.err")
    [ "$rc" -eq 1 ] || fail "net-via.sh $mode without nmcli expected exit 1, got $rc"
    [ -n "$NET_ERR" ] || fail "net-via.sh $mode without nmcli expected stderr message"
done
pass "net-via.sh accepts wifi/lan/cabo/cel/celular/auto, rejects invalid modes, and degrades cleanly without nmcli"

echo "ALL HELPER SCRIPT CHECKS PASSED"
