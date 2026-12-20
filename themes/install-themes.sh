#!/usr/bin/env bash
# install-themes.sh — idempotently install LumeOS GTK, Qt, Kvantum, XSettings,
# and environment.d theme configurations into the current user's home directory.
#
# By default, files are copied so release tarball installs (--from-release)
# never leave dangling symlinks into a temporary extraction directory.
# Pass --symlink to symlink from a local git checkout instead.
set -euo pipefail

USE_SYMLINK=0
for arg in "$@"; do
    case "$arg" in
        --symlink) USE_SYMLINK=1 ;;
        -h|--help)
            cat <<'EOF'
Usage: install-themes.sh [--symlink]

Copies LumeOS GTK, Qt, Kvantum, XSettings, environment.d, and helper theme
files into $HOME. Pass --symlink to create symlinks into the repository
checkout instead (intended for local development).
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 2
            ;;
    esac
done

THEMES_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$THEMES_DIR/.." && pwd)"
STAMP="$(date +%Y%m%d-%H%M%S)"

install_path() {
    local src="$1" dst="$2" mode="${3:-}"
    mkdir -p "$(dirname "$dst")"

    if ((USE_SYMLINK)); then
        if [[ -L "$dst" ]]; then
            if [[ "$(readlink "$dst")" == "$src" ]]; then
                echo "unchanged: $dst"
                return 0
            fi
            rm -f "$dst"
        elif [[ -e "$dst" ]]; then
            mv "$dst" "${dst}.bak-${STAMP}"
        fi
        ln -s "$src" "$dst"
        echo "linked: $dst -> $src"
        return 0
    fi

    # Default copy mode: replace any prior symlink (including dangling ones)
    # with real files so themes survive temp-directory cleanup.
    if [[ -L "$dst" ]]; then
        rm -f "$dst"
    fi

    if [[ -d "$src" ]]; then
        if [[ -e "$dst" && ! -d "$dst" ]]; then
            mv "$dst" "${dst}.bak-${STAMP}"
        fi
        mkdir -p "$dst"
        cp -a "$src"/. "$dst"/
        echo "copied: $dst"
    else
        if [[ -d "$dst" ]]; then
            mv "$dst" "${dst}.bak-${STAMP}"
        elif [[ -f "$dst" ]] && cmp -s "$src" "$dst"; then
            if [[ -n "$mode" ]]; then
                chmod "$mode" "$dst"
            fi
            echo "unchanged: $dst"
            return 0
        fi
        if [[ -n "$mode" ]]; then
            install -Dm"$mode" "$src" "$dst"
        else
            cp -a "$src" "$dst"
        fi
        echo "copied: $dst"
    fi
}

# Install config directories.
for d in gtk-4.0 gtk-3.0 xsettingsd Kvantum qt6ct; do
    [[ -d "$THEMES_DIR/$d" ]] && install_path "$THEMES_DIR/$d" "$HOME/.config/$d"
done

# Install environment.d snippets.
for f in "$THEMES_DIR"/environment.d/*.conf; do
    [[ -f "$f" ]] && install_path "$f" "$HOME/.config/environment.d/$(basename "$f")" 644
done

# Ensure LumeOS config directory exists.
mkdir -p "$HOME/.config/lumeos"

# Install helper scripts from scripts/ into ~/.local/bin.
for bin in toggle-theme lume-accent-sync; do
    if [[ -f "$ROOT_DIR/scripts/$bin" ]]; then
        install_path "$ROOT_DIR/scripts/$bin" "$HOME/.local/bin/$bin" 755
    fi
done

# Install accent-sync systemd units from systemd/ if present.
for unit in lume-accent-sync.service lume-accent-sync.path; do
    if [[ -f "$ROOT_DIR/systemd/$unit" ]]; then
        install_path "$ROOT_DIR/systemd/$unit" "$HOME/.config/systemd/user/$unit" 644
    fi
done

if command -v systemctl >/dev/null 2>&1 && systemctl --user status >/dev/null 2>&1; then
    systemctl --user daemon-reload
    if [[ -e "$HOME/.config/systemd/user/lume-accent-sync.path" ]]; then
        systemctl --user enable --now lume-accent-sync.path || true
    fi
fi

echo "LumeOS themes installed."
