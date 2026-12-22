#!/usr/bin/env bash
# Tests _polkit_supervise of scripts/lume-session-comp with fake agents: the
# session must never be left without a polkit agent. Touches nothing outside a
# temporary directory.
set -euo pipefail

here=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d)
trap 'rm -rf "$t"' EXIT

src=$(sed -n '/^_polkit_supervise() {/,/^}/p' "$here/lume-session-comp")
[[ -n "$src" ]] || { echo "FAIL: _polkit_supervise not found"; exit 1; }

# fake <name> <body>: an executable script in $t.
fake() { printf '#!/usr/bin/env bash\n%s\n' "$2" > "$t/$1"; chmod +x "$t/$1"; }
fake fallback 'echo $$ > "$T/fallback.ran"; exec sleep 30'

# The compositor's socket: the session is alive while it is there.
socket() { python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])' "$1"; }
socket "$t/wl"

pass=0
P=
run() { # run <name> <ticks> [fallback]: the supervisor in the background, its pid in $P
    rm -f "$t/fallback.ran" "$t/ready"
    T=$t WAYLAND_DISPLAY=${W:-$t/wl} "${BASH:-bash}" -c "$src; _polkit_supervise \"\$@\"" _ "$t/$1" "${3-$t/fallback}" "$t/ready" "" "$2" \
        >"$t/$1.log" 2>&1 &
    P=$!
}
until_file() { local i; for (( i = 0; i < ${2:-60}; i++ )); do [[ -s $1 ]] && return 0; sleep 0.1; done; return 1; }
stop() { kill "$1" 2>/dev/null || true; wait "$1" 2>/dev/null || true; pkill -P "$1" 2>/dev/null || true; }
ok() { echo "[OK] $1"; pass=$((pass + 1)); }

# 1. Registers and stays: no fallback.
fake good 'echo $$ > "$T/ready"; exec sleep 30'
run good 30; p=$P
sleep 1.5
[[ ! -e $t/fallback.ran ]] || { echo "FAIL 1: fallback started"; cat "$t/good.log"; exit 1; }
[[ -s $t/ready ]] || { echo "FAIL 1: not ready"; exit 1; }
stop "$p"
ok "a registered agent stays alone"

# 2. Exits before registering: fallback at once.
fake dies 'exit 1'
run dies 30; p=$P
until_file "$t/fallback.ran" 20 || { echo "FAIL 2: no fallback"; cat "$t/dies.log"; exit 1; }
grep -q 'exited before registering' "$t/dies.log" || { echo "FAIL 2: log"; cat "$t/dies.log"; exit 1; }
stop "$p"
ok "an agent that dies at start falls back"

# 3. Never registers: killed after the ticks, fallback.
fake silent 'echo $$ > "$T/silent.pid"; exec sleep 30'
run silent 5; p=$P
until_file "$t/fallback.ran" 30 || { echo "FAIL 3: no fallback"; exit 1; }
grep -q 'did not register in time' "$t/silent.log" || { echo "FAIL 3: log"; cat "$t/silent.log"; exit 1; }
sp=$(cat "$t/silent.pid")
! kill -0 "$sp" 2>/dev/null || { echo "FAIL 3: the silent agent still runs"; exit 1; }
stop "$p"
ok "an agent that never registers is stopped and replaced"

# 4. Registers, then crashes: fallback.
fake crash 'echo $$ > "$T/ready"; sleep 1; exit 3'
run crash 30; p=$P
until_file "$t/fallback.ran" 40 || { echo "FAIL 4: no fallback"; exit 1; }
grep -q 'exited (status 3)' "$t/crash.log" || { echo "FAIL 4: log"; cat "$t/crash.log"; exit 1; }
stop "$p"
ok "an agent that goes away later is replaced"

# 5. The fallback replaces the supervisor itself (exec): same pid.
run dies 30; p=$P
until_file "$t/fallback.ran" 20 || { echo "FAIL 5: no fallback"; exit 1; }
[[ "$(cat "$t/fallback.ran")" == "$p" ]] || { echo "FAIL 5: fallback is not the supervisor's process"; exit 1; }
stop "$p"
ok "the fallback takes the supervisor's place"

# 6. TERM to the supervisor stops the agent and starts nothing.
run good 30; p=$P
until_file "$t/ready" 20
ap=$(cat "$t/ready")
kill -TERM "$p"; wait "$p" 2>/dev/null || true
sleep 0.3
! kill -0 "$ap" 2>/dev/null || { echo "FAIL 6: agent survived"; exit 1; }
[[ ! -e $t/fallback.ran ]] || { echo "FAIL 6: fallback started on TERM"; exit 1; }
ok "ending the session stops the agent without a fallback"

# 7. No fallback installed: status 1 instead of hanging.
run dies 30 ""; p=$P
wait "$p" && { echo "FAIL 7: status 0"; exit 1; } || true
ok "without a fallback it says so"

# 8. Never registers and ignores TERM: killed for good, fallback.
fake stubborn 'trap "" TERM; echo $$ > "$T/stubborn.pid"; while :; do sleep 0.2; done'
run stubborn 5; p=$P
until_file "$t/fallback.ran" 60 || { echo "FAIL 8: no fallback"; cat "$t/stubborn.log"; exit 1; }
sp=$(cat "$t/stubborn.pid")
! kill -0 "$sp" 2>/dev/null || { echo "FAIL 8: the stubborn agent still runs"; exit 1; }
stop "$p"
ok "an agent that ignores TERM is killed and replaced"

# 9. The session ends (the compositor's socket goes, the agent with it): no fallback.
socket "$t/wl2"
fake ending 'echo $$ > "$T/ready"; sleep 0.5; rm -f "$T/wl2"; exit 1'
W=$t/wl2 run ending 30; p=$P
rc=0; wait "$p" || rc=$?
[[ ! -e $t/fallback.ran ]] || { echo "FAIL 9: fallback at logout"; cat "$t/ending.log"; exit 1; }
grep -q 'the session is ending' "$t/ending.log" || { echo "FAIL 9: log"; cat "$t/ending.log"; exit 1; }
(( rc == 0 )) || { echo "FAIL 9: status $rc"; exit 1; }
ok "at logout no fallback starts"

echo "polkit-supervise: $pass passed"
