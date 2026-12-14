#!/bin/sh
# Build and install adw-speed.so into ~/.local/lib/adw-speed.so.
set -e
cd "$(dirname "$0")"
mkdir -p "$HOME/.local/lib"
cc -O2 -Wall -Wextra -fPIC -shared -o adw-speed.so adw-speed.c -ldl
install -m 0644 adw-speed.so "$HOME/.local/lib/adw-speed.so"
echo "Installed: $HOME/.local/lib/adw-speed.so"
