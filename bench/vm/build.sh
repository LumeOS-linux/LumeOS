#!/usr/bin/env bash
# bench/vm/build.sh: compile Wayland benchmark helpers on the VM.
set -euo pipefail
DIR="${1:-$(cd "$(dirname "$0")" && pwd)}"
cd "$DIR"
P=/usr/share/wayland-protocols

gen() {
  wayland-scanner client-header "$1" "$2.h"
  wayland-scanner private-code "$1" "$2.c"
}

gen "$P/stable/xdg-shell/xdg-shell.xml" xdg-shell
gen "$P/unstable/xdg-decoration/xdg-decoration-unstable-v1.xml" xdg-decoration
gen "$P/staging/ext-image-capture-source/ext-image-capture-source-v1.xml" source
gen "$P/staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml" copy
gen "$P/staging/ext-foreign-toplevel-list/ext-foreign-toplevel-list-v1.xml" ftl

gcc -O2 -Wall -Wno-unused-parameter -o window window.c xdg-shell.c xdg-decoration.c -lwayland-client
gcc -O2 -Wall -Wno-unused-parameter -o page page.c xdg-shell.c xdg-decoration.c -lwayland-client
gcc -O3 -march=native -Wall -Wno-unused-parameter -o frames frames.c source.c copy.c ftl.c -lwayland-client
ls -la window page frames
