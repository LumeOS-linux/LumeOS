#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Sandboxed test suite for scripts/lume-update-helper, Polkit policy, and
# systemd user units (covers S1-S10 & S16).
# Uses isolated stubs and `unshare -Ur` so the host system is never modified.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
HELPER="$REPO_ROOT/scripts/lume-update-helper"
POLICY="$REPO_ROOT/data/polkit/org.lumeos.update.policy"
SERVICE="$REPO_ROOT/systemd/lume-update-check.service"
TIMER="$REPO_ROOT/systemd/lume-update-check.timer"

fail() {
  printf '[FAIL] %s\n' "$1" >&2
  exit 1
}

pass() {
  printf '[OK] %s\n' "$1"
}

[[ -x "$HELPER" ]] || fail "scripts/lume-update-helper must be executable"
[[ -f "$POLICY" ]] || fail "data/polkit/org.lumeos.update.policy missing"
[[ -f "$SERVICE" ]] || fail "systemd/lume-update-check.service missing"
[[ -f "$TIMER" ]] || fail "systemd/lume-update-check.timer missing"

bash -n "$HELPER"
pass "bash -n scripts/lume-update-helper"

if command -v shellcheck >/dev/null 2>&1; then
  shellcheck "$HELPER" "$0"
  pass "shellcheck scripts/lume-update-helper + test script"
else
  printf '[WARN] shellcheck not installed; skipped\n'
fi

# S2: Validate Polkit policy XML, action id, auth_admin defaults, and fixed exec.path.
if command -v python3 >/dev/null 2>&1; then
  python3 - "$POLICY" <<'PY'
import sys, xml.etree.ElementTree as ET
tree = ET.parse(sys.argv[1])
root = tree.getroot()
actions = root.findall("action")
assert len(actions) == 1, f"expected 1 action, got {len(actions)}"
act = actions[0]
assert act.attrib.get("id") == "org.lumeos.update.apply", act.attrib
defaults = act.find("defaults")
assert defaults is not None
for k in ("allow_any", "allow_inactive", "allow_active"):
    val = (defaults.findtext(k) or "").strip()
    assert val == "auth_admin", f"{k} must be auth_admin, got {val!r}"
ann = {a.attrib.get("key"): (a.text or "").strip() for a in act.findall("annotate")}
assert ann.get("org.freedesktop.policykit.exec.path") == "/usr/lib/lumeos/lume-update-helper", ann
assert ann.get("org.freedesktop.policykit.exec.allow_gui") == "false", ann
PY
  pass "S2: Polkit policy XML valid (org.lumeos.update.apply, auth_admin, fixed /usr/lib/lumeos/lume-update-helper)"
fi

# S10: Validate systemd service has TimeoutStartSec, fixed ExecStart, no network-online.target / ~/.local/bin.
grep -q '^TimeoutStartSec=5min$' "$SERVICE" || fail "S10: missing TimeoutStartSec=5min in $SERVICE"
grep -q '^ExecStart=/usr/lib/lumeos/lume-update-helper --check$' "$SERVICE" || fail "S10: ExecStart must be fixed /usr/lib/lumeos/lume-update-helper --check"
if grep -qE 'network-online\.target|%h/\.local/bin' "$SERVICE"; then
  fail "S10: service must not reference network-online.target or %h/.local/bin"
fi
grep -q '^OnUnitActiveSec=6h$' "$TIMER" || fail "S10: timer missing OnUnitActiveSec=6h"
grep -q '^RandomizedDelaySec=15m$' "$TIMER" || fail "S10: timer missing RandomizedDelaySec=15m"
grep -q '^Persistent=true$' "$TIMER" || fail "S10: timer missing Persistent=true"
pass "S10: systemd user service & timer hardened"

TMP_ROOT="$(mktemp -d)"
trap 'rm -rf "$TMP_ROOT"' EXIT

# S3: Verify real root (EUID == 0 via unshare -Ur) refuses --check, --cache-file, --json, --dry-run, --help, empty args.
if command -v unshare >/dev/null 2>&1 && unshare -Ur true 2>/dev/null; then
  EVIL_FILE="$TMP_ROOT/root-must-not-write"
  for bad_args in \
    "--check" \
    "--check --cache-file $EVIL_FILE" \
    "--apply --cache-file $EVIL_FILE" \
    "--apply --json" \
    "--apply --dry-run" \
    "--help" \
    ""
  do
    rc=0
    # shellcheck disable=SC2086
    unshare -Ur env PATH="$TMP_ROOT/fakebin:/usr/bin:/bin" XDG_CACHE_HOME="$TMP_ROOT" "$HELPER" $bad_args >/dev/null 2>&1 || rc=$?
    [[ "$rc" -eq 2 ]] || fail "S3: root with args '$bad_args' expected rc 2, got $rc"
  done
  [[ ! -e "$EVIL_FILE" ]] || fail "S3: root created arbitrary file $EVIL_FILE"
  pass "S3: root (EUID=0) rejects --check, --cache-file, --json, --dry-run, --help, and empty args with rc 2"
else
  printf '[WARN] unshare -Ur unavailable; S3 root-namespace checks skipped\n'
fi

STUB_BIN="$TMP_ROOT/bin"
MODS_DIR="$TMP_ROOT/modules"
SNAP_DIR="$TMP_ROOT/snapper-configs"
CACHE_HOME="$TMP_ROOT/cache"
LOG_FILE="$TMP_ROOT/calls.log"
mkdir -p "$STUB_BIN" "$MODS_DIR/6.13.2-cachyos" "$SNAP_DIR" "$CACHE_HOME"

cat >"$STUB_BIN/checkupdates" <<'EOF'
#!/usr/bin/env bash
if [[ "${TEST_CHECKUPDATES_FAIL:-0}" == "1" ]]; then
  exit 1
fi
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
  if [[ "${TEST_SNAPPER_PRE_FAIL:-0}" == "1" ]]; then
    exit 1
  fi
  if [[ "${TEST_SNAPPER_PRE_BAD_OUT:-0}" == "1" ]]; then
    printf 'not-a-number\n'
    exit 0
  fi
  printf '101\n'
elif [[ "$*" == *"--type post"* ]]; then
  if [[ "${TEST_SNAPPER_POST_FAIL:-0}" == "1" ]]; then
    exit 1
  fi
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

# Only non-root config present -> Snapper must report false (requires root config).
printf 'SUBVOLUME="/home"\n' >"$SNAP_DIR/home"
TEST_PATH="$STUB_BIN:/usr/bin:/bin"

CHECK_NO_ROOT_SNAP="$(
  PATH="$TEST_PATH" \
  XDG_CACHE_HOME="$CACHE_HOME" \
  LUME_UPDATE_UNAME_R="6.13.1-cachyos" \
  LUME_UPDATE_MODULES_DIR="$MODS_DIR" \
  LUME_UPDATE_REBOOT_FLAG="$TMP_ROOT/no-reboot-flag" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --check --dry-run
)"
[[ "$CHECK_NO_ROOT_SNAP" == *"snapper=false"* ]] || fail "S4: snapper without root config must be false: $CHECK_NO_ROOT_SNAP"

printf 'SUBVOLUME="/"\n' >"$SNAP_DIR/root"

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
[[ "$CHECK_OUT" == *"incomplete=false"* ]] || fail "expected incomplete=false, got: $CHECK_OUT"

CACHE_JSON="$CACHE_HOME/lumeos/update-status.json"
[[ -f "$CACHE_JSON" ]] || fail "cache JSON was not written to $CACHE_JSON"
pass "--check classifies updates, detects reboot + root snapper, and writes valid cache JSON"

# 2. S9: Failed checkupdates marks check_incomplete=true and preserves prior cached lumeos/system items.
FAIL_OUT="$(
  PATH="$TEST_PATH" \
  TEST_CHECKUPDATES_FAIL=1 \
  XDG_CACHE_HOME="$CACHE_HOME" \
  LUME_UPDATE_UNAME_R="6.13.2-cachyos" \
  LUME_UPDATE_MODULES_DIR="$MODS_DIR" \
  LUME_UPDATE_REBOOT_FLAG="$TMP_ROOT/no-reboot-flag" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --check
)"
[[ "$FAIL_OUT" == *"incomplete=true"* ]] || fail "S9: expected incomplete=true, got: $FAIL_OUT"
if command -v python3 >/dev/null 2>&1; then
  python3 - "$CACHE_JSON" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
assert data["check_incomplete"] is True, data
assert "system" in data["failed_backends"], data
assert len(data["lumeos"]) == 1 and len(data["system"]) == 2, "must preserve previous system cache on failure"
PY
fi
pass "S9: failed check marks check_incomplete=true and preserves previous cache for failed category"

# 3. --check --dry-run does not write cache file.
DRY_CACHE="$TMP_ROOT/should-not-exist.json"
PATH="$TEST_PATH" \
  LUME_UPDATE_UNAME_R="6.13.2-cachyos" \
  LUME_UPDATE_MODULES_DIR="$MODS_DIR" \
  LUME_UPDATE_REBOOT_FLAG="$TMP_ROOT/no-reboot-flag" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --check --dry-run --cache-file "$DRY_CACHE" >/dev/null
[[ ! -e "$DRY_CACHE" ]] || fail "--check --dry-run must not write cache file"
pass "--check --dry-run leaves cache untouched"

# 4. --apply without root fails cleanly unless --dry-run is passed.
if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
  if PATH="$TEST_PATH" "$HELPER" --apply >/dev/null 2>&1; then
    fail "--apply should refuse to run as non-root"
  fi
  pass "--apply refuses non-root execution"
fi

# 5. --apply --dry-run previews snapper -c root, pacman -Syu, flatpak --system, and skips fwupdmgr.
DRY_APPLY="$(
  PATH="$TEST_PATH" \
  TEST_CALL_LOG="$LOG_FILE" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply --dry-run
)"
[[ "$DRY_APPLY" == *"snapper -c root create --type pre"* ]] || fail "S4: missing snapper -c root pre in dry-run"
[[ "$DRY_APPLY" == *"pacman -Syu --noconfirm"* ]] || fail "missing pacman -Syu in dry-run"
[[ "$DRY_APPLY" == *"flatpak update --system -y"* ]] || fail "S16: missing flatpak update --system -y in dry-run"
[[ "$DRY_APPLY" != *"fwupdmgr update"* ]] || fail "fwupdmgr must not run without --include-firmware"
[[ ! -e "$LOG_FILE" ]] || fail "--apply --dry-run must not execute stubbed mutators"
pass "--apply --dry-run previews full upgrade without mutating"

# 6. S6: --apply --dry-run --include-firmware requires --no-reboot-check.
DRY_FW="$(
  PATH="$TEST_PATH" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply --dry-run --include-firmware
)"
[[ "$DRY_FW" == *"fwupdmgr update -y --no-reboot-check"* ]] || fail "S6: missing --no-reboot-check in fwupdmgr call: $DRY_FW"
pass "S6: --apply --dry-run --include-firmware passes --no-reboot-check"

# 7. S4: Snapper pre-snapshot failure MUST abort with rc 20 and NEVER invoke pacman.
: >"$LOG_FILE"
PRE_FAIL_RC=0
PRE_FAIL_OUT="$(
  PATH="$TEST_PATH" \
  TEST_CALL_LOG="$LOG_FILE" \
  TEST_SNAPPER_PRE_FAIL=1 \
  LUME_UPDATE_ASSUME_ROOT=1 \
  LUME_UPDATE_PACMAN_LOCK="$TMP_ROOT/no.lck" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply 2>&1
)" || PRE_FAIL_RC=$?
[[ "$PRE_FAIL_RC" -eq 20 ]] || fail "S4: expected rc 20 on snapper pre failure, got $PRE_FAIL_RC"
[[ "$PRE_FAIL_OUT" == *"LUME_SNAPSHOT_PRE_FAILED=1"* ]] || fail "S4: missing LUME_SNAPSHOT_PRE_FAILED=1"
if grep -q '^pacman ' "$LOG_FILE"; then
  fail "S4: pacman MUST NOT be called when snapper pre-snapshot fails"
fi
pass "S4: snapper pre failure aborts with rc 20 and never calls pacman"

# 7b. S4: Non-numeric snapper pre output also aborts with rc 20 without calling pacman.
: >"$LOG_FILE"
PRE_BAD_RC=0
PATH="$TEST_PATH" \
  TEST_CALL_LOG="$LOG_FILE" \
  TEST_SNAPPER_PRE_BAD_OUT=1 \
  LUME_UPDATE_ASSUME_ROOT=1 \
  LUME_UPDATE_PACMAN_LOCK="$TMP_ROOT/no.lck" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply >/dev/null 2>&1 || PRE_BAD_RC=$?
[[ "$PRE_BAD_RC" -eq 20 ]] || fail "S4: non-numeric pre snapshot must abort with rc 20, got $PRE_BAD_RC"
if grep -q '^pacman ' "$LOG_FILE"; then
  fail "S4: pacman MUST NOT be called on non-numeric snapper pre output"
fi
pass "S4: non-numeric snapper pre output aborts with rc 20 without calling pacman"

# 8. S5: Snapper post-snapshot failure emits LUME_SNAPSHOT_POST_FAILED=1 without failing upgrade.
: >"$LOG_FILE"
POST_FAIL_OUT="$(
  PATH="$TEST_PATH" \
  TEST_CALL_LOG="$LOG_FILE" \
  TEST_SNAPPER_POST_FAIL=1 \
  LUME_UPDATE_ASSUME_ROOT=1 \
  LUME_UPDATE_PACMAN_LOCK="$TMP_ROOT/no.lck" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply 2>&1
)"
[[ "$POST_FAIL_OUT" == *"LUME_SNAPSHOT_PRE=101"* ]] || fail "S5: missing pre snapshot id"
[[ "$POST_FAIL_OUT" == *"LUME_SNAPSHOT_POST_FAILED=1"* ]] || fail "S5: missing LUME_SNAPSHOT_POST_FAILED=1"
[[ "$POST_FAIL_OUT" == *"LUME_UPDATE_RC=0"* ]] || fail "S5: post failure should not abort upgrade"
pass "S5: snapper post failure emits LUME_SNAPSHOT_POST_FAILED=1 without aborting"

# 9. S8: Stale pacman db.lck aborts cleanly and NEVER deletes db.lck automatically.
: >"$LOG_FILE"
STALE_LOCK="$TMP_ROOT/db.lck"
touch "$STALE_LOCK"
LOCK_RC=0
LOCK_OUT="$(
  PATH="$TEST_PATH" \
  TEST_CALL_LOG="$LOG_FILE" \
  LUME_UPDATE_ASSUME_ROOT=1 \
  LUME_UPDATE_PACMAN_LOCK="$STALE_LOCK" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply 2>&1
)" || LOCK_RC=$?
[[ "$LOCK_RC" -eq 1 ]] || fail "S8: expected rc 1 on stale lock, got $LOCK_RC"
[[ "$LOCK_OUT" == *"LUME_PACMAN_LOCKED=stale"* ]] || fail "S8: expected LUME_PACMAN_LOCKED=stale, got: $LOCK_OUT"
[[ -e "$STALE_LOCK" ]] || fail "S8: helper must NEVER delete db.lck automatically"
if grep -q '^pacman ' "$LOG_FILE"; then
  fail "S8: pacman must not run when db.lck exists"
fi
pass "S8: stale pacman db.lck detected and preserved without auto-deletion"

# 10. Full simulated privileged --apply: snapper -c root pre -> pacman -Syu -> snapper -c root post -> flatpak --system -> fwupdmgr --no-reboot-check.
: >"$LOG_FILE"
APPLY_OUT="$(
  PATH="$TEST_PATH" \
  TEST_CALL_LOG="$LOG_FILE" \
  LUME_UPDATE_ASSUME_ROOT=1 \
  LUME_UPDATE_PACMAN_LOCK="$TMP_ROOT/no.lck" \
  LUME_UPDATE_SNAPPER_CONFIGS="$SNAP_DIR" \
  "$HELPER" --apply --include-firmware
)"
[[ "$APPLY_OUT" == *"LUME_SNAPSHOT_PRE=101"* ]] || fail "missing real pre snapshot id: $APPLY_OUT"
[[ "$APPLY_OUT" == *"LUME_SNAPSHOT_POST=102"* ]] || fail "missing real post snapshot id: $APPLY_OUT"
[[ "$APPLY_OUT" == *"LUME_UPDATE_RC=0"* ]] || fail "missing LUME_UPDATE_RC=0: $APPLY_OUT"

CALLS="$(cat "$LOG_FILE")"
[[ "$CALLS" == *"snapper -c root create --type pre"* ]] || fail "snapper -c root pre not called: $CALLS"
[[ "$CALLS" == *"pacman -Syu --noconfirm"* ]] || fail "pacman -Syu not called: $CALLS"
[[ "$CALLS" == *"snapper -c root create --type post --pre-number 101"* ]] || fail "snapper -c root post not called with pre-number 101: $CALLS"
[[ "$CALLS" == *"flatpak update --system -y"* ]] || fail "S16: flatpak update --system -y not called: $CALLS"
[[ "$CALLS" == *"fwupdmgr update -y --no-reboot-check"* ]] || fail "S6: fwupdmgr update -y --no-reboot-check not called: $CALLS"
pass "simulated privileged --apply runs snapper -c root pre/post + pacman -Syu + flatpak --system + fwupdmgr --no-reboot-check"

printf '\nALL UPDATE HELPER TESTS PASSED\n'
