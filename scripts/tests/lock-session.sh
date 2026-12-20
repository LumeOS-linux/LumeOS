#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Isolated sandbox test suite for scripts/lume-lock-session, data/lumeos/hyprlock.conf,
# and systemd/lume-lock.service. Never touches real HOME, XDG_RUNTIME_DIR, or live sessions.
set -euo pipefail

REPO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
SCRIPT="$REPO_ROOT/scripts/lume-lock-session"
UNIT="$REPO_ROOT/systemd/lume-lock.service"
HYPRLOCK_DEFAULT="$REPO_ROOT/data/lumeos/hyprlock.conf"

SANDBOX=$(mktemp -d "${TMPDIR:-/tmp}/lume-lock-test.XXXXXX")
_BG_PIDS=()
_RELEASE_FILES=()
cleanup() {
    local f="" pid=""
    for f in "${_RELEASE_FILES[@]}"; do
        : > "$f" 2>/dev/null || true
    done
    for pid in "${_BG_PIDS[@]}"; do
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    rm -rf "$SANDBOX"
}
trap cleanup EXIT

PASS=0
FAIL=0

pass() {
    PASS=$((PASS + 1))
    printf '[PASS] %s\n' "$1"
}

fail() {
    FAIL=$((FAIL + 1))
    printf '[FAIL] %s\n' "$1" >&2
}

assert_eq() {
    local label=$1 got=$2 want=$3
    if [[ "$got" == "$want" ]]; then
        pass "$label"
    else
        fail "$label (got='$got', want='$want')"
    fi
}

assert_contains() {
    local label=$1 haystack=$2 needle=$3
    if [[ "$haystack" == *"$needle"* ]]; then
        pass "$label"
    else
        fail "$label (expected '$needle' in '$haystack')"
    fi
}

assert_not_contains() {
    local label=$1 haystack=$2 needle=$3
    if [[ "$haystack" != *"$needle"* ]]; then
        pass "$label"
    else
        fail "$label (did not expect '$needle' in '$haystack')"
    fi
}

wait_for_file() {
    local path=$1 ticks=${2:-150} i=0
    while [[ ! -s "$path" && $i -lt $ticks ]]; do
        sleep 0.02
        i=$((i + 1))
    done
    [[ -s "$path" ]]
}

wait_for_lines() {
    local path=$1 want=$2 ticks=${3:-200} i=0 n=0
    while [[ $i -lt $ticks ]]; do
        n=$(awk 'END { print NR }' "$path" 2>/dev/null || echo 0)
        if (( n >= want )); then
            return 0
        fi
        sleep 0.02
        i=$((i + 1))
    done
    return 1
}

# Build a minimal coreutils/util-linux/python3 bin directory so tests never pick up
# host lockers (like /usr/bin/hyprlock) or host swayidle/gdbus unintentionally.
COREBIN="$SANDBOX/corebin"
mkdir -p "$COREBIN"
for tool in bash sh awk cat chmod date dirname basename env flock id kill mkdir mktemp mv printf python3 readlink rm setsid sleep sort stat timeout true false; do
    tpath=$(type -P "$tool" 2>/dev/null || true)
    if [[ -n "$tpath" ]]; then
        ln -sf "$tpath" "$COREBIN/$tool"
    fi
done

make_fake_bin() {
    local dir=$1 name=$2 body=$3
    mkdir -p "$dir"
    printf '#!/usr/bin/env bash\n%s\n' "$body" > "$dir/$name"
    chmod +x "$dir/$name"
}

run_isolated() {
    local fakebin=$1 home_dir=$2 run_dir=$3 sys_wall_dirs=$4
    shift 4
    env -i \
        PATH="$fakebin:$COREBIN" \
        HOME="$home_dir" \
        XDG_CONFIG_HOME="$home_dir/.config" \
        XDG_RUNTIME_DIR="$run_dir" \
        LUME_SYSTEM_WALLPAPER_DIRS="$sys_wall_dirs" \
        LUME_SYSTEM_HYPRLOCK_CONFS="" \
        LUME_LOCK_NO_SYSTEMD_SCOPE=1 \
        "$SCRIPT" "$@"
}

# ---------------------------------------------------------------------------
# 1. Static checks: bash -n, embedded Python AST, shellcheck, unit, hyprlock.conf
# ---------------------------------------------------------------------------
if bash -n "$SCRIPT" && bash -n "${BASH_SOURCE[0]}"; then
    pass "bash -n passes on lume-lock-session and test suite"
else
    fail "bash -n failed"
fi

if python3 - "$SCRIPT" <<'PY'
import ast, re, sys
text = open(sys.argv[1], encoding="utf-8").read()
blocks = re.findall(r"<<'PY'\n(.*?)\nPY\b", text, re.S)
assert len(blocks) == 2, f"expected 2 embedded python blocks, got {len(blocks)}"
for idx, b in enumerate(blocks):
    ast.parse(b, filename=f"embedded-{idx}.py")
PY
then
    pass "embedded python3 blocks parse cleanly"
else
    fail "embedded python3 syntax error"
fi

if command -v shellcheck >/dev/null 2>&1; then
    if shellcheck "$SCRIPT" "${BASH_SOURCE[0]}"; then
        pass "shellcheck passes with 0 warnings"
    else
        fail "shellcheck reported warnings"
    fi
else
    printf '[SKIP] shellcheck not installed\n'
fi

if [[ -f "$UNIT" ]]; then
    unit_text=$(cat "$UNIT")
    assert_contains "systemd unit sets Slice=lume-ui.slice" "$unit_text" "Slice=lume-ui.slice"
    assert_contains "systemd unit sets KillMode=process" "$unit_text" "KillMode=process"
    assert_contains "systemd unit guards against hypridle" "$unit_text" "ExecCondition="
    assert_contains "systemd unit guards hypridle by name" "$unit_text" "hypridle"
    assert_contains "systemd unit sets ConditionEnvironment=WAYLAND_DISPLAY" "$unit_text" "ConditionEnvironment=WAYLAND_DISPLAY"
    assert_contains "systemd unit runs lume-lock-session --listen" "$unit_text" "ExecStart=%h/.local/bin/lume-lock-session --listen"
    assert_contains "systemd unit binds graphical-session.target" "$unit_text" "PartOf=graphical-session.target"
else
    fail "systemd/lume-lock.service missing"
fi

if [[ -f "$HYPRLOCK_DEFAULT" ]]; then
    hc_text=$(cat "$HYPRLOCK_DEFAULT")
    assert_contains "data/lumeos/hyprlock.conf sets blur_passes = 0" "$hc_text" "blur_passes = 0"
    assert_not_contains "data/lumeos/hyprlock.conf never references hyprlock-gen.sh" "$hc_text" "hyprlock-gen"
else
    fail "data/lumeos/hyprlock.conf missing"
fi

# ---------------------------------------------------------------------------
# 2. Locker priority selection (LUME_LOCKER > lume-lock > swaylock > hyprlock > gtklock)
# ---------------------------------------------------------------------------
T2="$SANDBOX/t2"
mkdir -p "$T2/bin" "$T2/home/.config" "$T2/run"

make_fake_bin "$T2/bin" custom-locker 'exit 0'
make_fake_bin "$T2/bin" lume-lock 'exit 0'
make_fake_bin "$T2/bin" swaylock 'if [[ "${1:-}" == "--help" ]]; then echo "  --ready-fd"; exit 0; fi; exit 0'
make_fake_bin "$T2/bin" hyprlock 'exit 0'
make_fake_bin "$T2/bin" gtklock 'if [[ "${1:-}" == "--help" ]]; then echo "Usage: gtklock"; exit 0; fi; exit 0'

out=$(env -i PATH="$T2/bin:$COREBIN" HOME="$T2/home" XDG_CONFIG_HOME="$T2/home/.config" \
    XDG_RUNTIME_DIR="$T2/run" LUME_LOCKER="$T2/bin/custom-locker" "$SCRIPT" --check)
assert_eq "priority: LUME_LOCKER path overrides lume-lock" "$out" "$T2/bin/custom-locker"

out=$(env -i PATH="$T2/bin:$COREBIN" HOME="$T2/home" XDG_CONFIG_HOME="$T2/home/.config" \
    XDG_RUNTIME_DIR="$T2/run" LUME_LOCKER="gtklock" "$SCRIPT" --check)
assert_eq "priority: LUME_LOCKER command name in PATH overrides lume-lock" "$out" "$T2/bin/gtklock"

touch "$T2/bin/not-exec"
out=$(env -i PATH="$T2/bin:$COREBIN" HOME="$T2/home" XDG_CONFIG_HOME="$T2/home/.config" \
    XDG_RUNTIME_DIR="$T2/run" LUME_LOCKER="$T2/bin/not-exec" "$SCRIPT" --check 2>/dev/null)
assert_eq "priority: non-executable LUME_LOCKER falls back to lume-lock" "$out" "$T2/bin/lume-lock"

out=$(run_isolated "$T2/bin" "$T2/home" "$T2/run" "" --check)
assert_eq "priority: lume-lock beats swaylock/hyprlock/gtklock" "$out" "$T2/bin/lume-lock"

rm -f "$T2/bin/lume-lock"
out=$(run_isolated "$T2/bin" "$T2/home" "$T2/run" "" --check)
assert_eq "priority: swaylock beats hyprlock/gtklock" "$out" "$T2/bin/swaylock"

rm -f "$T2/bin/swaylock"
out=$(run_isolated "$T2/bin" "$T2/home" "$T2/run" "" --check)
assert_eq "priority: hyprlock beats gtklock" "$out" "$T2/bin/hyprlock"

rm -f "$T2/bin/hyprlock"
out=$(run_isolated "$T2/bin" "$T2/home" "$T2/run" "" --check)
assert_eq "priority: gtklock selected when only remaining locker" "$out" "$T2/bin/gtklock"

rm -f "$T2/bin/gtklock"
rc=0
err_out=$(run_isolated "$T2/bin" "$T2/home" "$T2/run" "" --check 2>&1) || rc=$?
if (( rc != 0 )); then
    pass "priority: --check exits non-zero when no locker installed"
else
    fail "priority: --check should fail when no locker installed"
fi
assert_contains "priority: missing locker recommends lume-lock" "$err_out" "Install lume-lock (LumeOS)"

rc=0
run_isolated "$T2/bin" "$T2/home" "$T2/run" "" --now >/dev/null 2>&1 || rc=$?
if (( rc != 0 )); then
    pass "priority: --now exits non-zero when no locker installed"
else
    fail "priority: --now should fail when no locker installed"
fi

# ---------------------------------------------------------------------------
# 3. G2/A6/A12: swaylock NEVER uses --effect-blur / --screenshots / --fade-in / alpha
# ---------------------------------------------------------------------------
T3="$SANDBOX/t3"
mkdir -p "$T3/bin-effects" "$T3/bin-gtk-bg" "$T3/bin-gtk-plain" "$T3/home/.config/lumeos" "$T3/run"
printf 'fake-img' > "$T3/home/wall.png"
printf '%s\n' "$T3/home/wall.png" > "$T3/home/.config/lumeos/wallpaper"

make_fake_bin "$T3/bin-effects" swaylock 'if [[ "${1:-}" == "--help" ]]; then printf "  --ready-fd\n  --effect-blur\n  --effect-vignette\n  --screenshots\n  --clock\n  --fade-in\n"; exit 0; fi; exit 0'
make_fake_bin "$T3/bin-gtk-bg" gtklock 'if [[ "${1:-}" == "--help" ]]; then printf "  -b, --background\n"; exit 0; fi; exit 0'
make_fake_bin "$T3/bin-gtk-plain" gtklock 'if [[ "${1:-}" == "--help" ]]; then printf "  -d, --daemonize\n"; exit 0; fi; exit 0'

out=$(run_isolated "$T3/bin-effects" "$T3/home" "$T3/run" "" --dry-run)
assert_contains "swaylock includes opaque base color" "$out" "-c 0f141e"
assert_contains "swaylock includes unblurred wallpaper" "$out" "-i $T3/home/wall.png -s fill"
assert_contains "swaylock uses opaque inside color (ff)" "$out" "--inside-color 0f141eff"
assert_contains "swaylock uses opaque line color (ff)" "$out" "--line-color 0f141eff"
assert_contains "swaylock uses opaque separator color (ff)" "$out" "--separator-color 0f141eff"
assert_not_contains "G2: swaylock NEVER passes --effect-blur even on swaylock-effects" "$out" "--effect-blur"
assert_not_contains "G2: swaylock NEVER passes --effect-*" "$out" "--effect-"
assert_not_contains "G2: swaylock NEVER passes --screenshots" "$out" "--screenshots"
assert_not_contains "A12: swaylock NEVER passes --fade-in" "$out" "--fade-in"
assert_not_contains "A12: swaylock NEVER passes semi-transparent inside color" "$out" "0f141ecc"

out=$(run_isolated "$T3/bin-gtk-bg" "$T3/home" "$T3/run" "" --dry-run)
assert_contains "gtklock with --background passes wallpaper" "$out" "--background $T3/home/wall.png"

out=$(run_isolated "$T3/bin-gtk-plain" "$T3/home" "$T3/run" "" --dry-run)
assert_not_contains "gtklock without --background omits --background" "$out" "--background"

mkdir -p "$T3/bin-lume"
make_fake_bin "$T3/bin-lume" lume-lock 'if [[ "${1:-}" == "--help" ]]; then printf "  --ready-fd <FD>\n  --wallpaper, -w <PATH>\n"; exit 0; fi; exit 0'
out=$(run_isolated "$T3/bin-lume" "$T3/home" "$T3/run" "" --dry-run)
assert_contains "lume-lock gets the desktop wallpaper" "$out" "--wallpaper $T3/home/wall.png"
assert_not_contains "lume-lock never gets blur flags" "$out" "--effect-"

# ---------------------------------------------------------------------------
# 4. A2: hyprlock config resolution, zero-blur fallback generation, and --check
# ---------------------------------------------------------------------------
T4H="$SANDBOX/t4h"
mkdir -p "$T4H/bin" "$T4H/home/.config/lumeos" "$T4H/run" "$T4H/sys"
printf 'wall-bytes' > "$T4H/home/wall.jpg"
printf '%s\n' "$T4H/home/wall.jpg" > "$T4H/home/.config/lumeos/wallpaper"
make_fake_bin "$T4H/bin" hyprlock '
if [[ "${1:-}" == "--help" ]]; then exit 0; fi
printf "[1.000] {Default Queue} ext_session_lock_v1#11.locked()\n" >&2
sleep 0.1
exit 0
'

# 4a. Clean install (no user or system hyprlock.conf) -> runtime fallback generated with -c
out=$(run_isolated "$T4H/bin" "$T4H/home" "$T4H/run" "" --dry-run)
assert_contains "A2: hyprlock clean install passes -c runtime fallback" "$out" "-c $T4H/run/lume-session/hyprlock.conf"

# Trigger real fallback generation via a short run and inspect generated config
run_isolated "$T4H/bin" "$T4H/home" "$T4H/run" "" --now >/dev/null 2>&1 || true
if [[ -f "$T4H/run/lume-session/hyprlock.conf" ]]; then
    gen_conf=$(cat "$T4H/run/lume-session/hyprlock.conf")
    assert_contains "A2: generated hyprlock.conf sets blur_passes = 0" "$gen_conf" "blur_passes = 0"
    assert_contains "A2: generated hyprlock.conf disables screencopy" "$gen_conf" "disable_screencopy = true"
    assert_contains "A2: generated hyprlock.conf embeds resolved wallpaper" "$gen_conf" "path = $T4H/home/wall.jpg"
    assert_not_contains "A2: generated hyprlock.conf never uses hyprlock-gen" "$gen_conf" "hyprlock-gen"
else
    fail "A2: expected generated fallback hyprlock.conf at $T4H/run/lume-session/hyprlock.conf"
fi

# 4b. System hyprlock.conf used when present and no user config exists
cp "$HYPRLOCK_DEFAULT" "$T4H/sys/hyprlock.conf"
out=$(env -i PATH="$T4H/bin:$COREBIN" HOME="$T4H/home" XDG_CONFIG_HOME="$T4H/home/.config" \
    XDG_RUNTIME_DIR="$T4H/run" LUME_SYSTEM_WALLPAPER_DIRS="" \
    LUME_SYSTEM_HYPRLOCK_CONFS="$T4H/sys/hyprlock.conf" "$SCRIPT" --dry-run)
assert_contains "A2: system hyprlock.conf passed via -c" "$out" "-c $T4H/sys/hyprlock.conf"

# 4c. User ~/.config/hypr/hyprlock.conf takes precedence over system config
mkdir -p "$T4H/home/.config/hypr"
printf 'general {}\n' > "$T4H/home/.config/hypr/hyprlock.conf"
out=$(env -i PATH="$T4H/bin:$COREBIN" HOME="$T4H/home" XDG_CONFIG_HOME="$T4H/home/.config" \
    XDG_RUNTIME_DIR="$T4H/run" LUME_SYSTEM_WALLPAPER_DIRS="" \
    LUME_SYSTEM_HYPRLOCK_CONFS="$T4H/sys/hyprlock.conf" "$SCRIPT" --dry-run)
assert_contains "A2: user hyprlock.conf beats system config" "$out" "-c $T4H/home/.config/hypr/hyprlock.conf"

# 4d. Empty/broken user hyprlock.conf fails --check
: > "$T4H/home/.config/hypr/hyprlock.conf"
rc=0
run_isolated "$T4H/bin" "$T4H/home" "$T4H/run" "" --check >/dev/null 2>&1 || rc=$?
if (( rc != 0 )); then
    pass "A2: --check rejects empty user hyprlock.conf"
else
    fail "A2: --check should reject empty user hyprlock.conf"
fi

# ---------------------------------------------------------------------------
# 5. Wallpaper resolution order: user -> /usr/local/share -> /usr/share -> solid dark
# ---------------------------------------------------------------------------
T4="$SANDBOX/t4"
mkdir -p "$T4/bin" "$T4/home/.config/lumeos" "$T4/home/Pictures" "$T4/run" "$T4/sys-local" "$T4/sys-usr"
make_fake_bin "$T4/bin" swaylock 'if [[ "${1:-}" == "--help" ]]; then echo "  --ready-fd"; exit 0; fi; exit 0'

printf 'user-img' > "$T4/home/Pictures/my-wall.jpg"
printf 'local-img' > "$T4/sys-local/wallpaper.jpg"
printf 'usr-img' > "$T4/sys-usr/wallpaper.png"
SYS_DIRS="$T4/sys-local:$T4/sys-usr"

cat > "$T4/home/.config/lumeos/wallpaper" <<'EOF'
# comment line should be ignored
  ~/Pictures/my-wall.jpg
EOF
out=$(run_isolated "$T4/bin" "$T4/home" "$T4/run" "$SYS_DIRS" --dry-run)
assert_contains "wallpaper: user wallpaper (~ expanded) wins" "$out" "-i $T4/home/Pictures/my-wall.jpg -s fill"

printf '%s\n' "$T4/home/Pictures/deleted.jpg" > "$T4/home/.config/lumeos/wallpaper"
out=$(run_isolated "$T4/bin" "$T4/home" "$T4/run" "$SYS_DIRS" --dry-run)
assert_contains "wallpaper: falls back to /usr/local/share/lumeos/wallpaper.*" "$out" "-i $T4/sys-local/wallpaper.jpg -s fill"

rm -f "$T4/sys-local/wallpaper.jpg"
out=$(run_isolated "$T4/bin" "$T4/home" "$T4/run" "$SYS_DIRS" --dry-run)
assert_contains "wallpaper: falls back to /usr/share/lumeos/wallpaper.*" "$out" "-i $T4/sys-usr/wallpaper.png -s fill"

rm -f "$T4/sys-usr/wallpaper.png" "$T4/home/.config/lumeos/wallpaper"
out=$(run_isolated "$T4/bin" "$T4/home" "$T4/run" "$SYS_DIRS" --dry-run)
assert_contains "wallpaper: solid dark fallback uses -c 0f141e" "$out" "-c 0f141e"
assert_not_contains "wallpaper: solid dark fallback omits -i" "$out" " -i "

# ---------------------------------------------------------------------------
# 6. Rejects missing / unowned / unsafe XDG_RUNTIME_DIR
# ---------------------------------------------------------------------------
T5="$SANDBOX/t5"
mkdir -p "$T5/bin" "$T5/home/.config" "$T5/real-run" "$T5/world-run"
make_fake_bin "$T5/bin" lume-lock 'exit 0'
ln -s "$T5/real-run" "$T5/sym-run"
chmod 0777 "$T5/world-run"

expect_runtime_rejected() {
    local label=$1
    shift
    local rc=0
    "$@" >/dev/null 2>&1 || rc=$?
    if (( rc != 0 )); then
        pass "runtime dir rejected: $label"
    else
        fail "runtime dir should be rejected: $label"
    fi
}

expect_runtime_rejected "unset XDG_RUNTIME_DIR" \
    env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" "$SCRIPT" --dry-run
expect_runtime_rejected "empty XDG_RUNTIME_DIR" \
    env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" XDG_RUNTIME_DIR="" "$SCRIPT" --dry-run
expect_runtime_rejected "/tmp refused" \
    env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" XDG_RUNTIME_DIR="/tmp" "$SCRIPT" --dry-run
expect_runtime_rejected "/var/tmp refused" \
    env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" XDG_RUNTIME_DIR="/var/tmp" "$SCRIPT" --dry-run
expect_runtime_rejected "non-existent directory" \
    env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" XDG_RUNTIME_DIR="$T5/does-not-exist" "$SCRIPT" --dry-run
expect_runtime_rejected "symlink XDG_RUNTIME_DIR" \
    env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" XDG_RUNTIME_DIR="$T5/sym-run" "$SCRIPT" --dry-run
expect_runtime_rejected "world-writable XDG_RUNTIME_DIR" \
    env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" XDG_RUNTIME_DIR="$T5/world-run" "$SCRIPT" --dry-run
if [[ "$(id -u)" != "0" && -d /usr ]]; then
    expect_runtime_rejected "unowned directory (/usr)" \
        env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" XDG_RUNTIME_DIR="/usr" "$SCRIPT" --dry-run
fi
ln -s "$T5/target" "$T5/real-run/lume-lock.lock"
expect_runtime_rejected "symlink lockfile inside XDG_RUNTIME_DIR" \
    env -i PATH="$T5/bin:$COREBIN" HOME="$T5/home" XDG_RUNTIME_DIR="$T5/real-run" "$SCRIPT" --now
rm -f "$T5/real-run/lume-lock.lock"

# ---------------------------------------------------------------------------
# 7. A1 / A4 / A10: Fail-closed confirmation, fallback on crash, zero keystroke leak
# ---------------------------------------------------------------------------
T6="$SANDBOX/t6"
mkdir -p "$T6/bin" "$T6/home/.config" "$T6/run"
NOTIFY_LOG="$T6/notify.log"
make_fake_bin "$T6/bin" notify-send "printf '%s\n' \"\$*\" >> \"$NOTIFY_LOG\""

# 7a. Locker that exits 0 without locking (e.g. LUME_LOCKER=/bin/true) MUST FAIL
make_fake_bin "$T6/bin" silent-zero 'exit 0'
rc=0
env -i PATH="$T6/bin:$COREBIN" HOME="$T6/home" XDG_CONFIG_HOME="$T6/home/.config" \
    XDG_RUNTIME_DIR="$T6/run" LUME_LOCKER="$T6/bin/silent-zero" \
    LUME_LOCK_READY_TIMEOUT=0.4 LUME_LOCK_NO_SYSTEMD_SCOPE=1 \
    "$SCRIPT" --now --detach >/dev/null 2>&1 || rc=$?
if (( rc != 0 )); then
    pass "A1/A10: silent exit-0 locker fails closed under --now --detach"
else
    fail "A1/A10: silent exit-0 locker MUST NOT return 0"
fi
assert_contains "A1: critical notification sent on lock failure" "$(cat "$NOTIFY_LOG" 2>/dev/null || true)" "-u critical"
assert_contains "A1/A10: lock.log records LUME_LOCKER and failure" "$(cat "$T6/run/lume-session/lock.log" 2>/dev/null || true)" "LOCK FAILED"

# 7b. Live locker that stays alive without locking (hung / sleep) MUST FAIL and be killed
HUNG_PID_FILE="$T6/hung.pid"
make_fake_bin "$T6/bin" hung-locker "printf '%s\n' \"\$\$\" > \"$HUNG_PID_FILE\"; sleep 30"
rc=0
env -i PATH="$T6/bin:$COREBIN" HOME="$T6/home" XDG_CONFIG_HOME="$T6/home/.config" \
    XDG_RUNTIME_DIR="$T6/run" LUME_LOCKER="$T6/bin/hung-locker" \
    LUME_LOCK_READY_TIMEOUT=0.3 LUME_LOCK_NO_SYSTEMD_SCOPE=1 \
    "$SCRIPT" --now --detach >/dev/null 2>&1 || rc=$?
if (( rc != 0 )); then
    pass "A1: live locker that never locks fails closed after timeout"
else
    fail "A1: live locker that never locks MUST NOT return 0"
fi
if [[ -s "$HUNG_PID_FILE" ]]; then
    hpid=$(cat "$HUNG_PID_FILE")
    sleep 0.1
    if ! kill -0 "$hpid" 2>/dev/null; then
        pass "A1: timed-out hung locker was killed cleanly"
    else
        kill -9 "$hpid" 2>/dev/null || true
        fail "A1: timed-out hung locker was left running"
    fi
fi

# 7c. Compositor sends ext_session_lock_v1.finished() (both legacy and libwayland 1.26) -> MUST FAIL closed
make_fake_bin "$T6/bin" finished-locker '
printf "[19:49:52.250435] {Default Queue} ext_session_lock_v1#9.finished()\n" >&2
sleep 5
'
rc=0
env -i PATH="$T6/bin:$COREBIN" HOME="$T6/home" XDG_CONFIG_HOME="$T6/home/.config" \
    XDG_RUNTIME_DIR="$T6/run" LUME_LOCKER="$T6/bin/finished-locker" \
    LUME_LOCK_READY_TIMEOUT=0.5 LUME_LOCK_NO_SYSTEMD_SCOPE=1 \
    "$SCRIPT" --now --detach >/dev/null 2>&1 || rc=$?
if (( rc != 0 )); then
    pass "B2: compositor finished() rejection (libwayland 1.26 format) fails closed"
else
    fail "B2: finished() rejection MUST NOT return 0"
fi

# 7d. Primary crashes -> automatic fallback to secondary (legacy format) + B1 deny-by-default zero stderr leak
T6F="$SANDBOX/t6f"
mkdir -p "$T6F/bin" "$T6F/home/.config" "$T6F/run"
FALLBACK_RELEASE="$T6F/release"
_RELEASE_FILES+=("$FALLBACK_RELEASE")
make_fake_bin "$T6F/bin" swaylock '
if [[ "${1:-}" == "--help" ]]; then echo "  --ready-fd"; exit 0; fi
echo "swaylock simulated crash" >&2
exit 139
'
make_fake_bin "$T6F/bin" hyprlock "
if [[ \"\${1:-}\" == \"--help\" ]]; then exit 0; fi
printf '[123.456] {Default Queue} ext_session_lock_v1#12.locked()\n' >&2
printf '[123.457] {Default Queue} wl_keyboard#5.key(1, 2, 30, 1)\n' >&2
printf '[19:49:52.250435] {Default Queue} wl_keyboard#13.key(99, 100, 31, 1)\n' >&2
printf 'untagged-wayland-debug-stderr-secret\n' >&2
i=0
while [[ ! -f \"$FALLBACK_RELEASE\" && \$i -lt 200 ]]; do
    sleep 0.02
    i=\$((i + 1))
done
exit 0
"
rc=0
run_isolated "$T6F/bin" "$T6F/home" "$T6F/run" "" --now --detach || rc=$?
assert_eq "A1/A3/B2: crashing primary falls back to secondary (legacy [123.456] locked)" "$rc" "0"
sleep 0.1
log_body=$(cat "$T6F/run/lume-session/lock.log" 2>/dev/null || true)
assert_contains "A1: lock.log captures crashing --ready-fd primary stderr" "$log_body" "swaylock simulated crash"
assert_contains "A1: lock.log records confirmed fallback lock" "$log_body" "locked via hyprlock"
assert_not_contains "B1: lock.log has 0 wl_keyboard entries (legacy + 1.26)" "$log_body" "wl_keyboard"
assert_not_contains "B1: WAYLAND_DEBUG mode denies by default (0 locker stderr lines persisted)" "$log_body" "untagged-wayland-debug-stderr-secret"
: > "$FALLBACK_RELEASE"
sleep 0.15

# 7e. B1/B2: libwayland 1.26 real [HH:MM:SS.us] {Default Queue} format with keys before & after locked()
T6W="$SANDBOX/t6w"
mkdir -p "$T6W/bin" "$T6W/home/.config" "$T6W/run"
WL126_RELEASE="$T6W/release"
_RELEASE_FILES+=("$WL126_RELEASE")
make_fake_bin "$T6W/bin" custom-wl126 "
printf '[19:49:52.100001] {Default Queue}  -> ext_session_lock_manager_v1#11.lock(new id ext_session_lock_v1#3)\n' >&2
printf '[19:49:52.150002] {Default Queue} wl_keyboard#13.key(1, 200, 30, 1)\n' >&2
printf '[19:49:52.250435] {Default Queue} ext_session_lock_v1#3.locked()\n' >&2
printf '[19:49:52.300003] {Default Queue} wl_keyboard#13.key(2, 250, 31, 1)\n' >&2
printf '[123.456] wl_keyboard#5.key(3, 260, 32, 1)\n' >&2
i=0
while [[ ! -f \"$WL126_RELEASE\" && \$i -lt 200 ]]; do
    sleep 0.02
    i=\$((i + 1))
done
exit 0
"
rc=0
env -i PATH="$T6W/bin:$COREBIN" HOME="$T6W/home" XDG_CONFIG_HOME="$T6W/home/.config" \
    XDG_RUNTIME_DIR="$T6W/run" LUME_LOCKER="$T6W/bin/custom-wl126" \
    LUME_LOCK_READY_TIMEOUT=1.0 LUME_LOCK_NO_SYSTEMD_SCOPE=1 \
    "$SCRIPT" --now --detach || rc=$?
assert_eq "B2: libwayland 1.26 [HH:MM:SS.us] {Default Queue} locked() confirmed with rc 0" "$rc" "0"
sleep 0.1
wl126_log=$(cat "$T6W/run/lume-session/lock.log" 2>/dev/null || true)
assert_contains "B2: lock.log records confirmed custom lock" "$wl126_log" "locked via custom"
assert_not_contains "B1: 0 wl_keyboard lines in lock.log under libwayland 1.26 + legacy" "$wl126_log" "wl_keyboard"
assert_not_contains "B1: 0 protocol lines in lock.log under libwayland 1.26" "$wl126_log" "Default Queue"
: > "$WL126_RELEASE"
sleep 0.15

# 7f. B3: missing locker and missing python3 both log to lock.log and notify critically
T6B3="$SANDBOX/t6b3"
mkdir -p "$T6B3/bin-nolock" "$T6B3/bin-nopy" "$T6B3/home/.config" "$T6B3/run1" "$T6B3/run2"
B3_NOTIFY1="$T6B3/notify1.log"
B3_NOTIFY2="$T6B3/notify2.log"
make_fake_bin "$T6B3/bin-nolock" notify-send "printf '%s\n' \"\$*\" >> \"$B3_NOTIFY1\""
rc=0
run_isolated "$T6B3/bin-nolock" "$T6B3/home" "$T6B3/run1" "" --now >/dev/null 2>&1 || rc=$?
if (( rc != 0 )); then
    pass "B3: missing locker exits non-zero"
else
    fail "B3: missing locker should exit non-zero"
fi
assert_contains "B3: missing locker writes LOCK FAILED to lock.log" "$(cat "$T6B3/run1/lume-session/lock.log" 2>/dev/null || true)" "LOCK FAILED"
assert_contains "B3: missing locker sends critical notification" "$(cat "$B3_NOTIFY1" 2>/dev/null || true)" "-u critical"

# Build corebin without python3 to test B3 missing python3 branch
for tool in bash sh awk cat chmod date dirname basename env flock id kill mkdir mktemp mv printf readlink rm setsid sleep sort stat timeout true false; do
    tpath=$(type -P "$tool" 2>/dev/null || true)
    [[ -n "$tpath" ]] && ln -sf "$tpath" "$T6B3/bin-nopy/$tool"
done
make_fake_bin "$T6B3/bin-nopy" swaylock 'exit 0'
make_fake_bin "$T6B3/bin-nopy" notify-send "printf '%s\n' \"\$*\" >> \"$B3_NOTIFY2\""
rc=0
env -i PATH="$T6B3/bin-nopy" HOME="$T6B3/home" XDG_CONFIG_HOME="$T6B3/home/.config" \
    XDG_RUNTIME_DIR="$T6B3/run2" LUME_SYSTEM_WALLPAPER_DIRS="" \
    "$SCRIPT" --now >/dev/null 2>&1 || rc=$?
if (( rc != 0 )); then
    pass "B3: missing python3 exits non-zero"
else
    fail "B3: missing python3 should exit non-zero"
fi
assert_contains "B3: missing python3 writes LOCK FAILED to lock.log" "$(cat "$T6B3/run2/lume-session/lock.log" 2>/dev/null || true)" "python3"
assert_contains "B3: missing python3 sends critical notification" "$(cat "$B3_NOTIFY2" 2>/dev/null || true)" "-u critical"

# ---------------------------------------------------------------------------
# 8. A1 / A7 / A11: --ready-fd confirmation, concurrent flock, post-lock kill -9 relaunch
# ---------------------------------------------------------------------------
T7="$SANDBOX/t7"
mkdir -p "$T7/bin" "$T7/home/.config" "$T7/run"
SWAY_PIDS="$T7/sway.pids"
SWAY_RELEASE="$T7/sway.release"
_RELEASE_FILES+=("$SWAY_RELEASE")

make_fake_bin "$T7/bin" swaylock "
if [[ \"\${1:-}\" == \"--help\" ]]; then
    echo '  --ready-fd <fd>'
    exit 0
fi
ready_fd=\"\"
while (( \$# > 0 )); do
    if [[ \"\$1\" == \"--ready-fd\" ]]; then
        shift
        ready_fd=\"\$1\"
    fi
    shift
done
printf '%s\n' \"\$\$\" >> \"$SWAY_PIDS\"
if [[ -n \"\$ready_fd\" ]]; then
    printf '\n' >&\"\$ready_fd\"
    eval \"exec \${ready_fd}>&-\"
fi
i=0
while [[ ! -f \"$SWAY_RELEASE\" && \$i -lt 300 ]]; do
    sleep 0.02
    i=\$((i + 1))
done
exit 0
"

rc=0
run_isolated "$T7/bin" "$T7/home" "$T7/run" "" --now --detach || rc=$?
assert_eq "A1/A4: swaylock --ready-fd --now --detach confirms lock and returns 0" "$rc" "0"
state_text=$(cat "$T7/run/lume-lock.state" 2>/dev/null || true)
assert_contains "A11: lume-lock.state records confirmed locked state" "$state_text" "locked "

# Concurrent invocation sees confirmed lock and exits 0 without launching duplicate
rc2=0
run_isolated "$T7/bin" "$T7/home" "$T7/run" "" --now --detach || rc2=$?
assert_eq "A11: concurrent second invocation exits 0 when already locked" "$rc2" "0"
count=$(awk 'END { print NR }' "$SWAY_PIDS")
assert_eq "A11: concurrent invocation did not launch duplicate swaylock" "$count" "1"

# A7: Kill the active locker with SIGKILL (-9) -> supervisor MUST relaunch a new one!
pid1=$(head -n 1 "$SWAY_PIDS")
kill -9 "$pid1" 2>/dev/null || true
if wait_for_lines "$SWAY_PIDS" 2 150; then
    pid2=$(sed -n '2p' "$SWAY_PIDS")
    if [[ -n "$pid2" && "$pid2" != "$pid1" ]]; then
        pass "A7: post-lock SIGKILL triggered automatic locker relaunch (pid $pid1 -> $pid2)"
    else
        fail "A7: expected new PID after SIGKILL (pid1=$pid1, pid2=$pid2)"
    fi
else
    fail "A7: supervisor did not relaunch locker after post-lock SIGKILL"
fi

# Clean unlock releases state + flock so a fresh lock succeeds afterwards
: > "$SWAY_RELEASE"
i=0
while [[ -e "$T7/run/lume-lock.state" && $i -lt 150 ]]; do
    sleep 0.02
    i=$((i + 1))
done
if [[ ! -e "$T7/run/lume-lock.state" ]]; then
    pass "clean unlock removes lume-lock.state"
else
    fail "clean unlock left stale lume-lock.state"
fi

rm -f "$SWAY_RELEASE"
rc3=0
run_isolated "$T7/bin" "$T7/home" "$T7/run" "" --now --detach || rc3=$?
assert_eq "subsequent lock after clean unlock succeeds" "$rc3" "0"
count=$(awk 'END { print NR }' "$SWAY_PIDS")
assert_eq "subsequent lock launched fresh instance" "$count" "3"
: > "$SWAY_RELEASE"
sleep 0.15

# ---------------------------------------------------------------------------
# 9. A8 / A9: --listen mode (swayidle wrapper + gdbus fallback)
# ---------------------------------------------------------------------------
T8="$SANDBOX/t8"
mkdir -p "$T8/bin-swayidle" "$T8/bin-gdbus" "$T8/bin-none" "$T8/home/.config" "$T8/run"

SWAYIDLE_LOG="$T8/swayidle-args.log"
make_fake_bin "$T8/bin-swayidle" swaylock 'if [[ "${1:-}" == "--help" ]]; then echo "  --ready-fd"; exit 0; fi; exit 0'
make_fake_bin "$T8/bin-swayidle" swayidle "printf '%s\n' \"\$@\" > \"$SWAYIDLE_LOG\""

out=$(run_isolated "$T8/bin-swayidle" "$T8/home" "$T8/run" "" --listen --dry-run)
assert_contains "listen dry-run selects swayidle -w" "$out" "$T8/bin-swayidle/swayidle -w"
assert_contains "listen dry-run wires lock handler" "$out" " lock "
assert_contains "listen dry-run wires before-sleep handler" "$out" " before-sleep "

run_isolated "$T8/bin-swayidle" "$T8/home" "$T8/run" "" --listen
swayidle_args=$(cat "$SWAYIDLE_LOG")
assert_contains "listen execs swayidle with -w" "$swayidle_args" "-w"
assert_contains "listen execs swayidle with --now --detach callback" "$swayidle_args" "--now --detach"

# Single-instance --listen guard prevents duplicate listeners
LISTEN_STARTED="$T8/listen-started"
LISTEN_RELEASE="$T8/listen-release"
LISTEN_COUNT_LOG="$T8/listen-count.log"
_RELEASE_FILES+=("$LISTEN_RELEASE")
make_fake_bin "$T8/bin-swayidle" swayidle "
printf 'listen\n' >> \"$LISTEN_COUNT_LOG\"
printf '%s\n' \"\$\$\" > \"$LISTEN_STARTED\"
i=0
while [[ ! -f \"$LISTEN_RELEASE\" && \$i -lt 200 ]]; do
    sleep 0.02
    i=\$((i + 1))
done
exit 0
"
run_isolated "$T8/bin-swayidle" "$T8/home" "$T8/run" "" --listen &
lp1=$!
_BG_PIDS+=("$lp1")
if wait_for_file "$LISTEN_STARTED" 150; then
    rc_l2=0
    run_isolated "$T8/bin-swayidle" "$T8/home" "$T8/run" "" --listen 2>/dev/null || rc_l2=$?
    assert_eq "listen: concurrent second listener exits 0 cleanly" "$rc_l2" "0"
    lcount=$(awk 'END { print NR }' "$LISTEN_COUNT_LOG")
    assert_eq "listen: concurrent second listener does not spawn duplicate swayidle" "$lcount" "1"
    : > "$LISTEN_RELEASE"
    wait "$lp1" 2>/dev/null || true
else
    fail "listen: first fake swayidle failed to start"
fi

# A9: gdbus fallback uses GetSession "auto", closes FD 7, filters own session Lock + PrepareForSleep(true)
GDBUS_CALL_LOG="$T8/gdbus-call.log"
GDBUS_LOCK_LOG="$T8/gdbus-locks.log"
GDBUS_RELEASE="$T8/gdbus-release"
_RELEASE_FILES+=("$GDBUS_RELEASE")
make_fake_bin "$T8/bin-gdbus" swaylock "
if [[ \"\${1:-}\" == \"--help\" ]]; then echo '  --ready-fd'; exit 0; fi
ready_fd=\"\"
while (( \$# > 0 )); do
    if [[ \"\$1\" == \"--ready-fd\" ]]; then shift; ready_fd=\"\$1\"; fi
    shift
done
printf 'locked\n' >> \"$GDBUS_LOCK_LOG\"
if [[ -n \"\$ready_fd\" ]]; then printf '\n' >&\"\$ready_fd\"; eval \"exec \${ready_fd}>&-\"; fi
sleep 0.12
exit 0
"
make_fake_bin "$T8/bin-gdbus" gdbus "
if [[ \"\${1:-}\" == \"call\" ]]; then
    printf '%s\n' \"\$*\" >> \"$GDBUS_CALL_LOG\"
    printf \"(objectpath '/org/freedesktop/login1/session/_42',)\n\"
    exit 0
fi
if [[ \"\${1:-}\" == \"monitor\" ]]; then
    printf '/org/freedesktop/login1/session/_99: org.freedesktop.login1.Session.Lock ()\n'
    printf '/org/freedesktop/login1/session/_42: org.freedesktop.login1.Session.Lock ()\n'
    sleep 0.25
    printf '/org/freedesktop/login1: org.freedesktop.login1.Manager.PrepareForSleep (false,)\n'
    printf '/org/freedesktop/login1: org.freedesktop.login1.Manager.PrepareForSleep (true,)\n'
    sleep 0.25
    exit 0
fi
exit 1
"
run_isolated "$T8/bin-gdbus" "$T8/home" "$T8/run" "" --listen 2>/dev/null
assert_contains "A9: gdbus fallback queries GetSession auto" "$(cat "$GDBUS_CALL_LOG" 2>/dev/null || true)" "GetSession auto"
gdbus_count=$(awk 'END { print NR }' "$GDBUS_LOCK_LOG" 2>/dev/null || echo 0)
assert_eq "A9: gdbus fallback triggers on own Lock and PrepareForSleep(true) only" "$gdbus_count" "2"

rc_none=0
run_isolated "$T8/bin-none" "$T8/home" "$T8/run" "" --listen >/dev/null 2>&1 || rc_none=$?
if (( rc_none != 0 )); then
    pass "listen exits non-zero when neither swayidle nor gdbus is available"
else
    fail "listen should fail when neither swayidle nor gdbus is available"
fi

printf '\nSummary: %d passed, %d failed\n' "$PASS" "$FAIL"
(( FAIL == 0 ))
