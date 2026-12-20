#!/usr/bin/env bash
# bench/vm-guard.sh <pre|post> <script-label>
# Single shared pre/post health guard for lumeos-dev (used by bancada/vm.sh and bench/*).
#
# Checks before/after every VM run (never deletes another front's files in /tmp):
#   1. /tmp has at least MIN_TMP_MB (default 800 MB) free; if not, prints top /tmp consumers and fails in `pre`.
#   2. ~/.local/bin/lume-comp is an ELF binary matching ~/.local/bin/lume-comp.antes.
#   2b. If ~/.local/bin/lume-bar carries the `bench-wrapper` marker, restore it from
#       ~/.local/share/lume-bancada/bench-backup/lume-bar.bak (only if that backup is ELF).
#   3. ~/.config/lumeos/motion.json is valid JSON matching the reference in ~/.local/share/lume-bancada/ref/.
#   4. ~/.local/state/cosmic-comp/outputs.ron is valid and matches the reference in ~/.local/share/lume-bancada/ref/.
#   5. No leftover /tmp/t-*/motion.antes or /tmp/t-*/outputs.antes remain.
#   6. Graphical session (getty@tty1, lume-comp, lume-bar) is alive.
#
# On mismatch, restores originals safely (copy + cmp -s + mv -f) and reports what was fixed
# (and on `post`, names the script that left the VM dirty).
#
# Set LUME_VM_GUARD_LOCAL=1 (and HOME/TMP_DIR/SKIP_SESSION=1) to run locally in unit tests.
set -euo pipefail

PHASE="${1:-pre}"
LABEL="${2:-unknown}"
MIN_TMP_MB="${LUME_VM_MIN_TMP_MB:-800}"

run_remote_guard() {
  local phase="$1" label="$2" min_mb="$3"
  local tmp_root="${LUME_GUARD_TMP_DIR:-/tmp}"
  local skip_session="${LUME_GUARD_SKIP_SESSION:-0}"

  local ref_dir="$HOME/.local/share/lume-bancada/ref"
  local bin_comp="$HOME/.local/bin/lume-comp"
  local bin_orig="$HOME/.local/bin/lume-comp.antes"
  local bin_bar="$HOME/.local/bin/lume-bar"
  local bar_bak="$HOME/.local/share/lume-bancada/bench-backup/lume-bar.bak"
  local motion="$HOME/.config/lumeos/motion.json"
  local outputs="$HOME/.local/state/cosmic-comp/outputs.ron"
  local test_motion='{"enabled":true,"global_speed":1.0,"open":{"style":"popin 92%","dur_ms":250,"pts":[0.29,0.92,0.61,1.08]},"spring":{"settle_ms":220.0,"bounce_pct":0.5},"genie":{"style":"genie","duration_ms":310,"curve":0.95,"grid":16}}'

  mkdir -p "$ref_dir"

  is_json() {
    [ -s "$1" ] && python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$1" 2>/dev/null
  }
  is_ron() {
    [ -s "$1" ] && /usr/bin/grep -q 'mode: ' "$1" 2>/dev/null
  }
  is_test_motion() {
    [ -f "$1" ] && [ "$(cat "$1" 2>/dev/null)" = "$test_motion" ]
  }
  is_elf() {
    [ -s "$1" ] && [ "$(head -c4 "$1" 2>/dev/null | od -An -tx1 | tr -d ' \n')" = "7f454c46" ]
  }
  has_bench_wrapper() {
    [ -f "$1" ] && ! is_elf "$1" && head -c 512 "$1" 2>/dev/null | /usr/bin/grep -q 'bench-wrapper'
  }
  safe_copy() {
    local src="$1" dst="$2"
    mkdir -p "$(dirname "$dst")"
    cp "$src" "$dst.guard.tmp" && cmp -s "$src" "$dst.guard.tmp" && mv -f "$dst.guard.tmp" "$dst" || {
      rm -f "$dst.guard.tmp"
      return 1
    }
  }

  local -a fixed=()
  local need_restart=0
  local fatal=0

  # 1. Check /tmp free space (never delete other fronts' files; report biggest consumers).
  local avail_mb
  avail_mb="$(df -m --output=avail "$tmp_root" | tail -1 | tr -d ' ')"
  if [ -z "$avail_mb" ] || [ "$avail_mb" -lt "$min_mb" ]; then
    echo "vm-guard [$phase] ($label): /tmp has only ${avail_mb:-0} MB free (minimum ${min_mb} MB). Top consumers in $tmp_root:" >&2
    du -sm "$tmp_root"/* 2>/dev/null | sort -rn | head -n 10 >&2 || true
    if [ "$phase" = "pre" ]; then
      echo "vm-guard [pre] ($label): REFUSING to run until /tmp has at least ${min_mb} MB free." >&2
      return 8
    fi
    fixed+=("/tmp low space (${avail_mb:-0} MB < ${min_mb} MB)")
  fi

  # Seed canonical references once if missing, picking only verified non-test originals.
  if ! is_json "$ref_dir/motion.json" || is_test_motion "$ref_dir/motion.json"; then
    for cand in \
      "$motion" \
      "$HOME/.local/share/lume-bancada/motion.json" \
      "$HOME/.cache/f3-antes/motion.json" \
      "$HOME/.cache/f9-antes/motion.json"; do
      if is_json "$cand" && ! is_test_motion "$cand"; then
        safe_copy "$cand" "$ref_dir/motion.json" && break || true
      fi
    done
  fi
  if ! is_ron "$ref_dir/outputs.ron"; then
    for cand in \
      "$outputs" \
      "$HOME/.local/share/lume-bancada/outputs.ron" \
      "$HOME/.cache/f3-antes/outputs.ron" \
      "$HOME/.cache/f9-antes/outputs.ron"; do
      if is_ron "$cand"; then
        safe_copy "$cand" "$ref_dir/outputs.ron" && break || true
      fi
    done
  fi

  # 2. Check ~/.local/bin/lume-comp is ELF and matches lume-comp.antes.
  if [ -e "$bin_orig" ]; then
    if ! is_elf "$bin_comp" || ! cmp -s "$bin_comp" "$bin_orig"; then
      if is_elf "$bin_orig" && safe_copy "$bin_orig" "$bin_comp"; then
        chmod +x "$bin_comp"
        fixed+=("lume-comp restored from lume-comp.antes")
        need_restart=1
      else
        echo "vm-guard [$phase] ($label): ERROR — cannot restore lume-comp from $bin_orig" >&2
        fatal=1
      fi
    fi
  elif ! is_elf "$bin_comp"; then
    echo "vm-guard [$phase] ($label): ERROR — lume-comp is not ELF and lume-comp.antes is missing" >&2
    fatal=1
  fi

  # 2b. Check ~/.local/bin/lume-bar: if left as a bench-wrapper (e.g. after reboot
  #     wiped /tmp/lume-bench-cache/*), restore from bench-backup/lume-bar.bak (ELF only).
  if has_bench_wrapper "$bin_bar"; then
    if is_elf "$bar_bak" && safe_copy "$bar_bak" "$bin_bar"; then
      chmod +x "$bin_bar"
      fixed+=("lume-bar restored from bench-backup")
      need_restart=1
    else
      echo "vm-guard [$phase] ($label): ERROR — lume-bar is a bench-wrapper and $bar_bak is missing or not ELF" >&2
      fatal=1
    fi
  fi

  # 3. Check motion.json is valid JSON and matches canonical reference.
  if is_json "$ref_dir/motion.json"; then
    if ! is_json "$motion" || ! cmp -s "$motion" "$ref_dir/motion.json"; then
      if safe_copy "$ref_dir/motion.json" "$motion"; then
        fixed+=("motion.json restored from reference")
      else
        echo "vm-guard [$phase] ($label): ERROR — failed to restore motion.json" >&2
        fatal=1
      fi
    fi
  elif ! is_json "$motion"; then
    echo "vm-guard [$phase] ($label): ERROR — motion.json invalid and no reference available" >&2
    fatal=1
  fi

  # 4. Check outputs.ron is valid and matches canonical reference (when reference exists).
  if is_ron "$ref_dir/outputs.ron"; then
    if ! is_ron "$outputs" || ! cmp -s "$outputs" "$ref_dir/outputs.ron"; then
      if safe_copy "$ref_dir/outputs.ron" "$outputs"; then
        fixed+=("outputs.ron restored from reference")
      else
        echo "vm-guard [$phase] ($label): ERROR — failed to restore outputs.ron" >&2
        fatal=1
      fi
    fi
  fi

  # 5. Check for leftover /tmp/t-*/motion.antes or /tmp/t-*/outputs.antes.
  local -a leftovers=()
  local f
  for f in "$tmp_root"/t-*/motion.antes "$tmp_root"/t-*/outputs.antes; do
    [ -e "$f" ] && leftovers+=("$f")
  done
  if [ "${#leftovers[@]}" -gt 0 ]; then
    rm -f "${leftovers[@]}"
    fixed+=("removed leftover ${leftovers[*]}")
  fi

  # 6. Check graphical session is alive (skip in unit-test local sandbox).
  if [ "$skip_session" != "1" ]; then
    local session_ok=1
    systemctl is-active --quiet getty@tty1 2>/dev/null || session_ok=0
    pgrep -x lume-comp >/dev/null 2>&1 || session_ok=0
    pgrep -x lume-bar >/dev/null 2>&1 || session_ok=0

    if [ "$need_restart" -eq 1 ] || [ "$session_ok" -eq 0 ]; then
      pkill -x lume-bar >/dev/null 2>&1 || true
      pkill -x lume-comp >/dev/null 2>&1 || true
      sleep 0.6
      sudo -n systemctl reset-failed getty@tty1 >/dev/null 2>&1 || true
      sudo -n systemctl restart getty@tty1 >/dev/null 2>&1 || true
      local alive=0 i
      for i in $(seq 1 40); do
        if pgrep -x lume-comp >/dev/null 2>&1 && pgrep -x lume-bar >/dev/null 2>&1; then
          alive=1
          break
        fi
        sleep 0.4
      done
      if [ "$alive" -eq 1 ]; then
        fixed+=("graphical session restarted")
      else
        echo "vm-guard [$phase] ($label): ERROR — graphical session did not come back alive" >&2
        fatal=1
      fi
    fi
  fi

  if [ "${#fixed[@]}" -gt 0 ]; then
    local joined
    joined="$(IFS='; '; echo "${fixed[*]}")"
    if [ "$phase" = "pre" ]; then
      echo "vm-guard [pre] ($label): VM was dirty before run; fixed: $joined" >&2
    else
      echo "vm-guard [post] ($label): WARNING — '$label' left VM dirty; fixed: $joined" >&2
    fi
  fi

  [ "$fatal" -eq 0 ] || return 8
  return 0
}

if [ "${LUME_VM_GUARD_LOCAL:-0}" = "1" ]; then
  run_remote_guard "$PHASE" "$LABEL" "$MIN_TMP_MB"
  exit $?
fi

SSH_WRAPPER="${LUME_VM_SSH:-$HOME/vms/lumeos-dev/ssh.sh}"
# Stream this script's guard function to the VM over SSH with no temp file required.
bash "$SSH_WRAPPER" "LUME_VM_GUARD_LOCAL=1 LUME_VM_MIN_TMP_MB='$MIN_TMP_MB' bash -s -- '$PHASE' '$LABEL'" < "$0"
