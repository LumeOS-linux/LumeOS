#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Cargo starts through this what `cargo test`, `cargo bench` and `cargo run` built
# (.cargo/config.toml). The same file is in LumeOS and in lume-comp.
#
# A test gets no session: it would inherit that of whoever runs it, where lume-comp, the buses
# and the user's systemd are the real ones. If it cannot be kept from it, it does not run.
# `cargo run` is left as it was. A test that is for a real session runs in a VM that has one to
# spare, with LUME_TEST_SESSION=1.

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

unset WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY HYPRLAND_INSTANCE_SIGNATURE AT_SPI_BUS_ADDRESS \
    LUME_COMP_SOCKET LUME_DIVE_SOCK || fail "the environment could not be cleaned"
# Unset, these would be looked for in the default place; this one leads nowhere.
export LUME_COMP_SOCK=/dev/null/no-session-in-tests
export DBUS_SESSION_BUS_ADDRESS=unix:path=/dev/null/no-session-in-tests
export DBUS_SYSTEM_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS
runtime=$(mktemp -d "${TMPDIR:-/tmp}/lume-test-run-XXXXXX") || fail "no runtime folder of its own"
[ -d "$runtime" ] || fail "no runtime folder of its own"
export XDG_RUNTIME_DIR="$runtime"
trap 'rm -rf "$runtime"' EXIT
"$@"
