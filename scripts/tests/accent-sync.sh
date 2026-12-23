#!/usr/bin/env bash
# lume-accent-sync, in a HOME of its own: the accent chosen, the factory one
# that lume-cosmic-theme prints when there is none, and nothing of anybody
# else's touched without a choice. What the real lume-cosmic-theme prints is
# in its own tests (apps/lume-cosmic-theme/tests/accent.rs).
set -euo pipefail
script="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/lume-accent-sync"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
home="$tmp/home"
gtk4="$home/.config/gtk-4.0/accent.css"
gtk3="$home/.config/gtk-3.0/accent.css"
css="$home/.config/gtk-3.0/gtk.css"
kv="$home/.config/Kvantum/KvLibadwaita/a.kvconfig"

fail() { echo "FAIL $1"; cat "$tmp/out" 2>/dev/null || true; exit 1; }
ok() { echo "[OK] $1"; }

# A new account: Kvantum's theme as it comes, nothing else.
fresh() {
    rm -rf "$home" "$tmp/bin"
    mkdir -p "$home/.config/lumeos" "$home/.config/Kvantum/KvLibadwaita" "$tmp/bin"
    printf 'x=1\nhighlight.color=#265065\ny=2\n' > "$kv"
}
# tool <where> <what it prints>
tool() {
    mkdir -p "$1"
    printf '#!/bin/sh\n[ "$1" = --accent ] && echo "%s"\n' "$2" > "$1/lume-cosmic-theme"
    chmod +x "$1/lume-cosmic-theme"
}
settings() { printf '%s' "$1" > "$home/.config/lumeos/settings.json"; }
run() { env -i HOME="$home" PATH="$tmp/bin:/usr/bin:/bin" bash "$script" >"$tmp/out" 2>&1 || fail "it ended in error"; }
everywhere() {
    grep -qs -- "--accent-bg-color: $1;" "$gtk4" || fail "$2: GTK 4"
    grep -qs "accent_color $1;" "$gtk3" || fail "$2: GTK 3"
    grep -qs 'accent.css' "$css" || fail "$2: gtk.css"
    grep -qx "highlight.color=$1" "$kv" || fail "$2: Kvantum"
    [[ $(wc -l < "$kv") == 3 ]] || fail "$2: Kvantum's other lines"
}
picture() { (cd "$home" && find . -type f -o -type l | sort | while read -r f; do echo "$f $(readlink "$f" || true) $(md5sum < "$f")"; done); }
untouched() { [[ "$before" == "$(picture)" ]] || fail "$1: $(diff <(echo "$before") <(picture) || true)"; ok "$1"; }

fresh; tool "$tmp/bin" '#4DA7F5'; settings '{"accent":"#006ECE"}'; run; everywhere '#006ece' "a choice wins"; ok "a choice wins"
fresh; tool "$tmp/bin" '#4DA7F5'; settings '{"accent":"#0f8"}'; run; everywhere '#00ff88' "three digits"; ok "three digits, as every program reads them"
for none in '{}' '{"accent":""}' '{"accent":7}' '{"accent":"#FF006ECE"}'; do
    fresh; tool "$tmp/bin" '#4DA7F5'; settings "$none"; run; everywhere '#4da7f5' "$none"; ok "$none: the factory accent"
done
fresh; tool "$tmp/bin" '#4DA7F5'; run; everywhere '#4da7f5' "no settings.json"
[[ ! -e "$home/.config/lumeos/settings.json" ]] || fail "settings.json written"
ok "no settings.json: the factory accent, and none is written"

# The factory accent changes (another set of tokens), then one is picked, then
# it is taken back: what this script wrote follows each time.
tool "$tmp/bin" '#4149BE'; run; everywhere '#4149be' "a new factory accent"
settings '{"accent":"#006ECE"}'; run; everywhere '#006ece' "then a choice"
settings '{}'; run; everywhere '#4149be' "then none again"; ok "what it wrote follows"

# A file that cannot be read is no choice taken back.
fresh; tool "$tmp/bin" '#4DA7F5'; settings '{"accent":"#006ECE"}'; run
for broken in '{"accent":"#006ECE",}' '' '[]'; do settings "$broken"; before=$(picture); run; untouched "broken settings.json (${broken:-empty}): left alone"; done
settings '{"accent":"#006ECE"}'; before=$(picture); run; untouched "twice: nothing written"

# A theme chosen elsewhere, in an account without an accent.
fresh; tool "$tmp/bin" '#4DA7F5'; settings '{}'
mkdir -p "$(dirname "$gtk4")" "$(dirname "$gtk3")"
echo ':root { --accent-bg-color: #111111; }' > "$gtk4"
echo '@define-color accent_color #111111;' > "$gtk3"
echo 'window { color: red; }' > "$css"
sed -i 's/#265065/#111111/' "$kv"
before=$(picture); run; untouched "without a choice, another's theme is left alone"
settings '{"accent":"#006ECE"}'; run; everywhere '#006ece' "with a choice it is written over"
grep -q 'color: red' "$css" || fail "the rest of gtk.css is lost"; ok "with a choice, its colour takes it, and the rest of gtk.css stays"

fresh; tool "$tmp/bin" '#4DA7F5'; settings '{}'
mkdir -p "$(dirname "$css")"; echo 'window { color: red; }' > "$css"
before=$(md5sum < "$css"); run
[[ "$before" == "$(md5sum < "$css")" ]] || fail "gtk.css written without a choice"; ok "gtk.css of one's own, no choice: left alone"

# Links stay links, and what they point to is what is written.
fresh; tool "$tmp/bin" '#4DA7F5'; settings '{"accent":"#006ECE"}'
mkdir -p "$(dirname "$css")" "$home/dots"
echo 'window { color: red; }' > "$home/dots/gtk.css"; ln -s ../../dots/gtk.css "$css"
mv "$kv" "$home/dots/kv"; ln -s ../../../dots/kv "$kv"
run; everywhere '#006ece' "links"
[[ -L "$css" && -L "$kv" ]] || fail "a link became a file"
grep -q 'color: red' "$home/dots/gtk.css" || fail "the link's file is lost"; ok "a link stays one"

# An older lume-cosmic-theme, first in the way or alone.
fresh; tool "$tmp/bin" 'COSMIC theme applied: accent #4DA7F5, dark, Adwaita Sans'; settings '{}'
before=$(picture); run; untouched "an older lume-cosmic-theme alone: nothing written"
tool "$home/.local/bin" '#4DA7F5'; run; everywhere '#4da7f5' "the next one"; ok "an older one first: the next one answers"
fresh; settings '{}'; before=$(picture); run; untouched "no lume-cosmic-theme: nothing written"

# A full disk: a write that stops halfway (over <KiB>, an error as ENOSPC is)
# replaces nothing and leaves nothing behind.
run_full() {
    (trap '' XFSZ; ulimit -f "$1"; env -i HOME="$home" PATH="$tmp/bin:/usr/bin:/bin" bash "$script" 2>&1) | cat > "$tmp/out"
    [[ ${PIPESTATUS[0]} == 0 ]] || fail "it ended in error"
}
fresh; tool "$tmp/bin" '#4DA7F5'; settings '{"accent":"#006ECE"}'; run
settings '{"accent":"#0f8"}'; before=$(picture); run_full 0; untouched "a full disk: everything as it was"
fresh; tool "$tmp/bin" '#4DA7F5'; settings '{"accent":"#006ECE"}'
mkdir -p "$(dirname "$css")"
for i in $(seq 400); do echo "window.a$i { color: red; }"; done > "$css"
for i in $(seq 400); do echo "k$i=1"; done >> "$kv"
before=$(md5sum "$css" "$kv"); run_full 1
[[ "$before" == "$(md5sum "$css" "$kv")" ]] || fail "a full disk halfway: a file was cut"
grep -qs -- '--accent-bg-color: #006ece;' "$gtk4" || fail "a full disk halfway: what fits is written"
[[ -z "$(find "$home/.config" -type f -name '*.??????')" ]] || fail "a full disk halfway: something was left behind"
ok "a full disk halfway: gtk.css and Kvantum's whole, nothing left behind"
run; grep -q 'a400 ' "$css" && grep -q 'accent.css' "$css" && grep -qx 'highlight.color=#006ece' "$kv" || fail "room again"; ok "room again: written"

# Nautilus running, with a window or copying files without one: never ended,
# nor asked anything; the new accent is for the next time it starts.
stub() { printf '#!/bin/sh\n%s\n' "$2" > "$tmp/bin/$1"; chmod +x "$tmp/bin/$1"; }
fresh; tool "$tmp/bin" '#4DA7F5'; settings '{"accent":"#006ECE"}'; rm -f "$tmp/called"
stub pgrep 'exit 0'
for cmd in nautilus pkill killall gapplication; do stub "$cmd" "echo $cmd >> '$tmp/called'"; done
run; everywhere '#006ece' "Nautilus running"
[[ ! -e "$tmp/called" ]] || fail "Nautilus was touched: $(cat "$tmp/called")"
grep -q 'Nautilus is running and is left alone' "$tmp/out" || fail "Nautilus running: not said"; ok "Nautilus is never ended, and it is said when it changes"
run; ! grep -q Nautilus "$tmp/out" && [[ ! -e "$tmp/called" ]] || fail "the same accent"; ok "the same accent again: nothing said of Nautilus"
stub pgrep 'exit 1'; settings '{"accent":"#0f8"}'; run; ! grep -q Nautilus "$tmp/out" && [[ ! -e "$tmp/called" ]] || fail "Nautilus not running"; ok "Nautilus not running: nothing said, nothing started"
