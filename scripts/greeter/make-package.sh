#!/usr/bin/env bash
# make-package.sh OUT LUME_COMP LUME_GREETER LIBDISPLAY_INFO: the directory
# install-greeter.sh installs from, with the two binaries given and the MD5SUMS
# of everything. lume-comp gets its libdisplay-info along and looks for it next
# to itself: an update of the system changes that library's name, and a login
# screen that doesn't open can't wait for a new lume-comp. Needs patchelf.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
OUT="${1:?OUT}" COMP="${2:?LUME_COMP}" GREETER="${3:?LUME_GREETER}" DISPLAY_INFO="${4:?LIBDISPLAY_INFO}"
rm -rf "$OUT/bin" "$OUT/pam"
mkdir -p "$OUT/bin" "$OUT/pam"
install -m 0755 "$COMP" "$OUT/bin/lume-comp"
install -m 0755 "$GREETER" "$OUT/bin/lume-greeter"
"${PATCHELF:-patchelf}" --set-rpath '$ORIGIN' "$OUT/bin/lume-comp"
soname="$(readelf -d "$DISPLAY_INFO" | sed -n 's/.*SONAME.*\[\(.*\)\]/\1/p')"
[[ "$soname" == libdisplay-info.so.3 ]] && readelf -d "$COMP" | grep -qF "[$soname]" || { echo "$DISPLAY_INFO ($soname) is not the one of $COMP" >&2; exit 1; }
install -m 0644 "$DISPLAY_INFO" "$OUT/bin/$soname"
install -m 0644 "$HERE"/pam/* "$OUT/pam/"
install -m 0755 "$HERE"/{install-greeter.sh,lume-greeter-session,lume-login-session,lume-greeter-rescue} "$OUT/"
install -m 0644 "$HERE"/{config.toml,tmpfiles.conf,greetd-lumeos.conf,50-lume-greeter.rules,lume-greeter-rescue.service,lume-greeter-rescue.path} "$OUT/"
(cd "$OUT" && find . -type f ! -name MD5SUMS ! -name '*.md' -printf '%P\n' | sort | xargs md5sum > MD5SUMS)
echo "$OUT: $(wc -l < "$OUT/MD5SUMS") files"
