#!/bin/sh
# Rebuild hyprbars with the local LumeOS patch (opposite-side button, icon_always,
# vector glyphs, and rounded traffic-light titlebar buttons) and install to
# ~/.local/lib/hyprland/libhyprbars.so. Re-run after updating Hyprland:
#   ~/.config/hypr/plugins/build-hyprbars.sh [commit]
set -eu
COMMIT=${1:-2e03a09a92ba8b0adcd2840a69d84ffc2174b886}
HERE=$(cd "$(dirname "$0")" && pwd)
SO="$HOME/.local/lib/hyprland/libhyprbars.so"
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
git clone -q https://github.com/hyprwm/hyprland-plugins.git "$W/src"
git -C "$W/src" checkout -q "$COMMIT"
git -C "$W/src" apply "$HERE/hyprbars-opposite-button.patch"
nice -n 10 make -C "$W/src/hyprbars" all
mkdir -p "$(dirname "$SO")"
# Atomic install: avoid hot-reloading plugins in a live session; takes effect on next login.
install -m755 "$W/src/hyprbars/hyprbars.so" "$SO.new"
mv -f "$SO.new" "$SO"
echo "Installed to $SO; log out and back in to load."
