#!/usr/bin/env bash
# lume-greeter-session in a sandbox, with stand-ins for lume-comp and agreety:
# no way through it may end without a login.
set -uo pipefail
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
S="$ROOT/scripts/greeter/lume-greeter-session"
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
FAIL=0
t() { if eval "$2"; then echo "[PASS] $1"; else echo "[FAIL] $1"; FAIL=1; fi; }
reset() { rm -rf "$T"/{lib,etc,state,run,bin,keep}; mkdir -p "$T"/{lib,etc,state,run,bin,keep}
    printf '#!/bin/sh\necho "agreety $*" > %s/text\n' "$T" > "$T/bin/agreety"; chmod +x "$T/bin/agreety"; rm -f "$T/text" "$T/env"; }
comp() { printf '#!/bin/bash\nenv > %s/env\ncp -r "$XDG_CONFIG_HOME" %s/run/seen\n%s\n' "$T" "$T" "$1" > "$T/lib/lume-comp"; chmod +x "$T/lib/lume-comp"; }
run() { env -i PATH="$T/bin:/usr/bin" XDG_RUNTIME_DIR="$T/run" LUME_GREETER_LIB="$T/lib" LUME_GREETER_ETC="$T/etc" LUME_GREETER_STATE="$T/state" \
    LUME_GREETER_DRM="$T/drm" LUME_GREETER_SCREEN_SECS=1 LUME_GREETER_KEEP="$T/keep" LUME_GREETER_READY_SECS=1 timeout 15 bash "$S" > "$T/out" 2>&1; RC=$?; }

reset; comp 'echo login > "$LUME_GREETER_READY"; exit 0'; date +%s > "$T/state/fails"; run
t "a login ends 0 and forgets the failures" '[[ $RC == 0 && ! -e $T/state/fails && ! -e $T/text ]]'

reset; comp 'touch "$LUME_GREETER_READY"; exit 1'
run; t "1st crash: greetd tries again" '[[ $RC == 1 && ! -e $T/text ]]'
rm -rf "$T/run/seen"; run; t "2nd crash: greetd tries again" '[[ $RC == 1 && ! -e $T/text ]]'
rm -rf "$T/run/seen"; run; t "3rd crash: SDDM is asked for and the text login is up" '[[ -e $T/state/rescue && -s $T/text ]]'
rm -f "$T/text"; run; t "after that the text login comes at once" '[[ -s $T/text ]]'
printf '%s\n' 1000 1001 1002 > "$T/state/fails"; rm -f "$T/text"; rm -rf "$T/run/seen"; run
t "old failures do not count" '[[ $RC == 1 && ! -e $T/text ]]'

reset; comp 'trap "" TERM; sleep 30'; run
t "a login screen that never shows up is stopped, and is a failure" '[[ $RC == 1 && $(wc -l < $T/state/fails) == 1 ]]'
reset; comp 'exit 0'; run
t "leaving with 0 but no login is a failure too" '[[ $RC == 1 && -s $T/state/fails ]]'
screens() { rm -rf "$T/drm"; for s in "$@"; do mkdir -p "$T/drm/card0-$s"; echo "${s##*-}" > "$T/drm/card0-$s/status"; done; }
reset; comp 'exit 1'; screens A-disconnected B-disconnected Writeback-1-unknown; run; run; run; run
t "with no screen connected it keeps trying, and gives up on nothing" '[[ $RC == 1 && ! -e $T/state/fails && ! -e $T/text && ! -e $T/state/rescue ]]'
for other in connected unknown; do reset; comp 'exit 1'; screens A-disconnected B-$other; run
    t "with one $other it is a failure" '[[ $RC == 1 && $(wc -l < $T/state/fails) == 1 ]]'; done
rm -rf "$T/drm"
reset; run; run; run
t "no lume-comp at all ends in the text login" '[[ -s $T/text ]]'
reset; chmod 555 "$T/state"; comp 'exit 1'; run
t "a failure that cannot be counted goes straight to the text login" '[[ -s $T/text ]]'; chmod 755 "$T/state"

if command -v xkbcli >/dev/null; then
    reset; comp 'echo login > "$LUME_GREETER_READY"'; mkdir -p "$T/etc/xkb/symbols"
    printf 'xkb_symbols "backslash_p" {\n include "br"\n key <AD10> { [ p, P, backslash, bar ] };\n};\n' > "$T/etc/xkb/symbols/custom"
    printf 'custom\nbackslash_p\npc105\n\n' > "$T/etc/keyboard"; run
    t "the user's own layout is used" 'grep -q "layout: \"custom\", variant: \"backslash_p\"" $T/run/seen/cosmic/com.system76.CosmicComp/v1/xkb_config && ! grep -q NOTICE $T/env'
    rm "$T/etc/xkb/symbols/custom"; rm -rf "$T/run/seen"; run
    t "without its file: br-abnt2, and the screen says so" 'grep -q "model: \"abnt2\", layout: \"br\"" $T/run/seen/cosmic/com.system76.CosmicComp/v1/xkb_config && grep -q "NOTICE=Your keyboard" $T/env'
    printf 'broken {' > "$T/etc/xkb/symbols/custom"; rm -rf "$T/run/seen"; run
    t "with a broken file: br-abnt2 too" 'grep -q "layout: \"br\"" $T/run/seen/cosmic/com.system76.CosmicComp/v1/xkb_config'
    printf 'us\n\npc105\n\n' > "$T/etc/keyboard"; rm -rf "$T/run/seen"; run
    t "a plain us keyboard" 'grep -q "layout: \"us\", variant: \"\"" $T/run/seen/cosmic/com.system76.CosmicComp/v1/xkb_config && ! grep -q NOTICE $T/env'
else echo "[SKIP] keyboard: no xkbcli"; fi

L="$ROOT/scripts/greeter/lume-login-session"
mkdir -p "$T/home"; printf 'export FROM_PROFILE=yes\n' > "$T/home/.zprofile"; cp "$T/home/.zprofile" "$T/home/.bash_profile"
for sh in /bin/bash /usr/bin/zsh; do [[ -x $sh ]] || continue
    env -i HOME="$T/home" SHELL=$sh PATH=/usr/bin TERM=linux USER="$(id -un)" sh "$L" /usr/bin/env "A=b c"
    t "the session has the profile of ${sh##*/}, whole arguments and no TERM" 'grep -qx FROM_PROFILE=yes $T/home/.local/state/lumeos/login-session.log && grep -qx "A=b c" $T/home/.local/state/lumeos/login-session.log && ! grep -q ^TERM= $T/home/.local/state/lumeos/login-session.log'
done
exit $FAIL
