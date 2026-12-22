#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Cargo starts through this what `cargo test`, `cargo bench` and `cargo run` built
# (.cargo/config.toml). The same file is in LumeOS and in lume-comp.
#
# A test gets no session: it would inherit that of whoever runs it, where lume-comp, the buses
# and the user's systemd are the real ones. If it cannot be kept from it, it does not run.
# `cargo run` is left as it was. A test that is for a real session runs in a VM that has one to
# spare, with LUME_TEST_SESSION=1.
#
# A test binary has LUME_TEST_LIMIT_SECS to end, 20 minutes if not set and any time if 0. Past them it
# is killed with all it started in its process group, and fails with 124.
#
# The network is left open, as there are tests that talk to themselves over 127.0.0.1. Cargo does
# not read .cargo/config.toml, and so does not come through here, when it is called from outside
# the repository with --manifest-path.

fail() {
    echo "cargo-runner: $1; the test was not run, as it would have had your session" >&2
    exit 1
}

# Whether `cargo run` started $1: only then is it <profile>/<name> or <profile>/examples/<name>,
# without a hash in the name and with what it was made of beside it, in <name>.d. Anything else is
# taken for a test.
is_run() {
    hash='[0-9a-f][0-9a-f][0-9a-f][0-9a-f]'
    case $1 in
    */deps/* | */out/* | *-$hash$hash$hash$hash) return 1 ;;
    esac
    [ -f "$1.d" ]
}
if is_run "$1"; then exec "$@"; fi

if [ -n "${LUME_TEST_SESSION:-}" ]; then
    systemd-detect-virt --quiet --vm || fail "LUME_TEST_SESSION is for a VM, and this is none"
    echo "cargo-runner: LUME_TEST_SESSION is set, the test has the session of this VM" >&2
    exec "$@"
fi

limit=${LUME_TEST_LIMIT_SECS:-1200}
case $limit in
*[!0-9]*)
    echo "cargo-runner: LUME_TEST_LIMIT_SECS is '$limit', not a number of seconds; the test was not run" >&2
    exit 1
    ;;
esac

unset WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY HYPRLAND_INSTANCE_SIGNATURE AT_SPI_BUS_ADDRESS \
    LUME_COMP_SOCKET LUME_DIVE_SOCK XAUTHORITY SWAYSOCK I3SOCK XDG_SESSION_ID XDG_SEAT XDG_VTNR \
    SSH_AUTH_SOCK SSH_AGENT_PID PULSE_RUNTIME_PATH PULSE_COOKIE PULSE_CLIENTCONFIG PULSE_SINK \
    PULSE_SOURCE PIPEWIRE_RUNTIME_DIR PIPEWIRE_CORE PIPEWIRE_NODE ||
    fail "the environment could not be cleaned"
# Unset, these would be looked for in the default place, that of the whole system included, and
# PulseAudio would even be started; this one leads nowhere.
export PIPEWIRE_REMOTE=/dev/null/no-session-in-tests
export PULSE_SERVER=unix:/dev/null/no-session-in-tests
export LUME_COMP_SOCK=/dev/null/no-session-in-tests
export DBUS_SESSION_BUS_ADDRESS=unix:path=/dev/null/no-session-in-tests
export DBUS_SYSTEM_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS
# Before there is a folder, as a signal may come while it is made. And deaf to others from there on: a
# second Ctrl+C, or the terminal that goes away once cargo has ended, would end the `rm` as well.
own=
clean() {
    trap '' INT TERM HUP
    [ -z "$own" ] || rm -rf -- "$own"
}
trap clean EXIT
# A shell that a signal ends does not go through EXIT by itself, and the test is in a process group of
# its own, that of `timeout`, so it is killed from here. At once, as Ctrl+C is not to wait for a test
# that does not heed it, and before the wait: from then on the number may be of another group. The
# first one finds no group if `timeout` had yet to make it, and the last what it started meanwhile.
pid=
kill_test() {
    trap '' INT TERM HUP
    [ -n "$pid" ] || return
    for whom in "-$pid" "$pid" "-$pid"; do kill -s KILL -- "$whom" 2>/dev/null; done
    wait "$pid" 2>/dev/null
}
trap 'kill_test; exit 130' INT
trap 'kill_test; exit 143' TERM
trap 'kill_test; exit 129' HUP
own=$(mktemp -d -- "${TMPDIR:-/tmp}/lume-test-XXXXXX") || fail "no folder of its own"
[ -n "$own" ] && [ -d "$own" ] || fail "no folder of its own"
# Settings and state too: a test may write there, or remove what it cannot read. By HOME, and not by
# the XDG_* ones, as a test that brings its own HOME expects to find them below it.
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
unset XDG_CONFIG_HOME XDG_STATE_HOME XDG_DATA_HOME XDG_CACHE_HOME || fail "the environment could not be cleaned"
export XDG_RUNTIME_DIR="$own/run" HOME="$own/home"
mkdir -m 700 -- "$XDG_RUNTIME_DIR" "$HOME" || fail "no folder of its own"

# In the background, so that the traps above do not wait for the test. A shell has what it leaves
# there ignore SIGINT and read nothing, which the test is spared.
started=$(date +%s)
exec 3<&0
env --default-signal=INT,QUIT timeout --signal=KILL "$limit" "$@" <&3 3<&- &
pid=$!
wait "$pid" 2>/dev/null
code=$?
pid=
# Past the limit `timeout` kills its whole group, itself included.
if [ "$code" = 137 ] && [ "$limit" -gt 0 ] && [ $(($(date +%s) - started)) -ge "$limit" ]; then
    echo "cargo-runner: $1 did not end in $limit s (LUME_TEST_LIMIT_SECS) and was killed" >&2
    code=124
fi
exit "$code"
