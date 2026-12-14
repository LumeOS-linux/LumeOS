#!/usr/bin/env bash
# Test lume-greeter without switching display managers (no sudo required).
#
#   test/run.sh             logic test against a mock greetd socket
#   test/run.sh view        launch nested Hyprland window with the greeter (password: test, Ctrl+Q quits)
#   test/run.sh view --info same, with a PAM info message before the password prompt
set -euo pipefail

G="$(cd "$(dirname "$0")/.." && pwd)"
T=$(mktemp -d /tmp/lume-greeter-test.XXXXXX)
mkdir -p "$T/state"
mode=${1:-logic}
shift || true

python3 -I "$G/test/fake-greetd.py" "$T/greetd.sock" "$T/requests.jsonl" --password test "$@" &
FAKE=$!
trap 'kill $FAKE 2>/dev/null || true' EXIT
for _ in $(seq 50); do [[ -S $T/greetd.sock ]] && break; sleep 0.1; done

export GREETD_SOCK="$T/greetd.sock" LUME_GREETER_TEST=1 LUME_GREETER_STATE="$T/state"

case "$mode" in
logic)
    LUME_GREETER_HIDDEN=1 timeout 60 qs -p "$G/qs" -n > "$T/qs.log" 2>&1 &
    QS=$!
    for _ in $(seq 50); do qs ipc -p "$G/qs" call greeter getState >/dev/null 2>&1 && break; sleep 0.2; done
    qs ipc -p "$G/qs" call greeter signIn wrong; sleep 1
    failed=$(qs ipc -p "$G/qs" call greeter getState | python3 -c 'import json,sys; print(json.load(sys.stdin)["failed"])')
    qs ipc -p "$G/qs" call greeter signIn test
    wait $QS || true
    echo "requests sent to greetd:"; sed 's/^/  /' "$T/requests.jsonl"
    ok=1
    [[ $failed == True ]] || { echo "FAIL: wrong password did not set failed state"; ok=0; }
    grep -q '"start_session"' "$T/requests.jsonl" || { echo "FAIL: valid password did not start session"; ok=0; }
    [[ -f $T/state/ok ]] || { echo "FAIL: login ok marker not written"; ok=0; }
    if grep -E 'ERROR|TypeError|ReferenceError' "$T/qs.log" | grep -v 'unexpected greetd response'; then ok=0; fi
    ((ok)) && echo "OK — logs in $T" || { echo "log: $T/qs.log"; exit 1; }
    ;;
view)
    XDG_STATE_HOME="$T" LUME_GREETER_DIR="$G" Hyprland --config "$G/hyprland.lua" > "$T/hyprland.log" 2>&1 || true
    echo "requests sent to greetd:"; sed 's/^/  /' "$T/requests.jsonl" 2>/dev/null || echo "  (none)"
    grep -E 'ERROR|TypeError|ReferenceError' "$T/qs.log" || true
    echo "logs in $T"
    ;;
*) echo "unknown mode: $mode" >&2; exit 2 ;;
esac
