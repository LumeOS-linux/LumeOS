#!/usr/bin/env bash
#
# fetch-app-icons.sh — installs into the user's hicolor (~/.local/share/icons/
# hicolor/256x256/apps) optional app icons that XDG themes don't cover.
#
# The repo does NOT bundle these assets: they are third-party trademarks
# (official service logos), so each user downloads their own copy. Without
# them the shell keeps working — the icon candidate chain falls to the PWA
# favicon or the generic one; they're just a cosmetic improvement.
#
# Sources:
#   - direct URL when stable (upstream repositories, fixed apple-touch-icon);
#   - extraction of <link rel="apple-touch-icon"> from the page when the URL
#     hash changes on every deploy (Disney+).
#
# Usage:
#   ./fetch-app-icons.sh               # installs the missing ones
#   ./fetch-app-icons.sh tailscale     # only some
#   ./fetch-app-icons.sh --force       # reinstalls even if present
#   ./fetch-app-icons.sh --dry-run     # only downloads to staging-icons/, no install
#
# Dependencies: curl (required), magick/convert (optional — rounded
# corners in the style of the previous ones; without it installs the art as-is).
#
set -euo pipefail

STAGING="$(cd "$(dirname "$0")/.." && pwd)/staging-icons"
DEST="$HOME/.local/share/icons/hicolor/256x256/apps"
MAGICK="$(command -v magick || command -v convert || true)"

FORCE=0
DRY=0
WANT=()
for a in "$@"; do
  case "$a" in
    --force) FORCE=1 ;;
    --dry-run) DRY=1 ;;
    *) WANT+=("$a") ;;
  esac
done
mkdir -p "$STAGING" "$DEST"

# name|source|kind  (kind: url = direct download; link = extracts apple-touch-icon from page)
MANIFEST="
tailscale|https://tailscale.com/|link
vscode|https://raw.githubusercontent.com/microsoft/vscode/main/resources/linux/code.png|url
primevideo|https://www.primevideo.com/|link
disneyplus|https://www.disneyplus.com/|link
ntfy|https://raw.githubusercontent.com/binwiederhier/ntfy/main/web/public/static/images/ntfy.png|url
"

# Rounded corners (~20% of the side), mimicking the cropped favicons the
# originally bundled ones used. Only with ImageMagick; else installs as-is.
round_corners() {
  [ -n "$MAGICK" ] || return 0
  local f="$1" r
  # Normalizes the canvas to 256 (sources range from 76 to 1024) before rounding.
  "$MAGICK" "$f" -resize 256x256 "$f" 2>/dev/null || return 0
  r="$("$MAGICK" "$f" -format '%h/5' 'info:' 2>/dev/null)" || return 0
  r=$((r)) 2>/dev/null || return 0
  [ "$r" -gt 0 ] || return 0
  "$MAGICK" "$f" \
    \( +clone -alpha extract -draw "fill black polygon 0,0 0,$r $r,0 fill white circle $r,$r $r,0" \
       \( +clone -flip \) -compose Multiply -composite \( +clone -flop \) -compose Multiply -composite \) \
    -alpha off -compose CopyAlpha -composite "$f" 2>/dev/null
}

installed=0; skipped=0; failed=0
while IFS='|' read -r name src kind; do
  [ -n "$name" ] || continue
  if [ "${#WANT[@]}" -gt 0 ]; then
    keep=0
    for w in "${WANT[@]}"; do [ "$w" = "$name" ] && keep=1; done
    [ "$keep" = 1 ] || continue
  fi
  if [ "$FORCE" = 0 ] && [ -f "$DEST/$name.png" ]; then
    echo "ok      $name (already installed)"
    skipped=$((skipped+1))
    continue
  fi

  url="$src"
  if [ "$kind" = "link" ]; then
    url="$(curl -fsSL --max-time 15 "$src" \
      | grep -oE '<link[^>]*rel="apple-touch-icon[^"]*"[^>]*href="[^"]+"' \
      | grep -oE 'href="[^"]+"' | head -1 | cut -d'"' -f2 || true)"
    # Fallback: common favicon.png
    if [ -z "$url" ]; then
      url="$(curl -fsSL --max-time 15 "$src" \
        | grep -oE '<link[^>]*rel="icon"[^>]*href="/[^"]+\.png"' \
        | grep -oE 'href="[^"]+"' | head -1 | cut -d'"' -f2 || true)"
      [ -n "$url" ] && url="$src$url"
    fi
    if [ -z "$url" ]; then
      echo "FAIL    $name (no apple-touch-icon found at $src)"
      failed=$((failed+1)); continue
    fi
    case "$url" in
      //*) url="https:$url" ;;    # protocol-relative
      /*)  url="$src$url" ;;      # root-relative
    esac
  fi

  out="$STAGING/$name.png"
  if ! curl -fsSL --max-time 30 -o "$out" "$url"; then
    echo "FAIL    $name ($url)"
    failed=$((failed+1)); continue
  fi
  round_corners "$out" || true

  if [ "$DRY" = 1 ]; then
    echo "dry-run $name → $out"
  else
    mv "$out" "$DEST/$name.png"
    echo "ok      $name ← $url"
    installed=$((installed+1))
  fi
done <<< "$MANIFEST"

[ "$DRY" = 1 ] && echo "(dry-run: nothing installed)"
echo "summary: $installed installed, $skipped already present, $failed failed"
[ "$failed" -eq 0 ]
