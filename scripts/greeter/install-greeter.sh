#!/usr/bin/env bash
# The LumeOS login screen (greetd + lume-greeter) in place of SDDM.
#
#   ./install-greeter.sh --check          what is there and what would change; changes nothing
#   sudo ./install-greeter.sh             installs; counts from the next boot
#   sudo ./install-greeter.sh --rollback  SDDM back and every file as it was; from the next boot
#   sudo ./install-greeter.sh --sync      copies the keyboard, monitors and wallpaper again
#
# Runs from the package directory made by make-package.sh: the binaries are
# the ones in it, checked against its MD5SUMS, never any other found on the
# system. The session in use is never touched and SDDM stays installed.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
LIB=/usr/local/lib/lumeos
ETC=/etc/lumeos/greeter
VAR=/var/lib/lume-greeter
UNITS=/etc/systemd/system
BACKUP=/var/backups/lume-greeter
MODE=install
ASSUME_USER=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --check) MODE=check ;;
        --rollback|--uninstall) MODE=rollback ;;
        --sync) MODE=sync ;;
        --user) ASSUME_USER="${2:?--user needs a name}"; shift ;;
        -h|--help) sed -n '2,13s/^# \{0,1\}//p' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) echo "unknown option: $1 (see --help)" >&2; exit 2 ;;
    esac
    shift
done

ok()   { printf '  \033[32mok\033[0m    %s\n' "$*"; }
note() { printf '  \033[33m--\033[0m    %s\n' "$*"; }
bad()  { printf '  \033[31mNO\033[0m    %s\n' "$*"; BAD=$((BAD + 1)); }
die()  { printf '\033[31mStopped:\033[0m %s\n' "$*" >&2; exit 1; }
BAD=0
TMPS=()       # directories to remove at the end
HALF_DONE=70  # the exit code when not even undoing it worked; install.sh knows it
CHANGING=0    # 1 from the first change of an installation to its last

# Whatever ends the script early comes through here: a command that failed
# (set -e), die, Ctrl+C or a closed terminal. An installation is whole or it is
# undone.
finish() {
    local rc=$?
    trap - EXIT
    trap '' INT TERM HUP
    set +e
    (( ${#TMPS[@]} == 0 )) || rm -rf "${TMPS[@]}"
    if (( CHANGING )); then
        (( rc )) || rc=1
        printf '\033[31mStopped:\033[0m the installation failed (the reason is above). Putting everything back...\n' >&2
        if rollback; then echo "Everything was put back: the login screen is $(login_manager), as before the first installation." >&2
        else echo "NOT everything was put back, see above. Do not restart before asking for help." >&2; rc=$HALF_DONE; fi
    fi
    exit "$rc"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

tmpdir() { TMP="$(mktemp -d)"; TMPS+=("$TMP"); }

U="${ASSUME_USER:-${SUDO_USER:-$(id -un)}}"
if [[ "$MODE" != rollback ]]; then
    [[ "$U" != root ]] || die "run it with sudo from your own account (or --user NAME)"
    H="$(getent passwd "$U" | cut -d: -f6)"
    [[ -n "$H" && -d "$H" ]] || die "no home directory for $U"
fi

# Reads in the home happen AS the user: root following a link in there could
# publish a file that is not theirs.
as_user() { if [[ $EUID -eq 0 ]]; then runuser -u "$U" -- "$@"; else "$@"; fi; }

# source in the package, target, mode
FILES=(
    "bin/lume-comp|$LIB/lume-comp|0755"
    "bin/libdisplay-info.so.3|$LIB/libdisplay-info.so.3|0644"
    "bin/lume-greeter|$LIB/lume-greeter|0755"
    "lume-greeter-session|$LIB/lume-greeter-session|0755"
    "lume-login-session|$LIB/lume-login-session|0755"
    "lume-greeter-rescue|$LIB/lume-greeter-rescue|0755"
    "pam/lume-login|/etc/pam.d/lume-login|0644"
    "pam/lume-greeter|/etc/pam.d/lume-greeter|0644"
    "config.toml|/etc/greetd/config.toml|0644"
    "lume-greeter-rescue.service|$UNITS/lume-greeter-rescue.service|0644"
    "lume-greeter-rescue.path|$UNITS/lume-greeter-rescue.path|0644"
    "greetd-lumeos.conf|$UNITS/greetd.service.d/lumeos.conf|0644"
    "50-lume-greeter.rules|/etc/polkit-1/rules.d/50-lume-greeter.rules|0644"
    "tmpfiles.conf|/etc/tmpfiles.d/lume-greeter.conf|0644"
)

login_manager() { basename "$(readlink -f "$UNITS/display-manager.service" 2>/dev/null)" 2>/dev/null || true; }

verify_package() {
    [[ -f "$HERE/MD5SUMS" ]] || die "no MD5SUMS next to this script: run it from the package directory"
    (cd "$HERE" && md5sum --quiet -c MD5SUMS) || die "the package is damaged (a file does not match MD5SUMS)"
    local f
    for f in "${FILES[@]}"; do
        cut -c35- "$HERE/MD5SUMS" | grep -qxF -- "${f%%|*}" || die "${f%%|*} is not in MD5SUMS"
    done
}

# --- what is read from the user's session ---
keyboard_of_user() { # LAYOUT, VARIANT, MODEL, OPTIONS, one per line
    as_user cat "$H/.config/cosmic/com.system76.CosmicComp/v1/xkb_config" 2>/dev/null | python3 -I -c '
import re, sys
s = sys.stdin.read()
def get(k):
    m = re.search(k + r"\s*:\s*(?:Some\()?\"([^\"]*)\"", s)
    v = m.group(1) if m else ""
    return re.sub(r"[^A-Za-z0-9_,:()+-]", "", v).lstrip("-")
for k in ("layout", "variant", "model", "options"):
    print(get(k))'
}

system_keyboard() {
    # shellcheck disable=SC1091
    ( . /etc/vconsole.conf 2>/dev/null; printf '%s\n%s\n%s\n%s\n' "${XKBLAYOUT:-br}" "${XKBVARIANT:-}" "${XKBMODEL:-pc105}" "${XKBOPTIONS:-}" )
}

# compiles DIR: does the keyboard in DIR/keyboard compile with DIR/xkb?
compiles() {
    local l v m o
    { read -r l; read -r v; read -r m; read -r o; } < "$1/keyboard"
    [[ -n "$l" ]] && XKB_CONFIG_EXTRA_PATH="$1/xkb" HOME=/nonexistent XDG_CONFIG_HOME=/nonexistent \
        xkbcli compile-keymap --test --layout "$l" --variant "$v" --model "${m:-pc105}" --options "$o" >/dev/null 2>&1
}

# gather DIR: everything the login screen needs from the user, into DIR.
gather() {
    local to="$1" name f
    mkdir -p "$to/xkb/symbols" "$to/fonts"
    keyboard_of_user > "$to/keyboard" || true
    [[ -n "$(head -n1 "$to/keyboard")" ]] || system_keyboard > "$to/keyboard"
    IFS=',' read -ra names < <(head -n1 "$to/keyboard")
    for name in "${names[@]}"; do
        # Only the layout in use, and only a small text file.
        if [[ "$name" =~ ^[A-Za-z0-9_-]+$ ]] && as_user test -f "$H/.config/xkb/symbols/$name"; then
            as_user head -c 65536 "$H/.config/xkb/symbols/$name" > "$to/xkb/symbols/$name"
        fi
    done
    if ! compiles "$to"; then
        note "your keyboard ($(paste -sd' ' "$to/keyboard")) does not compile on its own: the login screen will use BR ABNT2 and say so"
    fi
    as_user cat "$H/.local/state/cosmic-comp/outputs.ron" > "$to/outputs.ron" 2>/dev/null || rm -f "$to/outputs.ron"
    for f in Text-Regular Text-Medium Text-Semibold Text-Bold Display-Regular Display-Medium Display-Semibold Display-Bold; do
        name="$(as_user find "$H/.local/share/fonts" -name "SF-Pro-$f.otf" -print -quit 2>/dev/null || true)"
        [[ -z "$name" ]] || as_user cat "$name" > "$to/fonts/SF-Pro-$f.otf"
    done
    as_user gsettings get org.gnome.desktop.interface cursor-theme 2>/dev/null | tr -d "'" > "$to/cursor" || true
    # Only the look of the glass goes, never the whole settings.json.
    as_user cat "$H/.config/lumeos/settings.json" 2>/dev/null | python3 -I -c '
import json, sys
try: mine = json.load(sys.stdin)
except Exception: mine = {}
out = {"theme": "dark", "blur_enabled": True, "popup_transparency": 0.55, "popup_blur_strength": 6, "ui_font": "SF Pro Text"}
for k, t in (("blur_enabled", bool), ("popup_blur_strength", int)):
    if type(mine.get(k)) is t: out[k] = mine[k]
print(json.dumps(out))' > "$to/settings.json"
    if [[ -f /usr/share/wayland-sessions/lumeos-comp.desktop ]]; then
        printf '%s %s\n' "$LIB/lume-login-session" "$(sed -n 's/^Exec=//p' /usr/share/wayland-sessions/lumeos-comp.desktop | head -n1)" > "$to/session"
    fi
}

check() {
    echo "Login screen now: $(login_manager)"
    echo "User: $U"
    verify_package; ok "the package is whole (MD5SUMS)"
    local b miss
    for b in lume-comp lume-greeter; do
        miss="$(ldd "$HERE/bin/$b" 2>&1 | grep 'not found' || true)"
        if [[ -z "$miss" ]]; then ok "$b runs on this system"; else bad "$b: $miss"; fi
    done
    if command -v greetd >/dev/null && command -v agreety >/dev/null; then ok "greetd and agreety are installed"
    else note "greetd is not installed: the installer will run pacman -S --needed greetd greetd-agreety"; fi
    if [[ -x /usr/bin/sddm ]]; then ok "SDDM is installed and stays: it is the way back"; else bad "SDDM is not installed: there would be no graphical way back"; fi
    if command -v xkbcli >/dev/null; then ok "xkbcli is there"; else bad "xkbcli is missing (package libxkbcommon)"; fi
    if systemctl cat autovt@tty3.service >/dev/null 2>&1; then ok "text login on Ctrl+Alt+F3"; else bad "no text login on Ctrl+Alt+F3"; fi
    local vt; vt="$(cat /sys/class/tty/tty0/active 2>/dev/null || true)"
    [[ ! "$vt" =~ ^tty[0-9]+$ ]] || ok "the screen you are looking at is on Ctrl+Alt+F${vt#tty} (write it down: it is the way back from F3)"
    if [[ -f /usr/lib/security/pam_gnome_keyring.so ]]; then ok "the keyring opens at login"; else note "no pam_gnome_keyring: nothing opens the keyring (nor does it today)"; fi
    if [[ -f /usr/share/wayland-sessions/lumeos-comp.desktop ]]; then
        b="$(sed -n 's/^Exec=//p' /usr/share/wayland-sessions/lumeos-comp.desktop | head -n1)"
        if as_user test -x "${b%% *}"; then ok "the desktop session: $b"; else bad "the desktop session does not run: $b"; fi
    else bad "no LumeOS session in /usr/share/wayland-sessions"; fi
    local t; tmpdir; t="$TMP"
    gather "$t"
    if compiles "$t"; then ok "keyboard: $(paste -sd' ' "$t/keyboard")"; fi
    if [[ -f "$t/outputs.ron" ]]; then ok "monitor layout found"; else note "no monitor layout: the login screen will place them itself"; fi
    ok "fonts: $(find "$t/fonts" -name '*.otf' | wc -l) SF Pro files"
    echo "Files it writes:"
    local e src dst rest
    for e in "${FILES[@]}"; do
        IFS='|' read -r src dst rest <<< "$e"
        if [[ ! -e "$dst" ]]; then echo "        new      $dst"
        elif cmp -s "$HERE/$src" "$dst"; then echo "        same     $dst"
        else echo "        changes  $dst (a copy is kept)"; fi
    done
    echo "        and $ETC, $VAR"
    if (( BAD )); then echo "Result: $BAD problem(s). Do not install."; return 1; fi
    echo "Result: ready to install. Nothing was changed."
}

# keep PATH: remembers how it was before the first install, once.
keep() {
    local f="$1" d="$BACKUP/original"
    grep -qxF -e "had $f" -e "none $f" "$d/manifest" 2>/dev/null && return 0
    if [[ -e "$f" ]]; then
        install -d -m 0755 "$d/files$(dirname "$f")"
        cp -a "$f" "$d/files$f"
        echo "had $f" >> "$d/manifest"
    else
        echo "none $f" >> "$d/manifest"
    fi
}

# newdir DIR: makes it if it is missing. `install -d -m` on one that is there
# would change its mode: polkit's rules.d is closed to others.
newdir() { [[ -d "$1" ]] || install -d -m 0755 "$1"; }

put() { # SRC DST MODE, whole or not at all (the running one keeps its inode)
    newdir "$(dirname "$2")"
    install -m "$3" "$1" "$2.new.$$"
    mv -f "$2.new.$$" "$2"
}

sync_from_user() {
    local t; tmpdir; t="$TMP"
    gather "$t"
    rm -rf "$ETC.new"
    newdir /etc/lumeos
    cp -r "$t" "$ETC.new"
    chown -R root:root "$ETC.new"; chmod -R u=rwX,go=rX "$ETC.new"
    rm -rf "$ETC"; mv "$ETC.new" "$ETC"
    install -d -m 0755 -o root -g root "$VAR"
    install -d -m 0755 -o greeter -g greeter "$VAR/_state"
    # With several accounts the first start opens on the one that installs; after that, on the last one
    # used. Written as greeter, who owns the directory: root would follow a link in there.
    runuser -u greeter -- sh -c '[ -s "$2" ] || printf "%s\n" "$1" > "$2"' sh "$U" "$VAR/_state/last-user" \
        || note "with more than one account, pick yours on the first login"
    install -d -m 0755 -o "$U" -g "$(id -gn "$U")" "$VAR/$U"
    as_user env HOME="$H" "$LIB/lume-greeter" --sync "$VAR/$U" || note "the wallpaper was not copied: the login screen will use its own"
}

install_all() {
    check || exit 1
    echo; echo "Installing..."
    if ! command -v greetd >/dev/null || ! command -v agreety >/dev/null; then
        pacman -S --needed --noconfirm greetd greetd-agreety || die "pacman could not install greetd; nothing was changed"
    fi
    id -u greeter >/dev/null 2>&1 || systemd-sysusers || true
    id -u greeter >/dev/null 2>&1 || die "the greeter account does not exist; nothing was changed"

    CHANGING=1
    install -d -m 0700 "$BACKUP"
    install -d -m 0755 "$BACKUP/original"
    if [[ ! -s "$BACKUP/original/login-manager" ]]; then
        local dm; dm="$(login_manager)"
        [[ -n "$dm" && "$dm" != greetd.service ]] || dm=sddm.service
        echo "$dm" > "$BACKUP/original/login-manager"
    fi
    local e src dst mode
    for e in "${FILES[@]}"; do
        IFS='|' read -r src dst mode <<< "$e"
        keep "$dst"
        cmp -s "$HERE/$src" "$dst" || put "$HERE/$src" "$dst" "$mode"
        chmod "$mode" "$dst"
    done
    install -m 0755 "$HERE/install-greeter.sh" "$LIB/install-greeter.sh"
    systemd-tmpfiles --create /etc/tmpfiles.d/lume-greeter.conf
    sync_from_user
    rm -f /run/lume-greeter/fails /run/lume-greeter/rescue

    systemctl daemon-reload
    systemctl enable --quiet lume-greeter-rescue.path
    # Swaps the display-manager link in one step: there is never a moment
    # with no login screen for the next boot.
    systemctl enable --quiet --force greetd.service
    [[ "$(login_manager)" == greetd.service ]] || die "greetd did not become the login screen"
    installed || die "a file is not as it should be"
    CHANGING=0
    echo
    echo "Done. Nothing changes until you restart the computer."
    echo "Way back, from any text console (Ctrl+Alt+F3):"
    echo "    sudo $LIB/install-greeter.sh --rollback && sudo reboot"
}

# installed: every file is there and is the package's own.
installed() {
    local e src dst rest
    for e in "${FILES[@]}"; do
        IFS='|' read -r src dst rest <<< "$e"
        cmp -s "$HERE/$src" "$dst" || { echo "    differs: $dst" >&2; return 1; }
    done
}

# rollback: everything as it was before the first installation. Goes on after a
# failure, says what is left and returns 1; running it again takes it up there.
rollback() {
    local d="$BACKUP/original" dm how f left=0
    set +e
    left() { echo "    not put back: $*" >&2; left=1; }
    dm="$(cat "$d/login-manager" 2>/dev/null)"
    [[ -n "$dm" ]] || dm=sddm.service
    # The login screen first: whatever fails after this, the next boot has one.
    systemctl enable --quiet --force "$dm"
    if [[ "$(login_manager)" == greetd.service || -z "$(login_manager)" ]]; then
        [[ -f "/usr/lib/systemd/system/$dm" ]] || dm=sddm.service
        ln -sfn "/usr/lib/systemd/system/$dm" "$UNITS/display-manager.service"
    fi
    [[ "$(login_manager)" == "$dm" ]] || left "the old login screen ($dm)"
    if [[ -e "$UNITS/lume-greeter-rescue.path" ]]; then
        systemctl disable --quiet --now lume-greeter-rescue.path
    fi
    rm -f "$UNITS"/*.wants/lume-greeter-rescue.path
    if [[ -f "$d/manifest" ]]; then
        while read -r how f; do
            rm -f "$f".new.*
            case "$how" in
                had) cmp -s "$d/files$f" "$f" || { cp -a "$d/files$f" "$f.new.$$" && mv -f "$f.new.$$" "$f"; }
                     cmp -s "$d/files$f" "$f" || left "$f" ;;
                none) rm -f "$f"; [[ ! -e "$f" ]] || left "$f" ;;
            esac
        done < "$d/manifest"
    fi
    rmdir "$UNITS/greetd.service.d" 2>/dev/null
    rm -rf "$ETC" "$ETC.new" "$VAR" /run/lume-greeter
    for f in "$ETC" "$ETC.new" "$VAR" /run/lume-greeter; do [[ ! -e "$f" ]] || left "$f"; done
    systemctl daemon-reload || left "systemd did not read its files again (a restart does it)"
    # The copy this may be running from: bash has read it all by now.
    (( left )) || rm -f "$LIB/install-greeter.sh"
    rmdir "$LIB" /etc/lumeos 2>/dev/null
    if (( left )); then
        echo "The login screen for the next restart: $(login_manager)." >&2
        return 1
    fi
    if [[ -d "$d" ]]; then mv "$d" "$BACKUP/undone-$(date +%Y%m%d-%H%M%S)-$$"; fi
    echo "Back to $(login_manager). It counts from the next restart."
    if systemctl is-active --quiet greetd.service; then
        echo "Restart now, and do not log out before that: until then there is no login screen to come back to."
    fi
}

main() {
if [[ "$MODE" == check ]]; then check; exit; fi
[[ $EUID -eq 0 ]] || die "run it with sudo"
case "$MODE" in
    install) install_all ;;
    sync) id -u greeter >/dev/null 2>&1 && [[ -x "$LIB/lume-greeter" ]] || die "not installed"; sync_from_user; echo "Copied." ;;
    rollback) rollback ;;
esac
}

# In a function: bash reads the whole file before it runs any of this.
main; exit
