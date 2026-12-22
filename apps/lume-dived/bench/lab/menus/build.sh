#!/bin/sh
# build.sh <folder>: the programs, and beside them the Qt and the GTK 4 a machine may lack. In the box the folder is /usr/local, of root.
set -e; cd "$(dirname "$0")"; out=$1; mkdir -p "$out/bin" "$out/lib" "$out/plugins"
cc -O1 gtk.c -o "$out/bin/bench-menu-gtk" $(pkg-config --cflags --libs gtk+-3.0) -Wl,-rpath,/usr/lib -Wno-deprecated-declarations
cc -O1 gtk4.c -o "$out/bin/bench-menu-gtk4" $(pkg-config --cflags --libs gtk4) -Wl,--disable-new-dtags,-rpath,/usr/local/lib
cc -O1 twins.c -o "$out/bin/bench-menu-twins" $(pkg-config --cflags --libs gtk+-3.0) -Wno-deprecated-declarations
cc -O1 opens.c -o "$out/bin/bench-menu-opens" $(pkg-config --cflags --libs gtk+-3.0) -Wno-deprecated-declarations
cc -O1 blind.c -o "$out/bin/bench-blind" $(pkg-config --cflags --libs gtk+-3.0) -Wno-deprecated-declarations
c++ -std=c++17 -fPIC -O1 qt.cpp -o "$out/bin/bench-menu-qt" $(pkg-config --cflags --libs Qt6Widgets) -Wl,--disable-new-dtags,-rpath,/usr/local/lib
cc -O1 opens4.c -o "$out/bin/bench-menu-opens4" $(pkg-config --cflags --libs gtk4) -Wl,--disable-new-dtags,-rpath,/usr/local/lib
c++ -std=c++17 -fPIC -O1 opens.cpp -o "$out/bin/bench-menu-opensqt" $(pkg-config --cflags --libs Qt6Widgets) -Wl,--disable-new-dtags,-rpath,/usr/local/lib
cc -O1 flow.c -o "$out/bin/bench-menu-flow" $(pkg-config --cflags --libs gtk+-3.0) -Wno-deprecated-declarations
cc -O1 fake.c -o "$out/bin/bench-menu-fake" $(pkg-config --cflags --libs gtk+-3.0) -Wno-deprecated-declarations
c++ -std=c++17 -fPIC -O1 fake.cpp -o "$out/bin/bench-menu-fakeqt" $(pkg-config --cflags --libs Qt6Widgets) -Wl,--disable-new-dtags,-rpath,/usr/local/lib
for p in two pad long fields; do
  cc -O1 $p.c -o "$out/bin/bench-menu-$p" $(pkg-config --cflags --libs gtk+-3.0) -Wno-deprecated-declarations
  cc -O1 ${p}4.c -o "$out/bin/bench-menu-${p}4" $(pkg-config --cflags --libs gtk4) -Wl,--disable-new-dtags,-rpath,/usr/local/lib
  c++ -std=c++17 -fPIC -O1 $p.cpp -o "$out/bin/bench-menu-${p}qt" $(pkg-config --cflags --libs Qt6Widgets) -Wl,--disable-new-dtags,-rpath,/usr/local/lib
done
q=$(pkg-config --variable=plugindir Qt6Core 2>/dev/null || true); [ -d "$q" ] || q=/usr/lib/qt6/plugins
for p in platforms/libqwayland.so platforms/libqwayland-generic.so wayland-shell-integration/libxdg-shell.so; do [ -e "$q/$p" ] && install -D "$q/$p" "$out/plugins/$p"; done
printf '[Paths]\nPrefix=/usr/local\nPlugins=plugins\n' > "$out/bin/qt.conf"
ldd "$out/bin/bench-menu-qt" "$out/bin/bench-menu-gtk4" $(find "$out/plugins" -name '*.so') | awk '$3 ~ /^\/usr\/lib/ {print $3}' | sort -u | grep -vE '/(ld-linux|lib(c|m|dl|rt|pthread|stdc\+\+|gcc_s|GL|EGL|GLX|GLdispatch|OpenGL|drm|gbm|wayland-[a-z]+)\.so)' | xargs -I{} cp -L {} "$out/lib/"
