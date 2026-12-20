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

# 3. Privacy check: zero personal paths, hostnames, device IDs, or private IPs.
# Character classes keep this test file self-safe under CI privacy scanning.
PERSONAL_REGEX='(/[h]ome/[g]abriel|[g]r08-shell|[g]r08-captive|[g]r08-phone|[g]it\.gfr08\.com|100\.7[7]\.|100\.11[5]\.|[c]elular-s22|[c]elular-alcance|[t]ablet-s7|[f]orgejo/personal-tools|[d]ummy-build)'
for name in "${ALL_SCRIPTS[@]}"; do
    if grep -nE "$PERSONAL_REGEX" "$SCRIPTS_DIR/$name" >/dev/null 2>&1; then
        grep -nE "$PERSONAL_REGEX" "$SCRIPTS_DIR/$name" >&2 || true
        fail "$name contains hardcoded personal or private reference"
    fi
done
pass "zero hardcoded personal paths, IPs, or device names across all 7 scripts"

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

# Verify lume-comp compositor detection, protection, and child-app grouping.
python3 - "$SCRIPTS_DIR/procmon.py" <<'PY'
import importlib.util, sys

spec = importlib.util.spec_from_file_location("procmon", sys.argv[1])
assert spec and spec.loader
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

m = mod.Monitor(dry_run=True)
m.compositor = -1

def mk(pid, ppid, comm, start, uid=mod.MYUID):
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

procs = {
    1: mk(1, 0, "systemd", 1, uid=0),
    100: mk(100, 1, "systemd", 10),
    200: mk(200, 100, "lume-session-co", 20),
    201: mk(201, 200, "lume-comp", 25),
    300: mk(300, 201, "firefox", 40),
    301: mk(301, 300, "Web Content", 45),
    400: mk(400, 201, "lume-comp", 50),
}
m.cgroup_cache[(300, 40)] = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-lume-firefox-300.scope"
m.cgroup_cache[(301, 45)] = m.cgroup_cache[(300, 40)]
m.cgroup_cache[(400, 50)] = "/user.slice/user-1000.slice/user@1000.service/app.slice/app-lume-nested-400.scope"

groups = m.group_all(procs)
assert m.compositor == 201, f"expected primary lume-comp pid 201, got {m.compositor}"
assert "201:25" in groups, f"missing lume-comp group: {list(groups)}"
assert "200:20" not in groups, "lume-session-co should merge into lume-comp group"
assert "300:40" in groups, "app launched by lume-comp must have its own group"
assert "400:50" in groups, "nested lume-comp must have its own group"

comp_desc = m.describe(groups["201:25"], procs)
assert comp_desc["kind"] == "session", f"expected session kind: {comp_desc}"
assert comp_desc["protected"] is True and comp_desc["killable"] is False, f"lume-comp must be protected: {comp_desc}"

app_desc = m.describe(groups["300:40"], procs)
assert app_desc["kind"] == "app" and app_desc["killable"] is True, f"child app should be killable app: {app_desc}"
assert app_desc["appId"] == "firefox", f"expected stripped appId 'firefox', got {app_desc['appId']!r}"

nested_desc = m.describe(groups["400:50"], procs)
assert nested_desc["name"] == "lume-comp (nested)", f"expected nested name, got {nested_desc['name']!r}"
PY
pass "procmon.py lume-comp compositor detection, protection, and app grouping verified"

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
pass "captive-portal.sh probe degrades gracefully to 'offline' when nmcli is absent"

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
pass "phone-status.py degrades cleanly to JSON when lumed/tailscale/ssh are absent"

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

set +e
PATH="$MINIMAL_BIN" "$BASH_BIN" "$SCRIPTS_DIR/net-via.sh" wifi >/dev/null 2>"$TMP_SANDBOX/net.err"
rc=$?
set -e
NET_ERR=$(cat "$TMP_SANDBOX/net.err")
[ "$rc" -eq 1 ] || fail "net-via.sh wifi without nmcli expected exit 1, got $rc"
[ -n "$NET_ERR" ] || fail "net-via.sh wifi without nmcli expected stderr message"
pass "net-via.sh rejects invalid args and degrades cleanly when nmcli is absent"

echo "ALL HELPER SCRIPT CHECKS PASSED"
