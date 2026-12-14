#!/usr/bin/env bash
#
# setup-icons.sh — installs fonts and icon theme overlays for LumeOS.
# Idempotent: already-installed assets are left alone unless --rebuild is passed.
#
# Usage:
#   scripts/setup-icons.sh            install anything missing
#   scripts/setup-icons.sh --check    report only, change nothing
#   scripts/setup-icons.sh --rebuild  rebuild the lume-tahoe icon overlay
#
set -euo pipefail
cd "$(dirname "$0")/.."

CHECK=0
REBUILD=0
for a in "$@"; do
  case $a in
    --check) CHECK=1 ;;
    --rebuild) REBUILD=1 ;;
    -h|--help) sed -n '3,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $a (see --help)" >&2; exit 2 ;;
  esac
done

ICONS=${XDG_DATA_HOME:-$HOME/.local/share}/icons
MACTAHOE_REPO=https://github.com/vinceliuice/MacTahoe-icon-theme.git
MACTAHOE_REV=${MACTAHOE_REV:-839848b9a8a38a92a6936e30c4abe35cc6f2546d}
OVERLAY=lume-tahoe-dark

PKGS=(
  "ttf-material-symbols-variable:Material Symbols Rounded, shell glyphs"
  "inter-font:Inter, default UI font"
  "adwaita-fonts:Adwaita Sans, fallback UI font"
  "ttf-jetbrains-mono-nerd:JetBrainsMono Nerd Font, monospace & tray glyphs"
  "noto-fonts-emoji:Noto Color Emoji, emoji picker"
  "python-pillow:builds the icon overlay"
  "librsvg:builds the icon overlay (rsvg-convert)"
  "git:downloads MacTahoe icon theme"
)

step() { printf '\n== %s ==\n' "$*"; }
would() { echo "would   $*"; }

has_theme() {
  local base
  for base in "$ICONS" "$HOME/.local/share/icons" /usr/share/icons; do
    [ -f "$base/$1/index.theme" ] && return 0
  done
  return 1
}

step "packages (fonts + overlay tools)"
if command -v pacman >/dev/null; then
  missing=()
  for e in "${PKGS[@]}"; do
    p=${e%%:*}
    if pacman -Q "$p" >/dev/null 2>&1; then echo "ok      $p"
    else echo "missing $p — ${e#*:}"; missing+=("$p"); fi
  done
  if [ ${#missing[@]} -gt 0 ]; then
    if [ $CHECK = 1 ]; then would "sudo pacman -S --needed ${missing[*]}"
    else sudo pacman -S --needed "${missing[@]}"; fi
  fi
else
  echo "no pacman — install manually: ${PKGS[*]%%:*}"
fi

if command -v fc-list >/dev/null \
   && [ -z "$(fc-list ':family=Material Symbols Rounded' family)" ]; then
  echo "WARNING Material Symbols Rounded is not visible to fontconfig yet (run fc-cache -f)"
fi

step "MacTahoe icon theme"
if has_theme MacTahoe-dark && has_theme MacTahoe-light; then
  echo "ok"
elif [ $CHECK = 1 ]; then
  would "install MacTahoe @ ${MACTAHOE_REV:0:7} into ~/.local/share/icons"
else
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  git init -q "$tmp/mt"
  git -C "$tmp/mt" fetch -q --depth 1 "$MACTAHOE_REPO" "$MACTAHOE_REV"
  git -C "$tmp/mt" checkout -q FETCH_HEAD
  (cd "$tmp/mt" && ./install.sh)
fi

step "brand icons"
if [ $CHECK = 1 ]; then would "scripts/fetch-app-icons.sh (installs only missing icons)"
else ./scripts/fetch-app-icons.sh || echo "WARNING fetch-app-icons.sh failed — cosmetic only"; fi

step "hicolor index"
h=$ICONS/hicolor/index.theme
if [ -f "$h" ] && [ ! -s "$h" ]; then
  if [ $CHECK = 1 ]; then would "replace empty $h with the system copy"
  else
    cp /usr/share/icons/hicolor/index.theme "$h"
    rm -f "$ICONS/hicolor/icon-theme.cache"
    echo "fixed   empty $h"
  fi
else
  echo "ok"
fi

step "lume-tahoe overlay"
if has_theme "$OVERLAY" && [ $REBUILD = 0 ]; then
  echo "ok (--rebuild refreshes it)"
elif [ $CHECK = 1 ]; then
  would "python3 scripts/normalize-theme-icons.py"
else
  python3 scripts/normalize-theme-icons.py
fi

step "GTK icon theme"
if ! command -v gsettings >/dev/null; then
  echo "no gsettings — skipped"
else
  cur=$(gsettings get org.gnome.desktop.interface icon-theme 2>/dev/null || echo "''")
  want=lume-tahoe-light
  [ "$(gsettings get org.gnome.desktop.interface color-scheme 2>/dev/null)" = "'prefer-dark'" ] \
    && want=lume-tahoe-dark
  case $cur in
    "'lume-tahoe-"*) echo "ok ($cur)" ;;
    *) if [ $CHECK = 1 ]; then would "gsettings set ... icon-theme $want (now $cur)"
       elif has_theme "$want"; then
         gsettings set org.gnome.desktop.interface icon-theme "$want"
         echo "set     $want (was $cur)"
       else echo "skipped — $want not built"; fi ;;
  esac
fi

step "shell icon theme (QS_ICON_THEME)"
if [ "${QS_ICON_THEME:-}" = "$OVERLAY" ]; then
  echo "ok"
else
  cat <<EOF
The LumeOS shell reads its icon theme from QS_ICON_THEME. Ensure your Hyprland
config includes:

  hyprland.lua:   hl.env("QS_ICON_THEME", "$OVERLAY")
  hyprland.conf:  env = QS_ICON_THEME,$OVERLAY
EOF
fi
