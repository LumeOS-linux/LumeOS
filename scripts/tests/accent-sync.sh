#!/usr/bin/env bash
# lume-accent-sync, in a HOME of its own: the accent chosen, the factory one
# that lume-cosmic-theme prints when there is none, and nothing otherwise.
set -euo pipefail
script="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/lume-accent-sync"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# run <settings.json or -> <what lume-cosmic-theme --accent prints, or - for no such program>
run() {
    rm -rf "$tmp/home" "$tmp/bin"
    mkdir -p "$tmp/home/.config/lumeos" "$tmp/home/.config/Kvantum/KvLibadwaita" "$tmp/bin"
    echo 'highlight.color=#111111' > "$tmp/home/.config/Kvantum/KvLibadwaita/a.kvconfig"
    [[ "$1" == - ]] || printf '%s' "$1" > "$tmp/home/.config/lumeos/settings.json"
    if [[ "$2" != - ]]; then
        printf '#!/bin/sh\n[ "$1" = --accent ] && echo "%s"\n' "$2" > "$tmp/bin/lume-cosmic-theme"
        chmod +x "$tmp/bin/lume-cosmic-theme"
    fi
    env -i HOME="$tmp/home" PATH="$tmp/bin:/usr/bin:/bin" bash "$script" >"$tmp/out" 2>&1
}
is() {
    local css="$tmp/home/.config/gtk-4.0/accent.css" got=none
    [[ -f "$css" ]] && got=$(sed -n 's/.*--accent-bg-color: \(.*\);/\1/p' "$css")
    [[ "$got" == "$1" ]] || { echo "FAIL $2: $got, not $1"; cat "$tmp/out"; exit 1; }
    if [[ "$1" != none ]]; then
        grep -qx "highlight.color=$1" "$tmp/home/.config/Kvantum/KvLibadwaita/a.kvconfig" || { echo "FAIL $2: Kvantum"; exit 1; }
        grep -q "accent_color $1;" "$tmp/home/.config/gtk-3.0/accent.css" || { echo "FAIL $2: GTK 3"; exit 1; }
    fi
    echo "[OK] $2"
}
run '{"accent":"#006ECE"}' '#4DA7F5'; is '#006ece' "a choice wins"
run '{}' '#4DA7F5'; is '#4da7f5' "no key: the factory accent"
run '{"accent":""}' '#4DA7F5'; is '#4da7f5' "an empty key: the factory accent"
run - '#4DA7F5'; is '#4da7f5' "no settings.json: the factory accent"
grep -q accent "$tmp/home/.config/lumeos/settings.json" 2>/dev/null && { echo "FAIL: written in settings.json"; exit 1; }
run '{}' 'COSMIC theme applied: accent #4DA7F5, dark, Adwaita Sans'; is none "an older lume-cosmic-theme: left alone"
run '{}' -; is none "no lume-cosmic-theme: left alone"
