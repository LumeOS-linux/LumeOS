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

LUME_COMP_SRC="${LUME_COMP_BIN:-$REAL_HOME/.local/bin/lume-comp}"
LUME_GREETER_SRC="${LUME_GREETER_BIN:-$REAL_HOME/.local/bin/lume-greeter}"

[[ -x "$LUME_COMP_SRC" ]] || { echo "Missing lume-comp binary at $LUME_COMP_SRC" >&2; exit 1; }
[[ -x "$LUME_GREETER_SRC" ]] || { echo "Missing lume-greeter binary at $LUME_GREETER_SRC" >&2; exit 1; }

# Ensure dedicated unprivileged greeter user exists (in video/input/render groups for DRM).
if ! id -u greeter >/dev/null 2>&1; then
    useradd -M -G video,input,render -s /usr/bin/nologin greeter
else
    usermod -a -G video,input,render greeter 2>/dev/null || true
fi

install -d -m 0755 /etc/greetd /etc/lumeos /var/cache/lume-greeter
chown greeter:greeter /var/cache/lume-greeter

install -m 0755 "$LUME_COMP_SRC" /usr/local/bin/lume-comp
install -m 0755 "$LUME_GREETER_SRC" /usr/local/bin/lume-greeter
install -m 0755 "$SCRIPT_DIR/lume-greeter-session" /usr/local/bin/lume-greeter-session
install -m 0644 "$SCRIPT_DIR/config.toml" /etc/greetd/config.toml

# Mirror user's saved monitor layout & wallpaper so the login screen matches desktop from frame 1.
if [[ -f "$REAL_HOME/.config/cosmic/com.system76.CosmicComp/v1/outputs" ]]; then
    install -m 0644 "$REAL_HOME/.config/cosmic/com.system76.CosmicComp/v1/outputs" /etc/lumeos/outputs.ron
fi

WALL_PATH=""
if [[ -f "$REAL_HOME/.config/lumeos/settings.json" ]] && command -v python3 >/dev/null 2>&1; then
    WALL_PATH="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d.get("wallpaper","") or "")' "$REAL_HOME/.config/lumeos/settings.json" 2>/dev/null || true)"
fi
if [[ -n "$WALL_PATH" && -f "$WALL_PATH" ]]; then
    install -m 0644 "$WALL_PATH" /etc/lumeos/greeter-wallpaper
fi

if systemctl is-enabled sddm.service >/dev/null 2>&1; then
    systemctl disable sddm.service
fi
systemctl enable greetd.service

echo "Installed lume-greeter + greetd successfully."
echo "To roll back at any time: sudo $0 --rollback"
