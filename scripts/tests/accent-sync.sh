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
picture() { (cd "$home" && find . -type f -o -type l | sort | while read -r f; do echo "$f $(readlink "$f" || true) $([[ -d "$f" ]] || md5sum < "$f")"; done); }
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
[[ -z "$(find "$home/.config" -type f -name '*.lume-??????')" ]] || fail "a full disk halfway: something was left behind"
ok "a full disk halfway: gtk.css and Kvantum's whole, nothing left behind"
run; grep -q 'a400 ' "$css" && grep -q 'accent.css' "$css" && grep -qx 'highlight.color=#006ece' "$kv" || fail "room again"; ok "room again: written"

# ---------------------------------------------------------------- the look --
# A lume-cosmic-theme with files of its own for GTK and Qt: the real one when
# its test gives it (LUME_COSMIC_THEME, built with a look), else one that says
# as little as it can.
toggle="$(dirname "$script")/toggle-theme"
state="$home/.local/state/lumeos/look-before"
light="$home/.local/share/themes/LumeOS/gtk-3.0/gtk.css"
kvconf="$home/.config/Kvantum/kvantum.kvconfig"
gsettings_file="$tmp/gsettings"

# The desktop as today's install leaves it, the theme names included.
desktop() {
    fresh
    echo "'Adwaita'" > "$gsettings_file"; echo "'prefer-dark'" > "$gsettings_file.scheme"
    cat > "$tmp/bin/gsettings" <<SH
#!/bin/sh
case "\$3" in gtk-theme) f=$gsettings_file ;; color-scheme) f=$gsettings_file.scheme ;; *) exit 0 ;; esac
case "\$1" in get) cat "\$f" ;; set) echo "'\$4'" > "\$f" ;; reset) echo "'Adwaita'" > "\$f" ;; esac
SH
    chmod +x "$tmp/bin/gsettings"
    mkdir -p "$home/.config/gtk-3.0" "$home/.config/gtk-4.0" "$home/.config/xsettingsd" "$home/.local/bin"
    printf '[Settings]\ngtk-font-name=Inter 9.75\ngtk-theme-name=Adwaita\n' | tee "$home/.config/gtk-3.0/settings.ini" > "$home/.config/gtk-4.0/settings.ini"
    printf 'Net/ThemeName "Adwaita"\nXft/RGBA "none"\n' > "$home/.config/xsettingsd/xsettingsd.conf"
    printf '[General]\ntheme=KvLibadwaitaDark\n\n[Applications]\nKvLibadwaita=dolphin\n' > "$kvconf"
    printf 'window { color: red; }\n@import url("accent.css");\n' > "$home/.config/gtk-4.0/gtk.css"
    cp "$toggle" "$home/.local/bin/toggle-theme"; chmod +x "$home/.local/bin/toggle-theme"
}
look_files="gtk4 .config/gtk-4.0/accent.css
gtk3-user .config/gtk-3.0/accent.css
index .local/share/themes/LumeOS/index.theme
gtk3-light .local/share/themes/LumeOS/gtk-3.0/gtk.css
gtk3-dark .local/share/themes/LumeOS/gtk-3.0/gtk-dark.css
gtk4-light .local/share/themes/LumeOS/gtk-4.0/gtk.css
gtk4-dark .local/share/themes/LumeOS/gtk-4.0/gtk-dark.css
kvantum-light-conf .config/Kvantum/LumeOS/LumeOS.kvconfig
kvantum-light-svg .config/Kvantum/LumeOS/LumeOS.svg
kvantum-dark-conf .config/Kvantum/LumeOS/LumeOSDark.kvconfig
kvantum-dark-svg .config/Kvantum/LumeOS/LumeOSDark.svg"
# look [<file that fails>]
look() {
    if [[ -n "${LUME_COSMIC_THEME:-}" && -z "${1:-}" ]]; then
        printf '#!/bin/sh\nexec %s "$@"\n' "$LUME_COSMIC_THEME" > "$tmp/bin/lume-cosmic-theme"
    else
        cat > "$tmp/bin/lume-cosmic-theme" <<SH
#!/bin/sh
case "\$1" in
--accent) echo '#4DA7F5' ;;
--files) echo "$look_files" ;;
--file) echo "/* lume-accent-sync (lume-cosmic-theme --file) \$2 \$(cat "\$HOME/.config/lumeos/settings.json") */"; [ "\$2" != "${1:-}" ] ;;
esac
SH
    fi
    chmod +x "$tmp/bin/lume-cosmic-theme"
}
names() { echo "$(tr -d "'" < "$gsettings_file") $(sed -n 's/^gtk-theme-name=//p' "$home/.config/gtk-3.0/settings.ini" "$home/.config/gtk-4.0/settings.ini" | tr '\n' ' ')$(sed -n 's/^Net.ThemeName //p' "$home/.config/xsettingsd/xsettingsd.conf" | tr -d '"') $(sed -n 's/^theme=//p' "$kvconf")"; }
named() { [[ "$(names)" == "$1" ]] || fail "$2: the names are $(names)"; }
undo() { env -i HOME="$home" PATH="$tmp/bin:/usr/bin:/bin" bash "$script" --undo >"$tmp/out" 2>&1; }

desktop; look; settings '{"accent":"#006ECE"}'; before=$(picture); run
while read -r _ path; do [[ -s "$home/$path" ]] || fail "the look: no $path"; done <<< "$look_files"
named "LumeOS LumeOS LumeOS LumeOS LumeOSDark" "the look"
grep -qx 'KvLibadwaita=dolphin' "$kvconf" && grep -qx 'gtk-font-name=Inter 9.75' "$home/.config/gtk-3.0/settings.ini" || fail "the look: the rest of a file is lost"
grep -qx 'highlight.color=#265065' "$kv" || fail "the look: the old Kvantum theme was written over"
ok "the look: every file is there, and every name is its"
written=$(picture); run; [[ "$written" == "$(picture)" ]] || fail "the look twice: something changed"; ok "the look twice: nothing changes"
cp -a "$home" "$tmp/written"

undo || fail "undo ended in error"; untouched "undo: every file and every name as they were"
undo || fail "undo twice ended in error"; untouched "undo twice: nothing to do"

# From here on, a desktop with the look written.
again() { rm -rf "$home"; cp -a "$tmp/written" "$home"; echo "'LumeOS'" > "$gsettings_file"; }

# An older build in the place of this one: the same way back, by itself, and
# then what that build writes. No name is left on a theme that is gone.
again; tool "$tmp/bin" '#4DA7F5'; run
named "Adwaita Adwaita Adwaita Adwaita KvLibadwaitaDark" "a build without a look"
[[ ! -e "$home/.local/share/themes/LumeOS" && ! -e "$home/.config/Kvantum/LumeOS" && ! -e "$state" ]] || fail "a build without a look: the look is still there"
everywhere() { grep -qs -- "--accent-bg-color: $1;" "$gtk4" && grep -qs "accent_color $1;" "$gtk3" && grep -qx "highlight.color=$1" "$kv" || fail "$2"; }
everywhere '#006ece' "a build without a look: its accent"; ok "a build without a look: its files and the names of before"

# The mode changed since: the name of now's, not the one kept.
again; sed -i 's/^theme=.*/theme=LumeOS/' "$kvconf"; undo || fail "undo ended in error"
named "Adwaita Adwaita Adwaita Adwaita KvLibadwaita" "undo on light"; ok "undo after a change of mode: today's theme of that mode"

# With no toggle-theme to name them, the kept names.
again; rm "$home/.local/bin/toggle-theme"; undo || fail "undo ended in error"
named "Adwaita Adwaita Adwaita Adwaita KvLibadwaitaDark" "undo alone"; ok "undo without toggle-theme: the names kept"

# What somebody wrote since is theirs.
again; echo 'window { color: blue; }' > "$gtk4"; undo || fail "undo ended in error"
grep -qx 'window { color: blue; }' "$gtk4" || fail "undo wrote over somebody's file"; ok "undo: a file written since by somebody else stays"

# A theme chosen elsewhere keeps its name.
desktop; look; settings '{"accent":"#006ECE"}'; echo "'MacTahoe-Dark'" > "$gsettings_file"; sed -i 's/^gtk-theme-name=.*/gtk-theme-name=MacTahoe-Dark/' "$home/.config/gtk-3.0/settings.ini"; run
named "MacTahoe-Dark MacTahoe-Dark LumeOS LumeOS LumeOSDark" "another's theme"; ok "a GTK theme chosen elsewhere keeps its name"

# All or nothing: one that cannot be made, or no room for one, and nothing is
# written, before the look and over it.
for file in gtk4 gtk3-dark kvantum-dark-svg; do
    desktop; look "$file"; settings '{"accent":"#006ECE"}'; before=$(picture); run; untouched "$file cannot be made: everything as it was"
done
again; look gtk3-dark; settings '{"accent":"#0f8"}'; before=$(picture); run; untouched "gtk3-dark cannot be made over the look: the look as it was"
desktop; look; settings '{"accent":"#006ECE"}'; before=$(picture); run_full 0; untouched "a full disk: everything as it was"
again; look; settings '{"accent":"#0f8"}'; before=$(picture); run_full 0; untouched "a full disk over the look: the look as it was"

# gtk.css is its owner's: what is written in it while the look is there stays
# when the look goes, marked as LumeOS's (the one it comes with is) or not, and
# whether or not there was one before.
css4="$home/.config/gtk-4.0/gtk.css"
last_rule() { grep -v '^[[:space:]]*$' "$css4" | tail -1; }
for back in undo older; do
    go_back() { if [[ $back == undo ]]; then undo || fail "undo ended in error"; else tool "$tmp/bin" '#4DA7F5'; run; fi; }
    desktop; look; settings '{"accent":"#006ECE"}'
    printf '/* lume-accent-sync writes accent.css */\nwindow { color: red; }\n@import url("accent.css");\nbox { color: green; }\n' > "$css4"
    cp "$css4" "$tmp/css4"; run
    [[ "$(last_rule)" == '@import url("accent.css");'* ]] || fail "$back: the look is not asked for last"
    grep -q 'color: green' "$css4" || fail "$back: a rule is lost"
    written=$(picture); run; [[ "$written" == "$(picture)" ]] || fail "$back: gtk.css written twice"
    cp -a "$home" "$tmp/later"; go_back; cmp -s "$css4" "$tmp/css4" || fail "$back: gtk.css is not as it was"
    rm -rf "$home"; mv "$tmp/later" "$home"; look; echo "'LumeOS'" > "$gsettings_file"
    echo 'label { color: blue; }' | tee -a "$css4" >> "$tmp/css4"; run
    [[ "$(last_rule)" == '@import url("accent.css");'* && $(grep -c 'accent.css");' "$css4") == 2 ]] || fail "$back: after an edit the look is not last, once"
    go_back; cmp -s "$css4" "$tmp/css4" || fail "$back: what was written in gtk.css since is lost"
    desktop; look; settings '{"accent":"#006ECE"}'; rm "$css4"; run; cp -a "$home" "$tmp/later"; go_back
    [[ ! -e "$css4" ]] || fail "$back: a gtk.css nobody wrote is left"
    rm -rf "$home"; mv "$tmp/later" "$home"; look; echo 'label { color: blue; }' >> "$css4"; go_back
    [[ "$(cat "$css4")" == 'label { color: blue; }' ]] || fail "$back: a gtk.css written since is lost"
    ok "$back: gtk.css keeps what its owner wrote, and only that"
done

# A file left alone until an accent was chosen: kept then, and put back.
desktop; look; settings '{}'; echo ':root { --accent-bg-color: #111111; }' > "$gtk4"; before=$(picture); run
grep -q '#111111' "$gtk4" || fail "without a choice, another's accent.css was written over"
settings '{"accent":"#006ECE"}'; run; grep -q 'lume-accent-sync' "$gtk4" || fail "with a choice, accent.css is not the look's"
settings '{}'; undo || fail "undo ended in error"; untouched "undo: a file first written over later comes back too"

# Without a choice the drawings follow the look as the rest does.
desktop; look; settings '{}'; run; svg="$home/.config/Kvantum/LumeOS/LumeOS.svg"; drawn=$(cat "$svg")
echo old > "$svg"; run; [[ "$(cat "$svg")" == "$drawn" ]] || fail "without a choice, a drawing is left behind"
ok "without a choice, Kvantum's drawings are written again"

# A theme that toggle-theme takes for LumeOS's goes back by its own name.
desktop; look; settings '{"accent":"#006ECE"}'; echo "'adw-gtk3'" > "$gsettings_file"
sed -i 's/^gtk-theme-name=.*/gtk-theme-name=adw-gtk3/' "$home/.config/gtk-3.0/settings.ini"; sed -i '/^gtk-theme-name/d' "$home/.config/gtk-4.0/settings.ini"
before=$(picture); run; undo || fail "undo ended in error"; [[ "$(tr -d "'" < "$gsettings_file")" == adw-gtk3 ]] || fail "undo: gsettings is $(cat "$gsettings_file")"
untouched "undo: adw-gtk3 comes back, and no name where there was none"

# Somebody's file over one that was there: theirs stays, and so does the copy.
desktop; look; settings '{"accent":"#006ECE"}'; echo ':root { --accent-bg-color: #111111; }' > "$gtk4"; run
echo 'window { color: blue; }' > "$gtk4"; undo || fail "undo ended in error"
grep -qx 'window { color: blue; }' "$gtk4" && grep -q '#111111' "$state"-*/files/.config/gtk-4.0/accent.css && [[ ! -e "$state" ]] && grep -q "$state-" "$tmp/out" || fail "undo: the copy under somebody's file"
ok "undo: what was under somebody's file is kept, and it is said where"

# What a killed run left beside a file goes, and a file of one's own does not.
again; look; touch -d '1 hour ago' "$gtk4.lume-abc123" "$gtk4.backup"; run
[[ ! -e "$gtk4.lume-abc123" && -e "$gtk4.backup" ]] || fail "what a killed run left"; ok "what a killed run left is swept, and nothing else"
desktop; look; settings '{"accent":"#006ECE"}'; mkdir -p "$state.backup" "$state.lume-abc123"; touch -d '1 hour ago' "$state.backup" "$state.lume-abc123"; run
[[ -d "$state" && -d "$state.backup" && ! -e "$state.lume-abc123" ]] || fail "a copy of one's own beside look-before"; ok "a copy of one's own beside look-before stays"

# A link inside the user's own settings, or to LumeOS's folder, stays one, both
# ways.
desktop; look; settings '{"accent":"#006ECE"}'; own="$home/.local/share/lumeos/look"; mkdir -p "$own"
mv "$home/.config/gtk-4.0" "$own/gtk-4.0"; ln -s "$own/gtk-4.0" "$home/.config/gtk-4.0"
echo ':root { --accent-bg-color: #111111; }' > "$home/.config/mine"; ln -s ../../../../../.config/mine "$own/gtk-4.0/accent.css"; before=$(picture); run
[[ -L "$home/.config/gtk-4.0" && -L "$gtk4" ]] && grep -q 'lume-accent-sync' "$home/.config/mine" || fail "a link: not written through"
undo || fail "undo ended in error"; untouched "a link stays one, and its file comes back"

# A link to anywhere else is somebody's repository: nothing of the look is
# written, there or here, and it is said. A folder, or only a file.
for linked in .config/gtk-4.0 .config/gtk-3.0 .config/Kvantum .config/gtk-4.0/gtk.css; do
    desktop; look; settings '{"accent":"#006ECE"}'; mkdir -p "$home/repository"
    mv "$home/$linked" "$home/repository/it"; ln -s "$home/repository/it" "$home/$linked"
    before=$(picture); run; untouched "$linked linked to a repository: nothing written"
    grep -q "$linked.* is a link to $home/repository/it" "$tmp/out" || fail "$linked linked to a repository: not said"
    [[ ! -e "$state" ]] || fail "$linked linked to a repository: a copy was made"
done

# xsettingsd's folder is not the look's, and its theme has a name: through a
# link to a repository the name is left alone, and the look is written.
desktop; look; settings '{"accent":"#006ECE"}'; mkdir -p "$home/repository"
mv "$home/.config/xsettingsd" "$home/repository/xs"; ln -s "$home/repository/xs" "$home/.config/xsettingsd"
before=$(picture); kept=$(md5sum < "$home/repository/xs/xsettingsd.conf"); run
named "LumeOS LumeOS LumeOS Adwaita LumeOSDark" "xsettingsd linked to a repository"
[[ "$kept" == "$(md5sum < "$home/repository/xs/xsettingsd.conf")" ]] || fail "xsettingsd's repository was written"
undo || fail "undo ended in error"; untouched "xsettingsd linked to a repository: its name is left alone"

# The folder becomes a link after the look: going back through it is said, and
# today's accent, which has our name in it too, is nobody's to take away.
again; look; mkdir -p "$home/repository"; mv "$home/.config/gtk-3.0" "$home/repository/it"; ln -s "$home/repository/it" "$home/.config/gtk-3.0"
printf '/* Generated by ~/.local/bin/lume-accent-sync from ~/.config/lumeos/settings.json. */\n' > "$gtk4"
undo || fail "undo ended in error"
grep -q "$gtk3 is a link: it is put back in $home/repository/it/accent.css" "$tmp/out" && [[ ! -e "$gtk3" ]] || fail "undo through a link: not said, or not done"
grep -q 'settings.json' "$gtk4" || fail "undo: today's accent was taken for the look's"; ok "undo: through a link it is said, and today's accent stays"

# toggle-theme over the look, both sides, and what it leaves alone.
again
toggled() { env -i HOME="$home" PATH="$tmp/bin:/usr/bin:/bin" bash "$home/.local/bin/toggle-theme" -q --no-notify "$1" >"$tmp/out" 2>&1 || true; }
toggled light; named "LumeOS LumeOS LumeOS LumeOS LumeOS" "toggle-theme light"
toggled dark; named "LumeOS LumeOS LumeOS LumeOS LumeOSDark" "toggle-theme dark"; ok "toggle-theme: the look's names on both sides"
desktop; toggled light; named "Adwaita Adwaita Adwaita Adwaita KvLibadwaita" "today, light"
toggled dark; named "Adwaita Adwaita Adwaita Adwaita KvLibadwaitaDark" "today, dark"; ok "toggle-theme without the look: today's names"
again; rm "$home/.local/share/themes/LumeOS/gtk-3.0/gtk-dark.css" "$home/.config/Kvantum/LumeOS/LumeOS.svg"; toggled light
named "Adwaita Adwaita Adwaita LumeOS KvLibadwaita" "half a look"; ok "toggle-theme: half a look is not named"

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
