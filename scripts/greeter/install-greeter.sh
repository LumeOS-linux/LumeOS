#!/usr/bin/env bash
# Install or roll back LumeOS greetd + lume-greeter (run with sudo).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
REAL_USER="${SUDO_USER:-$USER}"
REAL_HOME="$(getent passwd "$REAL_USER" | cut -d: -f6)"

if [[ "${1:-}" == "--rollback" || "${1:-}" == "--uninstall" ]]; then
    echo "Rolling back from greetd to sddm..."
    systemctl disable greetd.service 2>/dev/null || true
    if systemctl list-unit-files sddm.service >/dev/null 2>&1; then
        systemctl enable sddm.service
        echo "Enabled sddm.service. Reboot or switch DM to apply."
    fi
    exit 0
fi

if [[ $EUID -ne 0 ]]; then
    echo "Please run as root (e.g. sudo $0)" >&2
    exit 1
fi

command -v greetd >/dev/null 2>&1 || {
    echo "greetd is not installed. Install it first: pacman -S greetd" >&2
    exit 1
}

_resolve_src() {
    local override="$1" name="$2" c
    local candidates=()
    if [[ $EUID -eq 0 ]]; then
        candidates=("$override" "/usr/local/bin/$name" "/usr/bin/$name")
        if [[ -n "$REAL_HOME" ]]; then
            candidates+=("$REAL_HOME/.local/bin/$name")
        fi
    else
        candidates=("$override")
        if [[ -n "$REAL_HOME" ]]; then
            candidates+=("$REAL_HOME/.local/bin/$name")
        fi
        candidates+=("/usr/local/bin/$name" "/usr/bin/$name")
    fi
    for c in "${candidates[@]}"; do
        if [[ -n "$c" && -x "$c" ]]; then
            printf '%s\n' "$c"
            return 0
        fi
    done
    return 1
}

LUME_COMP_SRC="$(_resolve_src "${LUME_COMP_BIN:-}" lume-comp)" || {
    echo "Missing lume-comp binary (checked /usr/local/bin, /usr/bin, ~/.local/bin)" >&2
    exit 1
}
LUME_GREETER_SRC="$(_resolve_src "${LUME_GREETER_BIN:-}" lume-greeter)" || {
    echo "Missing lume-greeter binary (checked /usr/local/bin, /usr/bin, ~/.local/bin)" >&2
    exit 1
}

# Ensure dedicated unprivileged greeter user exists (in video/input/render/seat groups for DRM).
_groups="video,input,render"
if getent group seat >/dev/null 2>&1; then
    _groups="${_groups},seat"
fi
if ! id -u greeter >/dev/null 2>&1; then
    useradd -M -G "$_groups" -s /usr/bin/nologin greeter
else
    usermod -a -G "$_groups" greeter 2>/dev/null || true
fi

install -d -m 0755 /etc/greetd /etc/lumeos /usr/share/lumeos /usr/share/wayland-sessions \
    /var/cache/lume-greeter /var/cache/lume-greeter/config /var/cache/lume-greeter/cache /var/cache/lume-greeter/state
chown -R greeter:greeter /var/cache/lume-greeter

if [[ ! "$LUME_COMP_SRC" -ef /usr/local/bin/lume-comp ]]; then
    install -m 0755 "$LUME_COMP_SRC" /usr/local/bin/lume-comp
fi
if [[ ! "$LUME_GREETER_SRC" -ef /usr/local/bin/lume-greeter ]]; then
    install -m 0755 "$LUME_GREETER_SRC" /usr/local/bin/lume-greeter
fi
install -m 0755 "$SCRIPT_DIR/lume-greeter-session" /usr/local/bin/lume-greeter-session
install -m 0644 "$SCRIPT_DIR/config.toml" /etc/greetd/config.toml

# Ensure the LumeOS (lume-comp) Wayland session is registered for greetd login.
if [[ -f "$REPO_ROOT/scripts/lume-session-comp" && ! -x /usr/local/bin/lume-session-comp ]]; then
    install -m 0755 "$REPO_ROOT/scripts/lume-session-comp" /usr/local/bin/lume-session-comp
fi
if [[ ! -f /usr/share/wayland-sessions/lumeos-comp.desktop ]]; then
    cat > /usr/share/wayland-sessions/lumeos-comp.desktop <<'EOF'
[Desktop Entry]
Name=LumeOS (lume-comp)
Comment=LumeOS native Rust Wayland desktop (zero Hyprland)
Exec=/usr/local/bin/lume-session-comp
Type=Application
DesktopNames=LumeOS
EOF
    chmod 0644 /usr/share/wayland-sessions/lumeos-comp.desktop
fi

# Mirror user's saved monitor layout & wallpaper so the login screen matches desktop from frame 1.
if [[ -f "$REAL_HOME/.config/cosmic/com.system76.CosmicComp/v1/outputs" ]]; then
    install -m 0644 "$REAL_HOME/.config/cosmic/com.system76.CosmicComp/v1/outputs" /etc/lumeos/outputs.ron
fi

WALL_PATH=""
if [[ -f "$REAL_HOME/.config/lumeos/settings.json" ]] && command -v python3 >/dev/null 2>&1; then
    WALL_PATH="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("wallpaper","") or "")' "$REAL_HOME/.config/lumeos/settings.json" 2>/dev/null || true)"
fi
if [[ -z "$WALL_PATH" || ! -f "$WALL_PATH" ]]; then
    for _wp in /usr/share/lumeos/wallpaper.jpg /usr/share/lumeos/wallpaper.png "$REPO_ROOT/assets/wallpapers/lume-default.jpg"; do
        if [[ -f "$_wp" ]]; then
            WALL_PATH="$_wp"
            break
        fi
    done
fi
if [[ -n "$WALL_PATH" && -f "$WALL_PATH" ]]; then
    install -m 0644 "$WALL_PATH" /etc/lumeos/greeter-wallpaper
fi

if systemctl is-enabled sddm.service >/dev/null 2>&1; then
    systemctl disable sddm.service
fi
systemctl set-default graphical.target >/dev/null 2>&1 || true
systemctl enable greetd.service

echo "Installed lume-greeter + greetd successfully."
echo "To roll back at any time: sudo $0 --rollback"
