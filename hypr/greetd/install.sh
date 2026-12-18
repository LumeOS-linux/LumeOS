#!/usr/bin/env bash
# install.sh — install the LumeOS greetd greeter (minimal Hyprland + Quickshell).
#
#   sudo ~/.config/hypr/greetd/install.sh           install/update without switching DM
#   sudo ~/.config/hypr/greetd/install.sh --enable  install and switch from SDDM to greetd
#   sudo ~/.config/hypr/greetd/revert.sh            switch back to SDDM
set -euo pipefail
[[ $EUID -eq 0 ]] || { echo "Run with sudo" >&2; exit 1; }

ENABLE=0
[[ ${1:-} == --enable ]] && ENABLE=1

SRC="$(cd "$(dirname "$0")" && pwd)"
OWNER="${SUDO_USER:-$(logname 2>/dev/null || echo root)}"
OWNER_HOME="$(getent passwd "$OWNER" | cut -d: -f6 || echo "/home/$OWNER")"
DST=/usr/share/lume-greeter
STATE=/var/cache/lume-greeter
STAMP=$(date +%Y%m%d-%H%M%S)

echo "== 1. packages"
if command -v pacman >/dev/null 2>&1; then
    pacman -S --needed --noconfirm greetd greetd-agreety
fi

echo "== 2. files in $DST"
mkdir -p "$DST/qs" "$DST/config"
install -m 755 "$SRC/lume-greeter" "$DST/lume-greeter"
install -m 644 "$SRC/hyprland.lua" "$DST/hyprland.lua"
install -m 644 "$SRC/qs/shell.qml" "$SRC/qs/ScreenView.qml" "$DST/qs/"
if [[ -f "$OWNER_HOME/.config/hypr/monitors.lua" ]]; then
    install -m 644 "$OWNER_HOME/.config/hypr/monitors.lua" "$DST/monitors.lua"
fi
if [[ -f /usr/share/sddm/themes/lume/background.jpg ]]; then
    cp /usr/share/sddm/themes/lume/background.jpg "$DST/qs/background.jpg"
    chown "$OWNER:$OWNER" "$DST/qs/background.jpg"
    chmod 644 "$DST/qs/background.jpg"
fi
chown -R root:root "$DST"
if [[ -f "$DST/qs/background.jpg" ]]; then
    chown "$OWNER:$OWNER" "$DST/qs/background.jpg"
fi

GREETER_USER=""
for candidate in greeter _greetd; do
    if getent passwd "$candidate" >/dev/null 2>&1 || grep -q "^${candidate}:" /etc/passwd; then
        GREETER_USER="$candidate"
        break
    fi
done
if [[ -z "$GREETER_USER" ]]; then
    echo "Error: greetd user (greeter or _greetd) not found in /etc/passwd. Is greetd installed?" >&2
    exit 1
fi
GREETER_GROUP="$(id -gn "$GREETER_USER" 2>/dev/null || echo "$GREETER_USER")"

echo "== 3. state in $STATE (owner: $GREETER_USER:$GREETER_GROUP)"
mkdir -p "$STATE"
chown "$GREETER_USER:$GREETER_GROUP" "$STATE"
chmod 700 "$STATE"

echo "== 4. /etc/greetd/config.toml"
if [[ -f /etc/greetd/config.toml ]] && ! grep -q lume-greeter /etc/greetd/config.toml; then
    cp -a /etc/greetd/config.toml "/etc/greetd/config.toml.bak-$STAMP"
fi
cat > /etc/greetd/config.toml <<EOF
# LumeOS greetd greeter
[terminal]
vt = 1

[general]
source_profile = false

[default_session]
command = "/usr/share/lume-greeter/lume-greeter"
user = "${GREETER_USER}"
EOF

echo "== 5. greetd PAM (gnome-keyring)"
PAM=/etc/pam.d/greetd
if [[ -f "$PAM" ]] && ! grep -q pam_gnome_keyring "$PAM"; then
    cp -a "$PAM" "/etc/pam.d-greetd.bak-$STAMP"
    if [[ -f /etc/pam.d/system-local-login ]]; then
        cat > "$PAM" <<'EOF'
#%PAM-1.0

auth       required     pam_securetty.so
auth       requisite    pam_nologin.so
auth       include      system-local-login
-auth      optional     pam_gnome_keyring.so
account    include      system-local-login
password   include      system-local-login
-password  optional     pam_gnome_keyring.so    use_authtok
session    include      system-local-login
-session   optional     pam_gnome_keyring.so    auto_start
EOF
    else
        # Non-Arch distro (no /etc/pam.d/system-local-login): preserve the
        # distro's existing PAM stack and idempotently append gnome-keyring.
        [[ -s "$PAM" && -n "$(tail -c1 "$PAM")" ]] && printf '\n' >> "$PAM"
        cat >> "$PAM" <<'EOF'

# Added by LumeOS greetd installer (gnome-keyring unlock)
-auth      optional     pam_gnome_keyring.so
-password  optional     pam_gnome_keyring.so    use_authtok
-session   optional     pam_gnome_keyring.so    auto_start
EOF
    fi
fi
systemctl daemon-reload

if ((ENABLE)); then
    echo "== 6. switching SDDM -> greetd"
    systemctl disable sddm.service 2>/dev/null || true
    systemctl enable greetd.service
    echo "Done: active on next boot. Emergency revert: Ctrl+Alt+F2 and sudo $SRC/revert.sh"
else
    echo "Installed without changing active display manager. To switch: sudo $0 --enable"
fi
