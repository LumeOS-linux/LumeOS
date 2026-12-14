#!/usr/bin/env bash
# install.sh — install and activate the LumeOS SDDM theme.
#
#   sudo ~/.config/hypr/sddm/install.sh
#
# What it does:
#   1. Copies lume/ to /usr/share/sddm/themes/lume
#   2. Optionally pre-creates a writable background.jpg owned by SUDO_USER so
#      scripts/wallpaper.sh can sync wallpaper changes without sudo
#   3. Copies an installed cursor theme (if present in the user's icons dir) to /usr/share/icons
#   4. Sets Current=lume in /etc/sddm.conf.d/theme.conf (backing up outside sddm.conf.d)

set -euo pipefail
[[ $EUID -eq 0 ]] || { echo "Run with sudo" >&2; exit 1; }

SRC="$(cd "$(dirname "$0")" && pwd)/lume"
DST=/usr/share/sddm/themes/lume
CONF=/etc/sddm.conf.d/theme.conf
OWNER="${SUDO_USER:-$(logname 2>/dev/null || echo root)}"
OWNER_HOME="$(getent passwd "$OWNER" | cut -d: -f6 || echo "/home/$OWNER")"
CURSOR="${LUME_CURSOR_THEME:-Adwaita}"
CURSOR_SRC="$OWNER_HOME/.local/share/icons/$CURSOR"

mkdir -p "$DST"
cp -r --no-preserve=ownership "$SRC"/. "$DST"/
chown -R root:root "$DST"

if [[ -n "${1:-}" && -f "$1" ]]; then
    cp "$1" "$DST/background.jpg"
    chown "$OWNER:$OWNER" "$DST/background.jpg"
    chmod 644 "$DST/background.jpg"
    sed -i 's/^Background=.*/Background=background.jpg/' "$DST/theme.conf"
fi

if [[ -d "$CURSOR_SRC/cursors" ]]; then
    rm -rf "/usr/share/icons/$CURSOR"
    mkdir -p "/usr/share/icons/$CURSOR"
    cp -r --no-preserve=ownership "$CURSOR_SRC/cursors" "$CURSOR_SRC/index.theme" "/usr/share/icons/$CURSOR"/
    [[ -f "$CURSOR_SRC/cursor.theme" ]] && cp --no-preserve=ownership "$CURSOR_SRC/cursor.theme" "/usr/share/icons/$CURSOR"/
    chown -R root:root "/usr/share/icons/$CURSOR"
    chmod -R a+rX "/usr/share/icons/$CURSOR"
fi

mkdir -p "$(dirname "$CONF")"
if [[ -f "$CONF" ]]; then
    cp -a "$CONF" "/etc/sddm-theme.conf.bak-$(date +%Y%m%d-%H%M%S)"
    if grep -q '^Current=' "$CONF"; then
        sed -i 's/^Current=.*/Current=lume/' "$CONF"
    else
        sed -i 's/^\[Theme\]$/[Theme]\nCurrent=lume/' "$CONF"
    fi
    if [[ -n "$CURSOR" ]]; then
        if grep -q '^CursorTheme=' "$CONF"; then
            sed -i "s/^CursorTheme=.*/CursorTheme=$CURSOR/" "$CONF"
        else
            sed -i "s/^\\[Theme\\]$/[Theme]\\nCursorTheme=$CURSOR/" "$CONF"
        fi
    fi
else
    printf '[Theme]\nCurrent=lume\nCursorTheme=%s\nCursorSize=24\n\n[General]\nDisplayServer=x11\n' "$CURSOR" > "$CONF"
fi

echo "Installed LumeOS SDDM theme to $DST"
cat "$CONF"
