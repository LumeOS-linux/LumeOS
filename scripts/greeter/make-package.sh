#!/usr/bin/env bash
# make-package.sh OUT LUME_COMP LUME_GREETER: the directory install-greeter.sh
# installs from, with the two binaries given and the MD5SUMS of everything.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
OUT="${1:?OUT}" COMP="${2:?LUME_COMP}" GREETER="${3:?LUME_GREETER}"
rm -rf "$OUT/bin" "$OUT/pam"
mkdir -p "$OUT/bin" "$OUT/pam"
install -m 0755 "$COMP" "$OUT/bin/lume-comp"
install -m 0755 "$GREETER" "$OUT/bin/lume-greeter"
install -m 0644 "$HERE"/pam/* "$OUT/pam/"
install -m 0755 "$HERE"/{install-greeter.sh,lume-greeter-session,lume-login-session,lume-greeter-rescue} "$OUT/"
install -m 0644 "$HERE"/{config.toml,tmpfiles.conf,greetd-lumeos.conf,50-lume-greeter.rules,lume-greeter-rescue.service,lume-greeter-rescue.path} "$OUT/"
(cd "$OUT" && find . -type f ! -name MD5SUMS ! -name '*.md' -printf '%P\n' | sort | xargs md5sum > MD5SUMS)
echo "$OUT: $(wc -l < "$OUT/MD5SUMS") files"
