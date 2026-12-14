#!/bin/sh
# Build lume-winanim against the installed Hyprland headers.
#   plugins/lume-winanim/build.sh             installs to ~/.local/lib/hyprland/liblume-winanim.so
#   plugins/lume-winanim/build.sh <output>    writes to a custom path
# Re-run after upgrading Hyprland; takes effect on the next login.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${1:-$HOME/.local/lib/hyprland/liblume-winanim.so}
mkdir -p "$(dirname "$OUT")"
# shellcheck disable=SC2046
nice -n 10 g++ -shared -fPIC -std=c++2b -O2 -Wall --no-gnu-unique \
    $(pkg-config --cflags hyprland hyprgraphics pixman-1 libdrm libinput libudev wayland-server xkbcommon) \
    "$HERE/main.cpp" -o "$OUT.new" \
    $(pkg-config --libs hyprgraphics)
mv -f "$OUT.new" "$OUT"
echo "Installed to $OUT"
