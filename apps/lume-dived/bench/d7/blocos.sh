#!/usr/bin/env bash
# blocos.sh <comp> <dived>: controle e blocos 1, 2 e 4 da D7, em sequência, na mesma vez. Só roda chamado pelo vm4.sh/vm5.sh.
# Aqui no gr08 ele só manda arquivos e chama a VM: nada é parado, instalado ou reiniciado deste lado.
set -u; set -f; : "${D7_ROTULO:?}"
AQUI=$(cd "$(dirname "$0")" && pwd); SAIDAS=$(dirname "$AQUI"); B=~/.local/share/lume-fluido/bancada
case "${LUME_VMN:-}" in 3|4|5|6) ;; *) echo "recuso: chame pelo vm3.sh, vm4.sh, vm5.sh ou vm6.sh (LUME_VMN=${LUME_VMN:-vazio})"; exit 9;; esac
DESTINO=$(ssh -n -i ~/.ssh/id_ed25519 -o LogLevel=ERROR gabriel@192.168.122.106 'uname -n')
[ -n "$DESTINO" ] && [ "$DESTINO" != gr08 ] || { echo "recuso: o destino é «$DESTINO»"; exit 9; }
bloco() {
  local nome=$1; shift; local L=$SAIDAS/vm-$D7_ROTULO-bloco-$nome.log
  { echo "início (gr08): $(date '+%d/%m/%Y %T') vm$LUME_VMN destino $DESTINO"; md5sum "$COMP" "$DIVED"; cat "$DIVED.origem" 2>/dev/null; } > "$L"
  F89_CASES=$AQUI F89_TETO=290 bash $B/f89-A.sh "$COMP" "$DIVED" "$@" --client --no-score --keep --note "d7-$D7_ROTULO" </dev/null >> "$L" 2>&1
  echo "saída $? fim (gr08): $(date '+%d/%m/%Y %T')" >> "$L"; /usr/bin/grep -E '^(ok|FAIL)|^saída' "$L"
}
COMP=$1 DIVED=$2
bloco controle d7-01-click d7-11-oi
# sem controle que aja de verdade, nada do resto diz alguma coisa.
# Mudado em 22/12/2026 às 14:07, por ordem do gestor 6: a trava olha se os dois ATOS aconteceram (o clique e o envio inteiro, uma vez),
# e não mais se os dois casos passaram. O que cada caso exige não mudou: o controle 2 segue contado como reprovado se disser errado.
L=$SAIDAS/vm-$D7_ROTULO-bloco-controle.log
[ "$(/usr/bin/grep -cE '^(ok|FAIL) +d7-(01-click|11-oi) ' "$L")" = 2 ] || { echo "faltou um controle: paro aqui"; exit 1; }
! /usr/bin/grep -E '^FAIL' "$L" | /usr/bin/grep -qE 'was pressed|sent [0-9]+ times|letters, first|LAB|SETUP|WRONG' || { echo "o controle não agiu: paro aqui"; exit 1; }
# D7_REPETE=1: na ponta seguinte da junção, só os controles e os casos com um passo depois de outro no mesmo lote
# D7_VEZES=n: n rodadas de cada, uma por registro; e no fim, uma vez, os que a bancada não tinha deixado medir
if [ "${D7_REPETE:-0}" = 1 ]; then
  for n in $(seq 1 "${D7_VEZES:-1}"); do bloco "repete-$n" 'd7-16*'; bloco "passos-$n" 'd7-6[1-5]*'; done
  bloco bancada 'd7-04*' 'd7-05*' 'd7-06*' 'd7-43*' 'd7-44*'; exit 0
fi
# d7-45 saiu da lista em 22/12/2026 às 14:2x, por ordem do gestor 6: só a janela do Dive desliga, e a trava não se contorna.
# D7_F87=1: a junção com a troca de janela da F87: 3 rodadas dos casos que cruzam as duas, e uma dos que já passavam
if [ "${D7_F87:-0}" = 1 ]; then
  for n in 1 2 3; do bloco "cruza-$n" d7-11-oi 'd7-20*' d7-18-lines d7-15-swap; done
  bloco troca d7-16-swap-after-click d7-16-ctrl 'd7-6[1-5]*' 'd7-07*' 'd7-17-[pst]*'; exit 0
fi
# D7_ENVIAR=1: item 7 da busca «olhar de novo»: a janela da pessoa não é efeito do clique, 3 rodadas
if [ "${D7_ENVIAR:-0}" = 1 ]; then for n in $(seq 1 "${D7_VEZES:-3}"); do bloco "enviar-$n" ${D7_QUAIS:-d7-7[1-6]*}; done; exit 0; fi
# D7_LINHAS=1: texto com várias linhas em cinco tipos de campo, 3 rodadas
if [ "${D7_LINHAS:-0}" = 1 ]; then for n in 1 2 3; do bloco "linhas-$n" 'd7-8*'; done; bloco linhas-chat 'd7-18*' 'd7-20c*'; exit 0; fi
# D7_LOTE=1: o lote da instalação: a segunda olhada, o pedido seguinte, a tabulação, o Firefox, e o que já passava
if [ "${D7_LOTE:-0}" = 1 ]; then
  for n in 1 2 3; do bloco "olhada-$n" d7-11-oi 'd7-2[1-4]*'; done
  for n in 1 2 3; do bloco "firefox-$n" 'd7-19*'; done
  bloco fala d7-16-ctrl d7-65-ctrl 'd7-17*' 'd7-18*' 'd7-07*' 'd7-20*'
  bloco site 'd7-04*' 'd7-05*' 'd7-06*' 'd7-43*' 'd7-44*' 'd7-41*' 'd7-42*'
  bloco longo 'd7-12*' 'd7-13*' 'd7-14*' 'd7-15*'
  bloco troca d7-16-swap-after-click 'd7-6[1-5]*'; exit 0
fi
# D7_LAUDO=1: os consertos do laudo R-VISTO10, com os controles e o que já passava
if [ "${D7_LAUDO:-0}" = 1 ]; then
  for n in 1 2; do bloco "fala-$n" d7-11-oi d7-16-ctrl d7-65-ctrl 'd7-17*' 'd7-18*' 'd7-07*'; done
  bloco firefox 'd7-19*'
  bloco site 'd7-04*' 'd7-06*' 'd7-43*' 'd7-44*' 'd7-41*' 'd7-42*' 'd7-12*' 'd7-13*' 'd7-14*'
  bloco troca d7-16-swap-after-click 'd7-15*' 'd7-6[1-5]*'
  L=$SAIDAS/vm-$D7_ROTULO-bloco-f89.log; { echo "início (gr08): $(date '+%d/%m/%Y %T')"; md5sum "$COMP" "$DIVED"; } > "$L"
  F89_MENUS=/tmp/f89-usr9 F89_TETO=290 bash $B/f89-A.sh "$COMP" "$DIVED" --cases /home/gabriel/f89/bench/lab/switch_cases.py switch-window-by-dive switch-opened-by-dive --runs 3 --no-score --keep --note "d7-$D7_ROTULO" </dev/null >> "$L" 2>&1; /usr/bin/grep -E '^(ok|FAIL)' "$L"; exit 0
fi
# D7_CONSERTOS=1: os cinco consertos da instalação e os dois casos da F89 em que o Dive abre um site
if [ "${D7_CONSERTOS:-0}" = 1 ]; then
  for n in 1 2 3; do bloco "fala-$n" d7-11-oi d7-16-ctrl d7-62-ctrl d7-65-ctrl 'd7-17*' 'd7-07*'; done
  bloco site 'd7-04*' 'd7-05*' 'd7-06*' 'd7-43*' 'd7-44*' 'd7-41*' 'd7-42*'
  bloco longo 'd7-12*' 'd7-13*' 'd7-14*' 'd7-15*'
  bloco troca d7-16-swap-after-click 'd7-6[1-5]*'
  L=$SAIDAS/vm-$D7_ROTULO-bloco-f89.log; { echo "início (gr08): $(date '+%d/%m/%Y %T')"; md5sum "$COMP" "$DIVED"; } > "$L"
  F89_MENUS=/tmp/f89-usr9 F89_TETO=290 bash $B/f89-A.sh "$COMP" "$DIVED" --cases /home/gabriel/f89/bench/lab/switch_cases.py switch-window-by-dive switch-opened-by-dive --runs 3 --no-score --keep --note "d7-$D7_ROTULO" </dev/null >> "$L" 2>&1; /usr/bin/grep -E '^(ok|FAIL)' "$L"; exit 0
fi
# D7_CASOS='a b': depois dos controles, só estes casos
[ -z "${D7_CASOS:-}" ] || { bloco casos $D7_CASOS; exit 0; }
# D7_ATE=HHMM: nenhum bloco começa depois disso. A parada primeiro, depois o «feito» sem ver.
cabe() { [ "$(date +%H%M)" -lt ${D7_ATE:-2359} ] || { echo "bloco $1 NÃO RODOU: fim da vez"; return 1; }; }
cabe 4 && bloco 4 'd7-43*' 'd7-44*' 'd7-41*' 'd7-42*'
cabe 1 && bloco 1 'd7-07*' 'd7-02*' 'd7-03*' 'd7-04*' 'd7-05*' 'd7-06*'
cabe 2 && bloco 2 'd7-17*' 'd7-12*' 'd7-13*' 'd7-14*' 'd7-15*' 'd7-16*'
cabe passos && bloco passos 'd7-6[1-5]*'
