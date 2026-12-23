#!/usr/bin/env bash
# install.sh --with-greeter, the step alone: it hands make-package.sh all that
# it asks for, and what is missing skips the step instead of ending the install.
set -u
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
FAILED=0
t() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; FAILED=1; fi; }

mkdir -p "$T"/{assets/scripts/greeter,home,tools,prefix}
touch "$T/libdisplay-info.so.3"
printf '#!/bin/sh\n' | tee "$T/prefix/lume-comp" "$T/prefix/lume-greeter" "$T/assets/scripts/greeter/install-greeter.sh" "$T/tools/patchelf" > /dev/null
# The real one stops at a missing argument; this one says what it got.
sed -n '/^OUT=/p' "$ROOT/scripts/greeter/make-package.sh" > "$T/arguments"
cat > "$T/assets/scripts/greeter/make-package.sh" <<SH
#!/usr/bin/env bash
set -euo pipefail
$(cat "$T/arguments")
echo "\$DISPLAY_INFO" > "$T/got"
[[ ! -e "$T/refuse" ]] || exit 1
printf '#!/bin/sh\ntouch $T/installed; exit \$(cat $T/broken 2>/dev/null || echo 0)\n' > "\$OUT/install-greeter.sh"; chmod +x "\$OUT/install-greeter.sh"
SH
printf '#!/bin/sh\n[ -e %s/no-lib ] || echo "	libdisplay-info.so.3 => %s/libdisplay-info.so.3 (0x0)"\n' "$T" "$T" > "$T/tools/ldd"
printf '#!/bin/sh\nexec "$@"\n' > "$T/tools/sudo"
chmod +x "$T"/tools/* "$T"/prefix/* "$T"/assets/scripts/greeter/*

run() {
    rm -f "$T/installed" "$T/got"
    env -i PATH="$T/tools:/usr/bin:/bin" HOME="$T/home" TMPDIR="$T" ASSETS_ROOT="$T/assets" BIN_DIR="$T/prefix" bash -c '
        set -euo pipefail
        step() { :; }; warn() { echo "warn: $*"; }; err() { echo "err: $*"; }; die() { err "$*"; exit 1; }
        has_cmd() { [[ "$1" != "${NO_CMD:-}" ]] && command -v "$1" > /dev/null; }
        '"$1"'
        WORK_TMP=""
        eval "$(sed -n "/^cleanup_tmp() {/,/^trap at_exit/p; /^install_greeter() {/,/^}/p" "$0")"
        install_greeter
        echo went on
        [[ ! -e "$HOME/later-fails" ]] || false
        echo done
    ' "$ROOT/install.sh" > "$T/out" 2>&1; RC=$?
}

run ''
t "the library lume-comp uses goes along" '[[ "$(cat "$T/got" 2>/dev/null)" == "$T/libdisplay-info.so.3" && -e $T/installed ]]'
t "the install goes on after it" 'grep -q "went on" "$T/out"'
run 'NO_CMD=patchelf'
t "without patchelf the step is skipped" 'grep -q "warn: .*patchelf" "$T/out" && grep -q "went on" "$T/out" && [[ ! -e $T/got ]]'
touch "$T/no-lib"; run ''; rm "$T/no-lib"
t "without the library the step is skipped" 'grep -q "warn: .*libdisplay-info" "$T/out" && grep -q "went on" "$T/out" && [[ ! -e $T/got ]]'
touch "$T/refuse"; run ''; rm "$T/refuse"
t "a package that is refused skips the step" 'grep -q "warn: " "$T/out" && grep -q "went on" "$T/out" && [[ ! -e $T/installed ]]'
echo 1 > "$T/broken"; run ''
t "a login screen that does not install does not end the install" 'grep -q "warn: .*not installed" "$T/out" && grep -q "went on" "$T/out" && [[ -e $T/installed ]]'
rm "$T/broken"; run ''
t "an install without trouble is a success" '[[ $RC == 0 ]] && grep -q "^done" "$T/out" && ! grep -q "err: " "$T/out"'
echo 70 > "$T/broken"; run ''
t "one left half done is the last thing said, and a failure" '[[ $RC == 1 ]] && grep -q "^done" "$T/out" && tail -n1 "$T/out" | grep -q "err: .*do NOT restart"'
touch "$T/home/later-fails"; run ''; rm "$T/broken" "$T/home/later-fails"
t "also when a later step ends the install" '! grep -q "^done" "$T/out" && [[ $RC == 1 ]] && tail -n1 "$T/out" | grep -q "err: .*do NOT restart"'
t "nothing is left behind" '[[ -z "$(find "$T" -mindepth 1 -maxdepth 1 -name "tmp.*")" ]]'
exit "$FAILED"
