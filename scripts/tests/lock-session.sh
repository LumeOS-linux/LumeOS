#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Isolated sandbox test suite for scripts/lume-lock-session and systemd/lume-lock.service.
# Never touches real HOME, XDG_RUNTIME_DIR, or live Wayland/systemd sessions.
set -euo pipefail

REPO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
SCRIPT="$REPO_ROOT/scripts/lume-lock-session"
UNIT="$REPO_ROOT/systemd/lume-lock.service"

SANDBOX=$(mktemp -d "${TMPDIR:-/tmp}/lume-lock-test.XXXXXX")
_BG_PIDS=()
cleanup() {
    local pid=""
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

# Build a minimal coreutils/util-linux bin directory so tests never pick up
# host lockers (like /usr/bin/hyprlock) or host swayidle/gdbus unintentionally.
COREBIN="$SANDBOX/corebin"
mkdir -p "$COREBIN"
for tool in bash sh awk cat chmod dirname basename env flock id kill mkdir mktemp mv printf readlink rm setsid sleep sort stat timeout true false; do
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

# ---------------------------------------------------------------------------
# 1. Static checks: bash -n, shellcheck (if installed), systemd unit check
# ---------------------------------------------------------------------------
if bash -n "$SCRIPT" && bash -n "${BASH_SOURCE[0]}"; then
    pass "bash -n passes on lume-lock-session and test suite"
else
    fail "bash -n failed"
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
    assert_contains "systemd unit sets ConditionEnvironment=WAYLAND_DISPLAY" "$unit_text" "ConditionEnvironment=WAYLAND_DISPLAY"
    assert_contains "systemd unit runs lume-lock-session --listen" "$unit_text" "ExecStart=%h/.local/bin/lume-lock-session --listen"
    assert_contains "systemd unit binds graphical-session.target" "$unit_text" "PartOf=graphical-session.target"
else
    fail "systemd/lume-lock.service missing"
fi

# Helper: run script in a clean isolated environment
run_isolated() {
    local fakebin=$1 home_dir=$2 run_dir=$3 sys_wall_dirs=$4
    shift 4
    env -i \
        PATH="$fakebin:$COREBIN" \
        HOME="$home_dir" \
        XDG_CONFIG_HOME="$home_dir/.config" \
        XDG_RUNTIME_DIR="$run_dir" \
        LUME_SYSTEM_WALLPAPER_DIRS="$sys_wall_dirs" \
        "$SCRIPT" "$@"
}

# ---------------------------------------------------------------------------
# 2. Locker priority selection
# ---------------------------------------------------------------------------
T2="$SANDBOX/t2"
mkdir -p "$T2/bin" "$T2/home/.config" "$T2/run"

make_fake_bin "$T2/bin" custom-locker 'exit 0'
make_fake_bin "$T2/bin" lume-lock 'exit 0'
make_fake_bin "$T2/bin" swaylock 'if [[ "${1:-}" == "--help" ]]; then echo "Usage: swaylock [options]"; exit 0; fi; exit 0'
make_fake_bin "$T2/bin" hyprlock 'exit 0'
make_fake_bin "$T2/bin" gtklock 'if [[ "${1:-}" == "--help" ]]; then echo "Usage: gtklock [options]"; exit 0; fi; exit 0'

out=$(env -i PATH="$T2/bin:$COREBIN" HOME="$T2/home" XDG_CONFIG_HOME="$T2/home/.config" \
    XDG_RUNTIME_DIR="$T2/run" LUME_LOCKER="$T2/bin/custom-locker" "$SCRIPT" --check)
assert_eq "priority: LUME_LOCKER path overrides lume-lock" "$out" "$T2/bin/custom-locker"

out=$(env -i PATH="$T2/bin:$COREBIN" HOME="$T2/home" XDG_CONFIG_HOME="$T2/home/.config" \
    XDG_RUNTIME_DIR="$T2/run" LUME_LOCKER="gtklock" "$SCRIPT" --check)
assert_eq "priority: LUME_LOCKER command name in PATH overrides lume-lock" "$out" "$T2/bin/gtklock"

# Non-executable LUME_LOCKER falls back cleanly to lume-lock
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
assert_contains "priority: missing locker error mentions swaylock" "$err_out" "swaylock"

rc=0
run_isolated "$T2/bin" "$T2/home" "$T2/run" "" --now >/dev/null 2>&1 || rc=$?
if (( rc != 0 )); then
    pass "priority: --now exits non-zero when no locker installed"
else
    fail "priority: --now should fail when no locker installed"
fi

# ---------------------------------------------------------------------------
# 3. swaylock vanilla vs swaylock-effects & gtklock flag probing
# ---------------------------------------------------------------------------
T3="$SANDBOX/t3"
mkdir -p "$T3/bin-vanilla" "$T3/bin-effects" "$T3/bin-gtk-bg" "$T3/bin-gtk-plain" "$T3/home/.config/lumeos" "$T3/run"
printf 'fake-img' > "$T3/home/wall.png"
printf '%s\n' "$T3/home/wall.png" > "$T3/home/.config/lumeos/wallpaper"

make_fake_bin "$T3/bin-vanilla" swaylock 'if [[ "${1:-}" == "--help" ]]; then printf "  -c, --color\n  -i, --image\n"; exit 0; fi; exit 0'
make_fake_bin "$T3/bin-effects" swaylock 'if [[ "${1:-}" == "--help" ]]; then printf "  --effect-blur\n  --clock\n  --fade-in\n"; exit 0; fi; exit 0'
make_fake_bin "$T3/bin-gtk-bg" gtklock 'if [[ "${1:-}" == "--help" ]]; then printf "  -b, --background\n"; exit 0; fi; exit 0'
make_fake_bin "$T3/bin-gtk-plain" gtklock 'if [[ "${1:-}" == "--help" ]]; then printf "  -d, --daemonize\n"; exit 0; fi; exit 0'

out=$(run_isolated "$T3/bin-vanilla" "$T3/home" "$T3/run" "" --dry-run)
assert_contains "swaylock vanilla includes base color" "$out" "-c 0f141e"
assert_contains "swaylock vanilla includes wallpaper" "$out" "-i $T3/home/wall.png -s fill"
assert_not_contains "swaylock vanilla omits --effect-blur" "$out" "--effect-blur"
assert_not_contains "swaylock vanilla omits --clock" "$out" "--clock"
assert_not_contains "swaylock vanilla omits --fade-in" "$out" "--fade-in"

out=$(run_isolated "$T3/bin-effects" "$T3/home" "$T3/run" "" --dry-run)
assert_contains "swaylock-effects adds --effect-blur" "$out" "--effect-blur 7x5"
assert_contains "swaylock-effects adds --clock" "$out" "--clock"
assert_contains "swaylock-effects adds --fade-in" "$out" "--fade-in 0.2"

out=$(run_isolated "$T3/bin-gtk-bg" "$T3/home" "$T3/run" "" --dry-run)
assert_contains "gtklock with --background passes wallpaper" "$out" "--background $T3/home/wall.png"

out=$(run_isolated "$T3/bin-gtk-plain" "$T3/home" "$T3/run" "" --dry-run)
assert_not_contains "gtklock without --background omits --background" "$out" "--background"

# ---------------------------------------------------------------------------
# 4. Wallpaper resolution order: user -> /usr/local/share -> /usr/share -> solid dark
# ---------------------------------------------------------------------------
T4="$SANDBOX/t4"
mkdir -p "$T4/bin" "$T4/home/.config/lumeos" "$T4/home/Pictures" "$T4/run" "$T4/sys-local" "$T4/sys-usr"
make_fake_bin "$T4/bin" swaylock 'if [[ "${1:-}" == "--help" ]]; then echo "vanilla"; exit 0; fi; exit 0'

printf 'user-img' > "$T4/home/Pictures/my-wall.jpg"
printf 'local-img' > "$T4/sys-local/wallpaper.jpg"
printf 'usr-img' > "$T4/sys-usr/wallpaper.png"
SYS_DIRS="$T4/sys-local:$T4/sys-usr"

# 4a. User wallpaper (with comment line + tilde expansion) wins
cat > "$T4/home/.config/lumeos/wallpaper" <<'EOF'
# comment line should be ignored
  ~/Pictures/my-wall.jpg
EOF
out=$(run_isolated "$T4/bin" "$T4/home" "$T4/run" "$SYS_DIRS" --dry-run)
assert_contains "wallpaper: user wallpaper (~ expanded) wins" "$out" "-i $T4/home/Pictures/my-wall.jpg -s fill"

# 4b. Missing user wallpaper target falls back to first system dir (/usr/local/share/lumeos)
printf '%s\n' "$T4/home/Pictures/deleted.jpg" > "$T4/home/.config/lumeos/wallpaper"
out=$(run_isolated "$T4/bin" "$T4/home" "$T4/run" "$SYS_DIRS" --dry-run)
assert_contains "wallpaper: falls back to /usr/local/share/lumeos/wallpaper.*" "$out" "-i $T4/sys-local/wallpaper.jpg -s fill"

# 4c. Removing first system wallpaper falls back to second system dir (/usr/share/lumeos)
rm -f "$T4/sys-local/wallpaper.jpg"
out=$(run_isolated "$T4/bin" "$T4/home" "$T4/run" "$SYS_DIRS" --dry-run)
assert_contains "wallpaper: falls back to /usr/share/lumeos/wallpaper.*" "$out" "-i $T4/sys-usr/wallpaper.png -s fill"

# 4d. Removing all wallpapers falls back to solid dark #0f141e without -i
rm -f "$T4/sys-usr/wallpaper.png" "$T4/home/.config/lumeos/wallpaper"
out=$(run_isolated "$T4/bin" "$T4/home" "$T4/run" "$SYS_DIRS" --dry-run)
assert_contains "wallpaper: solid dark fallback uses -c 0f141e" "$out" "-c 0f141e"
assert_not_contains "wallpaper: solid dark fallback omits -i" "$out" " -i "

# ---------------------------------------------------------------------------
# 5. Rejects missing / unowned / unsafe XDG_RUNTIME_DIR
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
# 6. Single-instance flock concurrency (--now and --now --detach)
# ---------------------------------------------------------------------------
T6="$SANDBOX/t6"
mkdir -p "$T6/bin" "$T6/home/.config" "$T6/run"
LOCK_LOG="$T6/invocations.log"
STARTED_FILE="$T6/started"
RELEASE_FILE="$T6/release"

make_fake_bin "$T6/bin" lume-lock "
printf 'run pid=%s\n' \"\$\$\" >> \"$LOCK_LOG\"
printf '%s\n' \"\$\$\" > \"$STARTED_FILE\"
i=0
while [[ ! -f \"$RELEASE_FILE\" && \$i -lt 200 ]]; do
    sleep 0.02
    i=\$((i + 1))
done
exit 0
"

run_isolated "$T6/bin" "$T6/home" "$T6/run" "" --now &
p1=$!
_BG_PIDS+=("$p1")

# Wait until the first locker actually started
i=0
while [[ ! -f "$STARTED_FILE" && $i -lt 150 ]]; do
    sleep 0.02
    i=$((i + 1))
done

if [[ -f "$STARTED_FILE" ]]; then
    # Second concurrent invocation must exit 0 immediately without running a duplicate
    rc2=0
    run_isolated "$T6/bin" "$T6/home" "$T6/run" "" --now || rc2=$?
    assert_eq "flock: concurrent second invocation exits 0" "$rc2" "0"

    count=$(awk 'END { print NR }' "$LOCK_LOG")
    assert_eq "flock: concurrent invocation did not launch duplicate locker" "$count" "1"

    # Release first locker and verify lock is freed for subsequent invocation
    : > "$RELEASE_FILE"
    rc1=0
    wait "$p1" || rc1=$?
    assert_eq "flock: first locker exited cleanly" "$rc1" "0"

    rc3=0
    run_isolated "$T6/bin" "$T6/home" "$T6/run" "" --now || rc3=$?
    assert_eq "flock: subsequent invocation after unlock succeeds" "$rc3" "0"

    count=$(awk 'END { print NR }' "$LOCK_LOG")
    assert_eq "flock: subsequent invocation launched after release" "$count" "2"
else
    fail "flock: first fake locker failed to start in time"
fi

# 6b. --now --detach holds flock while detached locker runs and catches immediate crashes
rm -f "$STARTED_FILE" "$RELEASE_FILE" "$LOCK_LOG"
rc_det=0
env -i PATH="$T6/bin:$COREBIN" HOME="$T6/home" XDG_CONFIG_HOME="$T6/home/.config" \
    XDG_RUNTIME_DIR="$T6/run" LUME_SYSTEM_WALLPAPER_DIRS="" LUME_LOCK_DETACH_WAIT=0.1 \
    "$SCRIPT" --now --detach || rc_det=$?
assert_eq "detach: returns 0 while locker stays alive" "$rc_det" "0"

i=0
while [[ ! -f "$STARTED_FILE" && $i -lt 100 ]]; do
    sleep 0.02
    i=$((i + 1))
done

rc_dup=0
run_isolated "$T6/bin" "$T6/home" "$T6/run" "" --now || rc_dup=$?
assert_eq "detach: concurrent --now exits 0 without duplicate" "$rc_dup" "0"
count=$(awk 'END { print NR }' "$LOCK_LOG")
assert_eq "detach: flock held by detached locker prevents duplicate" "$count" "1"

: > "$RELEASE_FILE"
# Wait for detached locker to exit cleanly
det_pid=$(cat "$STARTED_FILE" 2>/dev/null || true)
if [[ -n "$det_pid" ]]; then
    i=0
    while kill -0 "$det_pid" 2>/dev/null && [[ $i -lt 100 ]]; do
        sleep 0.02
        i=$((i + 1))
    done
fi

# Immediate crash propagation under --now --detach
make_fake_bin "$T6/bin" lume-lock 'exit 42'
rc_crash=0
env -i PATH="$T6/bin:$COREBIN" HOME="$T6/home" XDG_CONFIG_HOME="$T6/home/.config" \
    XDG_RUNTIME_DIR="$T6/run" LUME_SYSTEM_WALLPAPER_DIRS="" LUME_LOCK_DETACH_WAIT=0.1 \
    "$SCRIPT" --now --detach || rc_crash=$?
assert_eq "detach: immediate locker crash propagates exit code" "$rc_crash" "42"

# ---------------------------------------------------------------------------
# 7. --listen mode (swayidle wrapper + gdbus fallback)
# ---------------------------------------------------------------------------
T7="$SANDBOX/t7"
mkdir -p "$T7/bin-swayidle" "$T7/bin-gdbus" "$T7/bin-none" "$T7/home/.config" "$T7/run"

SWAYIDLE_LOG="$T7/swayidle-args.log"
make_fake_bin "$T7/bin-swayidle" lume-lock 'exit 0'
make_fake_bin "$T7/bin-swayidle" swayidle "printf '%s\n' \"\$@\" > \"$SWAYIDLE_LOG\""

out=$(run_isolated "$T7/bin-swayidle" "$T7/home" "$T7/run" "" --listen --dry-run)
assert_contains "listen dry-run selects swayidle -w" "$out" "$T7/bin-swayidle/swayidle -w"
assert_contains "listen dry-run wires lock handler" "$out" " lock "
assert_contains "listen dry-run wires before-sleep handler" "$out" " before-sleep "

run_isolated "$T7/bin-swayidle" "$T7/home" "$T7/run" "" --listen
swayidle_args=$(cat "$SWAYIDLE_LOG")
assert_contains "listen execs swayidle with -w" "$swayidle_args" "-w"
assert_contains "listen execs swayidle with lock callback" "$swayidle_args" "--now --detach"

# gdbus fallback: emits Lock for other session (ignored), our session (triggers), PrepareForSleep(true) (triggers)
GDBUS_LOCK_LOG="$T7/gdbus-locks.log"
make_fake_bin "$T7/bin-gdbus" lume-lock "printf 'locked\n' >> \"$GDBUS_LOCK_LOG\"; exit 0"
make_fake_bin "$T7/bin-gdbus" gdbus '
if [[ "${1:-}" == "call" ]]; then
    printf "(objectpath '\''/org/freedesktop/login1/session/_42'\'',)\n"
    exit 0
fi
if [[ "${1:-}" == "monitor" ]]; then
    printf "/org/freedesktop/login1/session/_99: org.freedesktop.login1.Session.Lock ()\n"
    printf "/org/freedesktop/login1/session/_42: org.freedesktop.login1.Session.Lock ()\n"
    printf "/org/freedesktop/login1: org.freedesktop.login1.Manager.PrepareForSleep (false,)\n"
    printf "/org/freedesktop/login1: org.freedesktop.login1.Manager.PrepareForSleep (true,)\n"
    exit 0
fi
exit 1
'

env -i PATH="$T7/bin-gdbus:$COREBIN" HOME="$T7/home" XDG_CONFIG_HOME="$T7/home/.config" \
    XDG_RUNTIME_DIR="$T7/run" LUME_SYSTEM_WALLPAPER_DIRS="" LUME_LOCK_DETACH_WAIT=0.05 \
    "$SCRIPT" --listen

gdbus_count=$(awk 'END { print NR }' "$GDBUS_LOCK_LOG" 2>/dev/null || echo 0)
assert_eq "listen gdbus fallback triggers on own Lock and PrepareForSleep(true) only" "$gdbus_count" "2"

# Single-instance --listen guard prevents duplicate listeners
LISTEN_STARTED="$T7/listen-started"
LISTEN_RELEASE="$T7/listen-release"
LISTEN_COUNT_LOG="$T7/listen-count.log"
make_fake_bin "$T7/bin-swayidle" swayidle "
printf 'listen\n' >> \"$LISTEN_COUNT_LOG\"
printf '%s\n' \"\$\$\" > \"$LISTEN_STARTED\"
i=0
while [[ ! -f \"$LISTEN_RELEASE\" && \$i -lt 200 ]]; do
    sleep 0.02
    i=\$((i + 1))
done
exit 0
"
run_isolated "$T7/bin-swayidle" "$T7/home" "$T7/run" "" --listen &
lp1=$!
_BG_PIDS+=("$lp1")
i=0
while [[ ! -f "$LISTEN_STARTED" && $i -lt 150 ]]; do
    sleep 0.02
    i=$((i + 1))
done
if [[ -f "$LISTEN_STARTED" ]]; then
    rc_l2=0
    run_isolated "$T7/bin-swayidle" "$T7/home" "$T7/run" "" --listen 2>/dev/null || rc_l2=$?
    assert_eq "listen: concurrent second listener exits 0 cleanly" "$rc_l2" "0"
    lcount=$(awk 'END { print NR }' "$LISTEN_COUNT_LOG")
    assert_eq "listen: concurrent second listener does not spawn duplicate swayidle" "$lcount" "1"
    : > "$LISTEN_RELEASE"
    wait "$lp1" 2>/dev/null || true
else
    fail "listen: first fake swayidle failed to start"
fi

# Neither swayidle nor gdbus -> fails cleanly
rc_none=0
run_isolated "$T7/bin-none" "$T7/home" "$T7/run" "" --listen >/dev/null 2>&1 || rc_none=$?
if (( rc_none != 0 )); then
    pass "listen exits non-zero when neither swayidle nor gdbus is available"
else
    fail "listen should fail when neither swayidle nor gdbus is available"
fi

printf '\nSummary: %d passed, %d failed\n' "$PASS" "$FAIL"
(( FAIL == 0 ))
