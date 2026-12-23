#!/usr/bin/env bash
# roda.sh <lume-comp> <md5> <lume-dived> <md5> <rótulo>: os blocos da D7 numa vez só da vm4 (etiqueta em LUME_VEZ, padrão d7f).
# Lança do gr08; quem age é a VM. Os md5 vêm de quem aprovou a combinação, e não do arquivo.
set -eu
[ $# = 5 ] || { sed -n 2,3p "$0"; exit 2; }
AQUI=$(cd "$(dirname "$0")" && pwd); B=~/.local/share/lume-fluido/bancada; W=/home/gabriel/Development/github/LumeOS-linux/LumeOS/.worktrees
COMP=$(realpath "$1") DIVED=$(realpath "$3")
[ "$(md5sum "$COMP" | cut -d' ' -f1)" = "$2" ] || { echo "compositor errado"; exit 1; }
[ "$(md5sum "$DIVED" | cut -d' ' -f1)" = "$4" ] || { echo "lume-dived errado"; exit 1; }
cd "$B"
F89_BENCH=$W/dive-bench LUME_VEZ=${LUME_VEZ:-d7f} D7_ROTULO=$5 timeout ${D7_ESPERA:-1800} bash vm${D7_VM:-4}.sh "$AQUI/blocos.sh" "$COMP" "$DIVED"
