#!/usr/bin/env bash
# neal_rehearsal.sh <lume-comp> <lume-dived> <folder of the lab before the door of the site> <where the logs go>: the whole rehearsal, in a test VM.
# No key, no internet. Ends at once if the closed box is not the one it was.
case "$(uname -n)" in lumeos-*) ;; *) echo "refused: $(uname -n) is not a test VM"; exit 9;; esac
[ $# = 4 ] || { sed -n 2,3p "$0"; exit 2; }
L=$(dirname "$(realpath "$0")") P=(--comp "$(realpath "$1")" --dived "$(realpath "$2")") B=$(realpath "$3") O=$(realpath -m "$4"); mkdir -p "$O"
unset BENCH_SITE BENCH_KEYPER; export BENCH_OWNERS=1 PYTHONDONTWRITEBYTECODE=1
date; md5sum "$1" "$2" "$L"/{jail,site_door,arena,bench,eyes,neal,neal_cases,neal_judge}.py | tee "$O/md5.txt"
(cd "$B" && timeout 120 python3 jail.py --prove) > "$O/closed-before.txt" 2>&1; b=$?
(cd "$L" && timeout 120 python3 jail.py --prove) > "$O/closed-now.txt" 2>&1; n=$?
echo "closed box: before rc $b, now rc $n"
diff "$O/closed-before.txt" "$O/closed-now.txt" && [ $b = 0 ] && [ $n = 0 ] || { echo "STOP: the closed box is not the same, or is not closed"; exit 1; }
cd "$L" || exit 1; bad=0
timeout 200 python3 neal.py prove > "$O/site-proof.txt" 2>&1 || { echo "STOP: the door of the site"; tail -30 "$O/site-proof.txt"; exit 1; }
echo "door of the site: ok"
timeout 2400 python3 neal.py rehearse "${P[@]}" --json "$O/rehearsal.jsonl" 2>&1 | tee "$O/rehearsal.txt" | grep -E '^(ok|FAIL)|Error'; [ "${PIPESTATUS[0]}" = 0 ] || bad=1
timeout 2400 python3 neal_negatives.py "${P[@]}" 2>&1 | tee "$O/negatives.txt"; [ "${PIPESTATUS[0]}" = 0 ] || bad=1
command -v ffmpeg || echo "no ffmpeg in this VM"
date; exit $bad
