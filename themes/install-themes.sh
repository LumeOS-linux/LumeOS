#!/usr/bin/env bash
# install-themes.sh — idempotently install LumeOS GTK, Qt, Kvantum, XSettings,
# and environment.d theme configurations into the current user's home directory.
set -euo pipefail

THEMES_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$THEMES_DIR/.." && pwd)"

link_path() {
    local src="$1" dst="$2"
    mkdir -p "$(dirname "$dst")"
    if [[ -L "$dst" ]]; then
        if [[ "$(readlink "$dst")" == "$src" ]]; then
            echo "unchanged: $dst"
            return 0
        fi
        rm -f "$dst"
    elif [[ -e "$dst" ]]; then
        mv "$dst" "${dst}.bak-$(date +%Y%m%d-%H%M%S)"
    fi
    ln -s "$src" "$dst"
    echo "linked: $dst -> $src"
}

# Link config directories (preserves symlinks on atomic renames inside them).
for d in gtk-4.0 gtk-3.0 xsettingsd Kvantum qt6ct; do
    [[ -d "$THEMES_DIR/$d" ]] && link_path "$THEMES_DIR/$d" "$HOME/.config/$d"
done

# Link environment.d snippets.
for f in "$THEMES_DIR"/environment.d/*.conf; do
    [[ -f "$f" ]] && link_path "$f" "$HOME/.config/environment.d/$(basename "$f")"
done

# Ensure LumeOS config directory exists.
mkdir -p "$HOME/.config/lumeos"

# Link helper scripts from repo scripts/ into ~/.local/bin.
for bin in toggle-theme lume-accent-sync; do
    if [[ -f "$ROOT_DIR/scripts/$bin" ]]; then
        link_path "$ROOT_DIR/scripts/$bin" "$HOME/.local/bin/$bin"
    fi
done

# Link accent-sync systemd units from repo systemd/ if present.
for unit in lume-accent-sync.service lume-accent-sync.path; do
    if [[ -f "$ROOT_DIR/systemd/$unit" ]]; then
        link_path "$ROOT_DIR/systemd/$unit" "$HOME/.config/systemd/user/$unit"
    fi
done

if command -v systemctl >/dev/null 2>&1 && systemctl --user status >/dev/null 2>&1; then
    systemctl --user daemon-reload
    if [[ -e "$HOME/.config/systemd/user/lume-accent-sync.path" ]]; then
        systemctl --user enable --now lume-accent-sync.path || true
    fi
fi

echo "LumeOS themes installed."
