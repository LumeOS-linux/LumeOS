#!/bin/sh
# Build lume-decor against the installed Hyprland headers.
#   plugins/lume-decor/build.sh             installs to ~/.local/lib/hyprland/liblume-decor.so
#   plugins/lume-decor/build.sh <output>    writes to a custom path
# Re-run after upgrading Hyprland; takes effect on the next login.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${1:-$HOME/.local/lib/hyprland/liblume-decor.so}
mkdir -p "$(dirname "$OUT")"
# shellcheck disable=SC2046
nice -n 10 g++ -shared -fPIC -std=c++2b -O2 -Wall -Wno-c++11-narrowing --no-gnu-unique \
    $(pkg-config --cflags hyprland hyprgraphics pixman-1 libdrm libinput libudev wayland-server xkbcommon cairo) \
    "$HERE/main.cpp" "$HERE/icons.cpp" -o "$OUT.new" \
    $(pkg-config --libs hyprgraphics cairo)
mv -f "$OUT.new" "$OUT"
echo "Installed to $OUT"
