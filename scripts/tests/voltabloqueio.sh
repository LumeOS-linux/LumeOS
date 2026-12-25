#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# voltabloqueio with programs that only sleep. It kills by name: never on a computer with LumeOS on (it refuses).
set -u
here=$(cd "$(dirname "$0")/.." && pwd -P); t=$(mktemp -d); bad=0
! pgrep -x 'lume-comp|lume-lock|swaylock' >/dev/null || { echo "a real one is running here"; exit 2; }
trap 'pkill -KILL -x "lume-comp|lume-lock|swaylock"; rm -rf "$t"' EXIT
mkdir -p "$t/bin" "$t/run" "$t/home/.local/bin"
for n in lume-comp lume-lock swaylock; do cp "$(command -v sleep)" "$t/bin/$n"; done
cat > "$t/bin/id" <<'X'
#!/bin/sh
echo "${T_UID:-1234}"
X
cat > "$t/bin/loginctl" <<'X'
#!/bin/sh
case "$*" in *Display*) echo 7;; *VTNr*) echo 2;; *LockedHint*) cat "$T/hint";; esac
X
# The user of the test is not the one of the programs.
for n in pgrep pkill; do printf '#!/bin/bash\na=(); while (($#)); do [ "$1" = -u ] && { shift 2; continue; }; a+=("$1"); shift; done; exec %s "${a[@]}"\n' "$(command -v $n)" > "$t/bin/$n"; done
cat > "$t/bin/systemd-run" <<'X'
#!/bin/sh
echo "$*" >> "$T/asked"; [ -e "$T/opens" ] || exit 0
"$T/bin/lume-lock" 300 & echo "locked $! lume-lock" > "$T/run/lume-lock.state"
X
chmod +x "$t"/bin/*
run() { T=$t PATH=$t/bin:$PATH HOME=$t/home XDG_RUNTIME_DIR=$t/run timeout 40 "$here/voltabloqueio" > "$t/said" 2>&1; }
is() { if [ "$2" = "$3" ]; then echo "ok: $1"; else echo "BAD: $1: $2, not $3"; cat "$t/said"; bad=1; fi; }
says() { grep -q "$2" "$t/said" && echo "ok: $1" || { echo "BAD: $1"; cat "$t/said"; bad=1; }; }
clean() { pkill -KILL -x 'lume-lock|swaylock'; rm -f "$t/asked" "$t/opens" "$t/run/lume-lock.state"; echo yes > "$t/hint"; }
clean
run; is "no session" $? 1; says "no session, said" "Não há sessão gráfica"
"$t/bin/lume-comp" 300 & echo no > "$t/hint"
"$t/bin/lume-lock" 300 & run; is "not locked" $? 1; is "not locked, nothing was closed" "$(pgrep -cx lume-lock)" 1
# Stuck, with nobody that watches: it doesn't even hear the signals.
clean; touch "$t/opens"; "$t/bin/lume-lock" 300 & old=$!; sleep 0.3; echo "locked $old lume-lock" > "$t/run/lume-lock.state"; kill -STOP $old
run; is "stuck" $? 0; says "stuck, where to go back" "Ctrl+Alt+F2"; is "stuck, the old one is gone" "$(ps -o stat= -p $old | cut -c1 | tr -d Z)" ""; is "stuck, one is there" "$(pgrep -cx lume-lock)" 1; is "stuck, asked once" "$(grep -c -- --now "$t/asked")" 1
# Somebody watches it: no second one is asked for.
clean; "$t/bin/lume-lock" 300 & old=$!; sleep 0.3; echo "locked $old lume-lock" > "$t/run/lume-lock.state"
{ while kill -0 $old 2>/dev/null; do sleep 0.1; done; sleep 0.3; "$t/bin/swaylock" 300 & echo "locked $! swaylock" > "$t/run/lume-lock.state"; } &
run; is "watched" $? 0; is "watched, nobody else was asked" "$(cat "$t/asked" 2>/dev/null)" ""
# One that is written there but is none of the known: it is not taken for a new one.
clean; "$(command -v sleep)" 300 & other=$!; echo "locked $other other" > "$t/run/lume-lock.state"; run; is "another one, not new" $? 1; kill -0 $other; is "another one, not closed" $? 0; kill $other
# None opens; and it came unlocked.
clean; run; is "none opens" $? 1; says "none opens, still locked" "segue trancada"
clean; "$t/bin/lume-lock" 300 & { sleep 1; echo no > "$t/hint"; } & run; is "unlocked meanwhile" $? 2; says "unlocked meanwhile, said" "ATENÇÃO"
T_UID=0 run; is "root" $? 1
exit $bad
