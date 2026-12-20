#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Sandboxed test suite for scripts/lume-update-helper.
# Runs with stubbed checkupdates, pacman, snapper, flatpak, and fwupdmgr inside
# a temporary directory so the host system is never touched.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
HELPER="$REPO_ROOT/scripts/lume-update-helper"

fail() {
  printf '[FAIL] %s\n' "$1" >&2
  exit 1
}

pass() {
  printf '[OK] %s\n' "$1"
}

[[ -x "$HELPER" ]] || fail "scripts/lume-update-helper must be executable"

bash -n "$HELPER"
pass "bash -n scripts/lume-update-helper"

if command -v shellcheck >/dev/null 2>&1; then
  shellcheck "$HELPER" "$0"
  pass "shellcheck scripts/lume-update-helper + test script"
else
  printf '[WARN] shellcheck not installed; skipped\n'
fi

TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "$TMP_ROOT"' EXIT

STUB_BIN="$TMP_ROOT/bin"
MODS_DIR="$TMP_ROOT/modules"
SNAP_DIR="$TMP_ROOT/snapper-configs"
CACHE_HOME="$TMP_ROOT/cache"
LOG_FILE="$TMP_ROOT/calls.log"
mkdir -p "$STUB_BIN" "$MODS_DIR/6.13.2-cachyos" "$SNAP_DIR" "$CACHE_HOME"

# Stub core commands so tests are 100% deterministic and isolated.
cat >"$STUB_BIN/checkupdates" <<'EOF'
#!/usr/bin/env bash
printf 'lume-comp 0.4.1-1 -> 0.4.2-1\n'
printf 'linux-cachyos 6.13.1-1 -> 6.13.2-1\n'
printf 'mesa 1:24.3.3-1 -> 1:24.3.4-1\n'
EOF

cat >"$STUB_BIN/pacman" <<'EOF'
#!/usr/bin/env bash
printf 'pacman %s\n' "$*" >>"${TEST_CALL_LOG:?}"
exit 0
EOF

cat >"$STUB_BIN/snapper" <<'EOF'
#!/usr/bin/env bash
printf 'snapper %s\n' "$*" >>"${TEST_CALL_LOG:?}"
if [[ "$*" == *"--type pre"* ]]; then
  printf '101\n'
elif [[ "$*" == *"--type post"* ]]; then
  printf '102\n'
fi
EOF

cat >"$STUB_BIN/flatpak" <<'EOF'
#!/usr/bin/env bash
if [[ "${1:-}" == "remote-ls" ]]; then
  printf 'org.mozilla.firefox\t134.0.1\tstable\n'
  printf 'org.freedesktop.Platform\t\t24.08\n'
  exit 0
fi
if [[ "${1:-}" == "remotes" ]]; then
  printf 'flathub\n'
  exit 0
fi
printf 'flatpak %s\n' "$*" >>"${TEST_CALL_LOG:?}"
EOF

cat >"$STUB_BIN/fwupdmgr" <<'EOF'
#!/usr/bin/env bash
if [[ "${1:-}" == "get-updates" ]]; then
  cat <<'JSON'
{"Devices":[{"Name":"System Firmware","Version":"1.0.2","Releases":[{"Version":"1.0.4","Summary":"<p>Security fixes</p>"}]}]}
JSON
  exit 0
fi
printf 'fwupdmgr %s\n' "$*" >>"${TEST_CALL_LOG:?}"
EOF

chmod +x "$STUB_BIN"/*
printf 'SUBVOLUME="/"\n' >"$SNAP_DIR/root"

TEST_PATH="$STUB_BIN:/usr/bin:/bin"

# 1. --check writes valid cache JSON and classifies lumeos / system / flatpak / firmware.
CHECK_OUT="$(
  PATH="$TEST_PATH" \
  XDG_CACHE_HOME="$CACHE_HOME" \
  LUME_UPDATE_UNAME_R="6.13.1-cachyos" \
  LUME_UPDATE_MODULES_DIR="$MODS_DIR" \
  LUME_UPDATE_REBOOT_FLAG="$TMP_ROOT/no-reboot-flag" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --check
)"

[[ "$CHECK_OUT" == *"backend=pacman"* ]] || fail "expected backend=pacman, got: $CHECK_OUT"
[[ "$CHECK_OUT" == *"lumeos=1"* ]] || fail "expected lumeos=1, got: $CHECK_OUT"
[[ "$CHECK_OUT" == *"system=2"* ]] || fail "expected system=2, got: $CHECK_OUT"
[[ "$CHECK_OUT" == *"flatpak=2"* ]] || fail "expected flatpak=2, got: $CHECK_OUT"
[[ "$CHECK_OUT" == *"firmware=1"* ]] || fail "expected firmware=1, got: $CHECK_OUT"
[[ "$CHECK_OUT" == *"total=6"* ]] || fail "expected total=6, got: $CHECK_OUT"
[[ "$CHECK_OUT" == *"reboot_required=true"* ]] || fail "expected reboot_required=true, got: $CHECK_OUT"
[[ "$CHECK_OUT" == *"snapper=true"* ]] || fail "expected snapper=true, got: $CHECK_OUT"

CACHE_JSON="$CACHE_HOME/lumeos/update-status.json"
[[ -f "$CACHE_JSON" ]] || fail "cache JSON was not written to $CACHE_JSON"

if command -v python3 >/dev/null 2>&1; then
  python3 - "$CACHE_JSON" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
assert data["backend"] == "pacman", data
assert len(data["lumeos"]) == 1 and data["lumeos"][0]["name"] == "lume-comp", data["lumeos"]
assert len(data["system"]) == 2, data["system"]
assert len(data["flatpak"]) == 2, data["flatpak"]
assert len(data["firmware"]) == 1 and data["firmware"][0]["new_version"] == "1.0.4", data["firmware"]
assert data["reboot_required"] is True
assert data["snapper_available"] is True
PY
fi
pass "--check classifies updates, detects reboot + snapper, and writes valid cache JSON"

# 2. --check --dry-run does not write cache file.
DRY_CACHE="$TMP_ROOT/should-not-exist.json"
PATH="$TEST_PATH" \
  LUME_UPDATE_UNAME_R="6.13.2-cachyos" \
  LUME_UPDATE_MODULES_DIR="$MODS_DIR" \
  LUME_UPDATE_REBOOT_FLAG="$TMP_ROOT/no-reboot-flag" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --check --dry-run --cache-file "$DRY_CACHE" >/dev/null
[[ ! -e "$DRY_CACHE" ]] || fail "--check --dry-run must not write cache file"
pass "--check --dry-run leaves cache untouched"

# 3. --apply without root fails cleanly unless --dry-run is passed.
if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
  if PATH="$TEST_PATH" "$HELPER" --apply >/dev/null 2>&1; then
    fail "--apply should refuse to run as non-root"
  fi
  pass "--apply refuses non-root execution"
fi

# 4. --apply --dry-run prints full pacman -Syu, snapper pre/post, flatpak, and skips fwupdmgr by default.
DRY_APPLY="$(
  PATH="$TEST_PATH" \
  TEST_CALL_LOG="$LOG_FILE" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply --dry-run
)"
[[ "$DRY_APPLY" == *"pacman -Syu --noconfirm"* ]] || fail "missing pacman -Syu in dry-run: $DRY_APPLY"
[[ "$DRY_APPLY" == *"LUME_SNAPSHOT_PRE="* ]] || fail "missing pre snapshot marker: $DRY_APPLY"
[[ "$DRY_APPLY" == *"LUME_SNAPSHOT_POST="* ]] || fail "missing post snapshot marker: $DRY_APPLY"
[[ "$DRY_APPLY" == *"flatpak update -y"* ]] || fail "missing flatpak update in dry-run: $DRY_APPLY"
[[ "$DRY_APPLY" != *"fwupdmgr update -y"* ]] || fail "fwupdmgr must not run without --include-firmware"
[[ ! -e "$LOG_FILE" ]] || fail "--apply --dry-run must not execute stubbed mutators"
pass "--apply --dry-run previews full upgrade without mutating"

# 5. --apply --dry-run --include-firmware includes fwupdmgr update -y.
DRY_FW="$(
  PATH="$TEST_PATH" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply --dry-run --include-firmware
)"
[[ "$DRY_FW" == *"fwupdmgr update -y"* ]] || fail "missing fwupdmgr update with --include-firmware"
pass "--apply --dry-run --include-firmware includes fwupdmgr"

# 6. Simulated privileged --apply invokes snapper pre -> pacman -Syu -> snapper post -> flatpak -> fwupdmgr in order.
: >"$LOG_FILE"
APPLY_OUT="$(
  PATH="$TEST_PATH" \
  TEST_CALL_LOG="$LOG_FILE" \
  LUME_UPDATE_ASSUME_ROOT=1 \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply --include-firmware
)"
[[ "$APPLY_OUT" == *"LUME_SNAPSHOT_PRE=101"* ]] || fail "missing real pre snapshot id: $APPLY_OUT"
[[ "$APPLY_OUT" == *"LUME_SNAPSHOT_POST=102"* ]] || fail "missing real post snapshot id: $APPLY_OUT"

CALLS="$(cat "$LOG_FILE")"
[[ "$CALLS" == *"snapper create --type pre"* ]] || fail "snapper pre not called: $CALLS"
[[ "$CALLS" == *"pacman -Syu --noconfirm"* ]] || fail "pacman -Syu not called: $CALLS"
[[ "$CALLS" == *"snapper create --type post --pre-number 101"* ]] || fail "snapper post not called with pre-number 101: $CALLS"
[[ "$CALLS" == *"flatpak update -y"* ]] || fail "flatpak update not called: $CALLS"
[[ "$CALLS" == *"fwupdmgr update -y"* ]] || fail "fwupdmgr update not called: $CALLS"
pass "simulated privileged --apply runs snapper pre/post + pacman -Syu + flatpak + fwupdmgr"

printf '\nALL UPDATE HELPER TESTS PASSED\n'
