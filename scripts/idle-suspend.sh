#!/usr/bin/env bash
# idle-suspend.sh — suspends ONLY if the current power source is the expected one.
#
# Usage: idle-suspend.sh battery|ac
#
# hypridle has no conditional: a listener hits its timeout and fires the
# command, period. Since the suspend timeout is one per power source,
# lume-settings emits BOTH listeners and leaves the decision here — the one
# not matching the current source simply does nothing, and the other listener
# (the longer one) fires when its turn comes.

set -euo pipefail

want="${1:-}"
case "$want" in
    battery|ac) ;;
    *) echo "usage: $(basename "$0") battery|ac" >&2; exit 2 ;;
esac

# Current source: any adapter (type=Mains) with online=1 means plugged in.
# Peripheral batteries (mouse, keyboard) also expose `online`, hence the
# filter by type — without it a wireless mouse would make the machine look
# plugged into the wall.
current=battery
for d in /sys/class/power_supply/*/; do
    [[ -d "$d" ]] || continue
    [[ "$(cat "$d/type" 2>/dev/null || true)" == "Mains" ]] || continue
    if [[ "$(cat "$d/online" 2>/dev/null || true)" == "1" ]]; then
        current=ac
        break
    fi
done

[[ "$current" == "$want" ]] || exit 0

if ! command -v systemctl >/dev/null 2>&1; then
    echo "idle-suspend.sh: systemctl not found" >&2
    exit 1
fi

exec systemctl suspend
