#!/bin/sh
# build.sh <folder> <Electron, unpacked>: the program, for F89_MENUS. In the box the folder is /usr/local, of root. Nothing is downloaded.
set -e; here=$(cd "$(dirname "$0")" && pwd); out=$1; from=$2; [ -x "$from/electron" ] || { echo "no Electron in $from"; exit 1; }
mkdir -p "$out/bin" "$out/lib"; [ ! -e "$out/lib/bench-mapas" ] || { echo "$out has one already"; exit 1; }
cp -r --reflink=auto "$from" "$out/lib/bench-mapas"; mv "$out/lib/bench-mapas/electron" "$out/lib/bench-mapas/bench-mapas"
mkdir -p "$out/lib/bench-mapas/resources/app"; cp "$here/main.js" "$here/package.json" "$out/lib/bench-mapas/resources/app/"
printf '#!/bin/sh\n# %s\nexec /usr/local/lib/bench-mapas/bench-mapas --no-sandbox --ozone-platform=wayland --password-store=basic "$@"\n' "$(cat "$here/main.js" "$here/package.json" "$from/version" | md5sum | cut -c1-12)" > "$out/bin/bench-mapas"
chmod +x "$out/bin/bench-mapas"; chmod -R go-w "$out"
