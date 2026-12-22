#!/usr/bin/env bash
# Tests of scripts/lume-clip-store with a `cliphist` that only counts. Nothing of the session is touched.
set -euo pipefail

REPO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
SCRIPT="${CLIP_STORE:-$REPO_ROOT/scripts/lume-clip-store}"
BOX=$(mktemp -d "${TMPDIR:-/tmp}/lume-clip-store-test.XXXXXX")
trap 'rm -rf "$BOX"' EXIT
mkdir -p "$BOX/bin" "$BOX/run" "$BOX/kept"
export PATH="$BOX/bin:$PATH" XDG_RUNTIME_DIR="$BOX/run"
cat > "$BOX/bin/cliphist" <<EOF
#!/usr/bin/env bash
[[ "\$*" == store ]] || { echo "\$*" > "$BOX/odd"; exit 1; }
f=\$(mktemp "$BOX/kept/XXXXXXXX"); cat > "\$f"
[[ -z "\${CLIPBOARD_STATE:-}" ]] || echo "\$CLIPBOARD_STATE" >> "$BOX/states"
EOF
chmod +x "$BOX/bin/cliphist"

NOTICE="$BOX/run/lume-dive-copies"
failed=0
ok() { echo "[OK] $1"; }
no() { echo "[FAIL] $1" >&2; failed=1; }
now() { date +%s%3N; }
scene() { printf '{"type":"excalidraw/clipboard","elements":[{"id":"%s","text":"cora\\u00e7\\u00e3o"}],"files":{}}' "$1"; }
sum() { scene "$1" | sha256sum | cut -d' ' -f1; }
tell() { printf '%s\n' "$@" > "$NOTICE.new"; mv "$NOTICE.new" "$NOTICE"; }
kept() { local n=0 f; for f in "$BOX"/kept/*; do [[ -f $f ]] && cmp -s "$f" <("$@") && n=$((n + 1)); done; echo "$n"; }
is() { local want=$1 what=$2; shift 2; [[ $(kept "$@") == "$want" ]] && ok "$what" || no "$what: kept $(kept "$@") times, wanted $want"; }
again() { rm -rf "$BOX/kept" "$NOTICE"; mkdir "$BOX/kept"; }

text() { printf 'a copy of the user'; }
binary() { printf '\x89PNG\0\0\1'; }

text | "$SCRIPT"; is 1 "a text, with the Dive never seen" text
again; tell "asks $(( $(now) + 60000 ))"
text | "$SCRIPT"; is 1 "a text goes in at once while the Dive asks" text
binary | "$SCRIPT"; is 1 "a picture too" binary
again; scene user | "$SCRIPT"; is 1 "a scene of the user, with the Dive never seen" scene user

# the Dive asks, the copy comes, and only then its sum is known
again; tell "asks $(( $(now) + 1500 ))"
start=$(now); scene dive | "$SCRIPT"; took=$(( $(now) - start ))
(( took < 500 )) && ok "it does not hold up the next copy (${took} ms)" || no "it held up the next copy for $took ms"
sleep 0.15; tell "sha256 $(sum dive) $(( $(now) + 5000 ))"; sleep 0.4
is 0 "a copy the Dive asked for" scene dive

# one after the other: the first is looked at when the second was asked for already
again; tell "sha256 $(sum one) $(( $(now) + 5000 ))" "asks $(( $(now) + 1500 ))"
scene one | "$SCRIPT"; scene two | "$SCRIPT"; sleep 0.1
tell "sha256 $(sum one) $(( $(now) + 5000 ))" "sha256 $(sum two) $(( $(now) + 5000 ))"; sleep 0.4
is 0 "two copies in a row, the first" scene one
is 0 "two copies in a row, the second" scene two

# a line counts for one copy, so the same scene copied by the user stays
again; tell "sha256 $(sum same) $(( $(now) + 5000 ))"
scene same | "$SCRIPT"; scene same | "$SCRIPT"; sleep 0.4
is 1 "the same scene twice and one of the Dive: one is kept" scene same
sleep 6; [[ -z $(find "$BOX/run" -name 'lume-clip.*') ]] && ok "the line that was taken leaves nothing" || no "left: $(find "$BOX/run" -name 'lume-clip.*')"
again; tell "asks $(( $(now) + 1500 ))"; scene killed | "$SCRIPT"; sleep 0.1
[[ -z $(find "$BOX/run" -name 'lume-clip.*') ]] && ok "a scene that waits has no name on the disk" || no "it has: $(find "$BOX/run" -name 'lume-clip.*')"

again; tell "asks $(( $(now) + 300 ))"; scene dead | "$SCRIPT"; sleep 0.8
is 1 "the Dive ended before it read: kept" scene dead
again; tell "sha256 $(sum old) $(( $(now) - 1 ))"; scene old | "$SCRIPT"; sleep 0.3
is 1 "a sum that is past its time: kept" scene old
again; tell "asks $(( $(now) + 900000 ))"; scene stuck | "$SCRIPT"; sleep 3
is 1 "a notice that would never end: kept all the same" scene stuck
again; tell "sha256 garbage" "asks x\$(touch $BOX/ran)" "sha256 $(sum odd) soon" ""; scene odd | "$SCRIPT"; sleep 0.3
is 1 "a notice that says nothing: kept" scene odd
[[ ! -e $BOX/ran ]] && ok "nothing of the notice is run" || no "the notice was run"

# thirty copies of the user, two at a time, while the Dive draws
again; sums=()
for n in $(seq 15); do
    tell "${sums[@]}" "asks $(( $(now) + 1500 ))"
    scene "before-$n" | "$SCRIPT"; scene "dive-$n" | "$SCRIPT"; scene "after-$n" | "$SCRIPT"
    sums+=("sha256 $(sum "dive-$n") $(( $(now) + 5000 ))"); (( ${#sums[@]} <= 8 )) || sums=("${sums[@]: -8}"); tell "${sums[@]}"
done
sleep 3; mine=0; theirs=0
for n in $(seq 15); do mine=$(( mine + $(kept scene "before-$n") + $(kept scene "after-$n") )); theirs=$(( theirs + $(kept scene "dive-$n") )); done
(( mine == 30 )) && ok "30 of 30 copies of the user are kept" || no "$mine of 30 copies of the user are kept"
(( theirs == 0 )) && ok "0 of 15 copies of the Dive are kept" || no "$theirs of 15 copies of the Dive are kept"

again; tell "asks $(( $(now) + 1500 ))"; : > "$BOX/states"
printf secret | CLIPBOARD_STATE=sensitive "$SCRIPT"; CLIPBOARD_STATE=nil "$SCRIPT" < /dev/null
[[ $(tr '\n' ' ' < "$BOX/states") == "sensitive nil " ]] && ok "what cliphist leaves out by itself still gets to it" || no "states: $(cat "$BOX/states")"
[[ ! -e $BOX/odd ]] && ok "cliphist is only ever asked to store" || no "cliphist was called with $(cat "$BOX/odd")"

# ---- the line that the session runs, taken from the session itself
LINE=$(sed -n "s/.*--type text --watch sh -c '\\(.*\\)'.*/\\1/p" "$REPO_ROOT/scripts/lume-session-comp")
[[ $LINE == *'|| cliphist store < $f' ]] && ok "the session falls back to cliphist: $LINE" || no "the line of the session is «$LINE»"
lua=$(sed -n "s/.*--type text --watch sh -c '\\(.*\\)'.*/\\1/p" "$REPO_ROOT/hypr/config/autostart.lua")
[[ $lua == "$LINE" ]] && ok "the session of Hyprland has the same line" || no "Hyprland has «$lua»"
helper() { printf '%s\n' "$@" > "$BOX/bin/lume-clip-store"; chmod +x "$BOX/bin/lume-clip-store"; }
through() { again; text | sh -c "$LINE" 2>/dev/null || true; is 1 "$1" text; }
rm -f "$BOX/bin/lume-clip-store"; through "without the helper"
helper '#!/bin/sh' 'exit 1'; through "the helper fails"
helper '#!/nowhere/bash'; through "the helper cannot be started"
helper '#!/usr/bin/env bash' 'kill -SEGV $$'; through "the helper crashes"
{ head -n -3 "$SCRIPT"; echo 'if then'; } > "$BOX/bin/lume-clip-store"; through "the helper is broken in the middle"
helper '#!/bin/sh' 'head -c 5 > /dev/null' 'exit 1'; through "the helper took a piece of it and failed"
helper '#!/bin/sh' 'cat > /dev/null' 'exit 1'; through "the helper took all of it and failed"
helper '#!/bin/sh' 'head -c 5 > /dev/null' 'sleep 60'; through "the helper took a piece of it and hangs"
# while the helper has it: nothing with a name, only for the user, and in the directory of the session
helper '#!/bin/sh' "stat -Lc %a /proc/self/fd/0 > '$BOX/mode'; readlink /proc/self/fd/0 > '$BOX/where'; find '$BOX/run' -type f > '$BOX/named'; exit 1"
through "the helper looks at the file it gets"
[[ $(cat "$BOX/mode") == 600 && $(cat "$BOX/where") == "$BOX/run/"*"(deleted)" && ! -s $BOX/named ]] && ok "the copy is in a file with no name, only for the user" || no "the file: $(cat "$BOX/mode" "$BOX/where" "$BOX/named")"
helper '#!/bin/sh' 'kill -KILL $PPID; kill -KILL $(ps -o ppid= -p $PPID)'; again; text | sh -c "$LINE" 2>/dev/null || true
[[ -z $(find "$BOX/run" -type f) ]] && ok "nothing is left when all of it is killed" || no "left: $(find "$BOX/run" -type f)"
helper '#!/bin/sh' 'sleep 60'; start=$(now); through "the helper hangs"; took=$(( $(now) - start ))
(( took < 6000 )) && ok "and is given up after ${took} ms" || no "it hung for $took ms"
cp "$SCRIPT" "$BOX/bin/lume-clip-store"; through "the helper as it is"
again; tell "asks $(( $(now) + 1500 ))"; ( export XDG_RUNTIME_DIR="$BOX/run"; chmod 500 "$BOX/run"; text | sh -c "$LINE" 2>/dev/null || true; chmod 700 "$BOX/run" ); is 1 "no room for a file of its own" text
again; tell "asks $(( $(now) + 1500 ))"; : > "$BOX/states"; printf hunter2 | CLIPBOARD_STATE=sensitive sh -c "$LINE"
[[ $(cat "$BOX/states") == sensitive ]] && ok "a password is told to cliphist as one, which leaves it out" || no "the mark of a password was lost"
# big, and one after the other: kept whole and in order
big() { head -c 4000000 /dev/zero | tr '\0' x; }
again; tell "asks $(( $(now) + 60000 ))"; big | sh -c "$LINE"; is 1 "a big text" big
again; tell "asks $(( $(now) + 60000 ))"; for n in $(seq 10); do printf 'copy %s' "$n" | sh -c "$LINE"; sleep 0.01; done
got=$(cd "$BOX/kept"; for f in $(ls -tr --time-style=full-iso); do cat "$f"; echo; done | tr '\n' ' ')
[[ $got == "copy 1 copy 2 copy 3 copy 4 copy 5 copy 6 copy 7 copy 8 copy 9 copy 10 " ]] && ok "ten in a row, in order" || no "order: $got"

left=$(find "$BOX/run" -type f ! -name 'lume-dive-copies*' | wc -l)
(( left == 0 )) && ok "no copy is left behind" || no "$left copies are left behind"
exit "$failed"
