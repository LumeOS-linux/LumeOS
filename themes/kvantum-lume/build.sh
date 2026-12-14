#!/bin/sh
# Build and install the kvantum-lume Qt6 style plugin.
# Re-run if a Qt6 upgrade breaks ABI compatibility.
set -e
cd "$(dirname "$0")"
/usr/lib/qt6/moc $(pkg-config --cflags-only-I Qt6Widgets) kvantumlume.h -o moc_kvantumlume.cpp
g++ -std=c++17 -O2 -fPIC -shared kvantumlume.cpp moc_kvantumlume.cpp -o kvantumlume.so $(pkg-config --cflags --libs Qt6Widgets)
mkdir -p "$HOME/.local/lib/qt6/plugins/styles"
cp kvantumlume.so "$HOME/.local/lib/qt6/plugins/styles/"
echo "Installed to $HOME/.local/lib/qt6/plugins/styles/kvantumlume.so"
