#!/usr/bin/env bash
#
# LumeOS Installer
#
# Installs LumeOS binaries, desktop/D-Bus/portal entries, helper scripts,
# systemd user units, and optional Hyprland preset, themes, icons, and plugins.
#
# Environment overrides:
#   LUMEOS_REPO     GitHub repository slug (default: gabrielrieger8-cmyk/LumeOS)
#   LUMEOS_VERSION  Optional release tag (e.g. v0.1.0); defaults to latest
#   NO_COLOR        Disable ANSI terminal colors when non-empty
#

set -euo pipefail

LUMEOS_REPO="${LUMEOS_REPO:-gabrielrieger8-cmyk/LumeOS}"
LUMEOS_VERSION="${LUMEOS_VERSION:-}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# --- Defaults & CLI state ---------------------------------------------------

PREFIX="${HOME}/.local"
MODE=""            # "", "source", "release", "bin-dir"
CUSTOM_BIN_DIR=""
COMPOSITOR="auto"  # "auto", "lume-comp", "hyprland"
RUN_CHECK=0
WITH_HYPR=0
WITH_GREETER=0
WITH_THEMES=0
WITH_ICONS=0
WITH_PLUGINS=0
ENABLE_SERVICES=0
FORCE_SCRIPTS=0
ASSUME_YES=0
DO_UNINSTALL=0
DO_PURGE=0

BINARIES=(
  lume-bar
  lume-launcher-ui
  lume-launchpad
  lume-launcherd
  lume-settings
  lume-monitor
  lume-files
  lume-term
  lume-edit
  lume-mirror
  lume-player
  lume-viewer
  lume-calc
  lume-cosmic-theme
  lume-greeter
  lume-lock
  lume-idle
  lume-polkit-agent
)

OPTIONAL_BINARIES=(
  lume-comp
  lume-dive
  lume-dived
)

# Explicit extensionless helper scripts; install_scripts() also installs every
# *.py and *.sh script present under scripts/ automatically.
# Note: lume-update-helper is privileged (Polkit) and is ONLY installed into
# /usr/lib/lumeos/lume-update-helper on root system-prefix installs, never here.
HELPER_SCRIPTS=(
  lume-session-comp
  lume-doctor
  lume-dpms
  toggle-theme
  lume-accent-sync
  lume-lock-session
  lume-firstboot-setup
)

PATH_BIN_SCRIPTS=(
  lume-session-comp
  lume-doctor
  lume-dpms
  toggle-theme
  lume-accent-sync
  lume-lock-session
  lume-firstboot-setup
)

SYSTEMD_UNITS=(
  lume.slice
  lume-comp-session.target
  lume-ui.slice
  lume-bar.service
  lume-launcherd.service
  lume-accent-sync.service
  lume-accent-sync.path
  lume-cosmic-theme.service
  lume-cosmic-theme.path
  lume-lock.service
  lume-update-check.service
  lume-update-check.timer
)

# Units enabled by default; Hyprland mode also enables lume-bar.service and
# lume-launcherd.service after resolve_compositor (in lume-comp mode,
# lume-session-comp launches them directly inside lume-ui.slice and handles
# lock-on-idle/before-sleep via swayidle --now --detach, so lume-lock.service
# and lume-update-check.timer are installed but not auto-enabled).
ENABLE_UNITS=(
  lume-accent-sync.path
  lume-cosmic-theme.path
)

# --- Terminal formatting ----------------------------------------------------

USE_COLOR=1
if [[ -n "${NO_COLOR:-}" || ! -t 1 ]]; then
  USE_COLOR=0
fi

if [[ "$USE_COLOR" -eq 1 ]]; then
  C_RESET=$'\033[0m'
  C_BOLD=$'\033[1m'
  C_DIM=$'\033[2m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_RED=$'\033[31m'
  C_CYAN=$'\033[36m'
else
  C_RESET=''
  C_BOLD=''
  C_DIM=''
  C_GREEN=''
  C_YELLOW=''
  C_RED=''
  C_CYAN=''
fi

step() { printf '\n%s==> %s%s\n' "${C_BOLD}${C_CYAN}" "$*" "${C_RESET}"; }
info() { printf '  %s%s%s\n' "${C_DIM}" "$*" "${C_RESET}"; }
ok()   { printf '  %s[ok]%s %s\n' "${C_GREEN}" "${C_RESET}" "$*"; }
warn() { printf '  %s[warn]%s %s\n' "${C_YELLOW}" "${C_RESET}" "$*" >&2; }
err()  { printf '  %s[error]%s %s\n' "${C_RED}" "${C_RESET}" "$*" >&2; }
die()  { err "$*"; exit 1; }

has_cmd() { command -v "$1" >/dev/null 2>&1; }
_owned_by_pacman() { has_cmd pacman && pacman -Qo "$1" >/dev/null 2>&1; }
_file_sha256() {
  if has_cmd sha256sum; then
    sha256sum "$1" | awk '{print $1}'
  else
    cksum "$1" | awk '{print $1 "-" $2}'
  fi
}

confirm() {
  local prompt="$1" default="${2:-n}" reply
  if [[ "$ASSUME_YES" -eq 1 ]]; then
    [[ "$default" == "y" ]]
    return
  fi
  if [[ ! -t 0 ]]; then
    [[ "$default" == "y" ]]
    return
  fi
  local hint="[y/N]"
  [[ "$default" == "y" ]] && hint="[Y/n]"
  printf '  %s %s ' "$prompt" "$hint"
  read -r reply || reply=""
  reply="${reply:-$default}"
  [[ "$reply" =~ ^[Yy]$ ]]
}

usage() {
  cat <<'EOF'
Usage: ./install.sh [OPTIONS]

Install or uninstall LumeOS.

Install source options:
      --from-source      Build workspace locally with `cargo build --release --workspace`
      --from-release     Download latest GitHub Release tarball and verify SHA256SUMS
      --bin-dir DIR      Install prebuilt binaries from an existing directory
      --prefix DIR       Installation prefix (default: ~/.local; use /usr/local for system-wide)
      --compositor MODE  Target compositor: auto (default), lume-comp, or hyprland

Optional components:
      --with-greeter     Install greetd + lume-greeter login screen (requires root/sudo)
      --with-hypr        Install Hyprland Lua preset to ~/.config/lumeos/hypr (never
                         overwrites ~/.config/hypr; prints include instructions)
      --with-themes      Run themes/install-themes.sh (GTK/Qt/Kvantum/xsettingsd)
      --with-icons       Run scripts/setup-icons.sh (MacTahoe + lume-tahoe-dark overlay; opt-in)
      --with-plugins     Build optional Hyprland plugins (lume-winanim, hyprbars)
      --enable-services  Reload and enable LumeOS systemd user units (automatic for /usr and /usr/local)
      --force-scripts    Overwrite locally modified helper scripts instead of saving .new files

Diagnostics & removal:
      --check            Run scripts/lume-doctor and exit
      --uninstall        Remove installed binaries, desktop/D-Bus/portal entries,
                         scripts, and systemd units (preserves ~/.config/lumeos/)
      --purge            With --uninstall: also remove ~/.config/lumeos/ and ~/.cache/lumeos/

General:
  -y, --yes              Non-interactive mode (accept safe defaults)
  -h, --help             Show this help message and exit

Environment variables:
  LUMEOS_REPO            GitHub slug (default: gabrielrieger8-cmyk/LumeOS)
  LUMEOS_VERSION         Pin a specific release tag (e.g. v0.1.0)
  NO_COLOR               Disable colored output
EOF
}

# --- Argument parsing -------------------------------------------------------

while [[ $# -gt 0 ]]; do
  case "$1" in
    --check)           RUN_CHECK=1 ;;
    --from-source)     MODE="source" ;;
    --from-release)    MODE="release" ;;
    --bin-dir)
      [[ $# -ge 2 ]] || die "--bin-dir requires a directory argument"
      MODE="bin-dir"
      CUSTOM_BIN_DIR="$2"
      shift
      ;;
    --bin-dir=*)
      MODE="bin-dir"
      CUSTOM_BIN_DIR="${1#*=}"
      ;;
    --compositor)
      [[ $# -ge 2 ]] || die "--compositor requires auto, lume-comp, or hyprland"
      COMPOSITOR="$2"
      shift
      ;;
    --compositor=*)    COMPOSITOR="${1#*=}" ;;
    --prefix)
      [[ $# -ge 2 ]] || die "--prefix requires a directory argument"
      PREFIX="$2"
      shift
      ;;
    --prefix=*)        PREFIX="${1#*=}" ;;
    --with-greeter)    WITH_GREETER=1 ;;
    --with-hypr)       WITH_HYPR=1 ;;
    --with-themes)     WITH_THEMES=1 ;;
    --with-icons)      WITH_ICONS=1 ;;
    --no-icons)        WITH_ICONS=0 ;;
    --with-plugins)    WITH_PLUGINS=1 ;;
    --enable-services) ENABLE_SERVICES=1 ;;
    --force|--force-scripts) FORCE_SCRIPTS=1 ;;
    -y|--yes)          ASSUME_YES=1 ;;
    --uninstall)       DO_UNINSTALL=1 ;;
    --purge)           DO_PURGE=1 ;;
    -h|--help)         usage; exit 0 ;;
    *)                 die "Unknown option: $1 (run with --help)" ;;
  esac
  shift
done

# Normalize trailing slash from PREFIX
PREFIX="${PREFIX%/}"
[[ -n "$PREFIX" ]] || PREFIX="/"

BIN_DIR="${PREFIX}/bin"
SHARE_DIR="${PREFIX}/share"
APPS_DIR="${SHARE_DIR}/applications"
ICONS_DIR="${SHARE_DIR}/icons/hicolor/scalable/apps"
DBUS_DIR="${SHARE_DIR}/dbus-1/services"
PORTALS_DIR="${SHARE_DIR}/xdg-desktop-portal/portals"
LUME_SCRIPTS_DIR="${SHARE_DIR}/lumeos/scripts"
CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/lumeos"
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/lumeos"
SYSTEMD_USER_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
PORTAL_CONF_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/xdg-desktop-portal"
ETC_XDG_DIR="${LUME_ETC_XDG_DIR:-/etc/xdg}"
IS_SYSTEM_PREFIX=0
if [[ "$PREFIX" == "/usr" || "$PREFIX" == "/usr/local" ]]; then
  IS_SYSTEM_PREFIX=1
  SYSTEMD_USER_DIR="${PREFIX}/lib/systemd/user"
  PORTAL_CONF_DIR="${ETC_XDG_DIR}/xdg-desktop-portal"
fi

resolve_compositor() {
  case "$COMPOSITOR" in
    lume-comp|hyprland) return 0 ;;
    auto)
      if [[ "$WITH_HYPR" -eq 1 || -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]]; then
        COMPOSITOR="hyprland"
      elif has_cmd lume-comp || [[ -x "${BIN_DIR}/lume-comp" ]] || [[ -n "$CUSTOM_BIN_DIR" && -x "${CUSTOM_BIN_DIR}/lume-comp" ]]; then
        COMPOSITOR="lume-comp"
      elif has_cmd Hyprland || has_cmd hyprctl; then
        COMPOSITOR="hyprland"
      else
        COMPOSITOR="lume-comp"
      fi
      ;;
    *) die "Unknown --compositor value: $COMPOSITOR (expected auto, lume-comp, or hyprland)" ;;
  esac
}

# --- Quick --check mode -----------------------------------------------------

if [[ "$RUN_CHECK" -eq 1 ]]; then
  if [[ -x "${SCRIPT_DIR}/scripts/lume-doctor" ]]; then
    exec "${SCRIPT_DIR}/scripts/lume-doctor"
  elif has_cmd lume-doctor; then
    exec lume-doctor
  else
    die "lume-doctor not found in ${SCRIPT_DIR}/scripts/ or PATH"
  fi
fi

# --- Uninstall mode ---------------------------------------------------------

uninstall_lumeos() {
  step "Uninstalling LumeOS (prefix: ${PREFIX})"

  # Stop and disable user systemd units first
  if [[ "$IS_SYSTEM_PREFIX" -eq 1 && $EUID -eq 0 ]] && has_cmd systemctl; then
    for unit in "${SYSTEMD_UNITS[@]}" xdg-desktop-portal-lume-files.service; do
      systemctl --global disable "$unit" 2>/dev/null || true
    done
  fi
  if has_cmd systemctl && systemctl --user show-environment >/dev/null 2>&1; then
    for unit in "${SYSTEMD_UNITS[@]}" xdg-desktop-portal-lume-files.service; do
      if systemctl --user list-unit-files "$unit" --no-legend 2>/dev/null | grep -q .; then
        systemctl --user disable --now "$unit" 2>/dev/null || true
      fi
    done
  fi

  # Load script hash manifest before removal so modified/symlinked PATH scripts are preserved
  declare -A uninstall_hashes=()
  if [[ -f "${LUME_SCRIPTS_DIR}/.lume-manifest" ]]; then
    local _uh _uf
    while read -r _uh _uf; do
      [[ -n "$_uh" && -n "$_uf" ]] && uninstall_hashes["$_uf"]="$_uh"
    done < "${LUME_SCRIPTS_DIR}/.lume-manifest"
  fi

  # Remove installed compiled binaries
  for bin in "${BINARIES[@]}" "${OPTIONAL_BINARIES[@]}"; do
    if [[ -e "${BIN_DIR}/${bin}" || -L "${BIN_DIR}/${bin}" ]]; then
      rm -f "${BIN_DIR}/${bin}"
      ok "removed ${BIN_DIR}/${bin}"
    fi
  done

  # Remove installer-managed CLI scripts from BIN_DIR (never remove symlinks or locally modified copies)
  for s in "${PATH_BIN_SCRIPTS[@]}"; do
    if [[ -e "${BIN_DIR}/${s}.new" || -L "${BIN_DIR}/${s}.new" ]]; then
      rm -f "${BIN_DIR}/${s}.new"
    fi
    if [[ -L "${BIN_DIR}/${s}" ]]; then
      info "preserved symlink ${BIN_DIR}/${s} (not managed by install.sh)"
    elif [[ -e "${BIN_DIR}/${s}" ]]; then
      local cur_hash
      cur_hash="$(_file_sha256 "${BIN_DIR}/${s}")"
      if [[ "$FORCE_SCRIPTS" -eq 1 ]] \
         || [[ -n "${uninstall_hashes[bin/$s]:-}" && "${uninstall_hashes[bin/$s]}" == "$cur_hash" ]] \
         || { [[ -z "${uninstall_hashes[bin/$s]:-}" && -f "${SCRIPT_DIR}/scripts/${s}" ]] && cmp -s "${BIN_DIR}/${s}" "${SCRIPT_DIR}/scripts/${s}"; }; then
        rm -f "${BIN_DIR}/${s}"
        ok "removed ${BIN_DIR}/${s}"
      else
        warn "preserved modified ${BIN_DIR}/${s} (pass --force-scripts to remove)"
      fi
    fi
  done

  # Remove desktop files and their icons
  shopt -s nullglob
  for f in "${APPS_DIR}"/org.lumeos.*.desktop "${ICONS_DIR}"/org.lumeos.*.svg; do
    rm -f "$f"
    ok "removed $f"
  done

  # Remove D-Bus service files owned by LumeOS
  for f in "${DBUS_DIR}"/org.lumeos.*.service \
           "${DBUS_DIR}"/org.freedesktop.impl.portal.desktop.lume-files.service; do
    if [[ -e "$f" || -L "$f" ]]; then
      rm -f "$f"
      ok "removed $f"
    fi
  done
  if [[ -f "${DBUS_DIR}/org.freedesktop.FileManager1.service" ]] && \
     grep -q 'lume-files' "${DBUS_DIR}/org.freedesktop.FileManager1.service" 2>/dev/null; then
    rm -f "${DBUS_DIR}/org.freedesktop.FileManager1.service"
    ok "removed ${DBUS_DIR}/org.freedesktop.FileManager1.service"
  fi
  shopt -u nullglob

  # Remove portal registration & config
  if [[ -e "${PORTALS_DIR}/lume-files.portal" || -L "${PORTALS_DIR}/lume-files.portal" ]]; then
    rm -f "${PORTALS_DIR}/lume-files.portal"
    ok "removed ${PORTALS_DIR}/lume-files.portal"
  fi
  if [[ -e "${PORTAL_CONF_DIR}/lumeos-portals.conf" || -L "${PORTAL_CONF_DIR}/lumeos-portals.conf" ]]; then
    rm -f "${PORTAL_CONF_DIR}/lumeos-portals.conf"
    ok "removed ${PORTAL_CONF_DIR}/lumeos-portals.conf"
  fi
  if [[ "$IS_SYSTEM_PREFIX" -eq 1 ]]; then
    if [[ -e "${ETC_XDG_DIR}/lumeos-mimeapps.list" || -L "${ETC_XDG_DIR}/lumeos-mimeapps.list" ]]; then
      if _owned_by_pacman "${ETC_XDG_DIR}/lumeos-mimeapps.list"; then
        info "skipping ${ETC_XDG_DIR}/lumeos-mimeapps.list (owned by a pacman package)"
      else
        rm -f "${ETC_XDG_DIR}/lumeos-mimeapps.list"
        ok "removed ${ETC_XDG_DIR}/lumeos-mimeapps.list"
      fi
    fi
    if [[ $EUID -eq 0 ]]; then
      for _sys_file in /usr/lib/lumeos/lume-update-helper /usr/share/polkit-1/actions/org.lumeos.update.policy; do
        if [[ -e "$_sys_file" || -L "$_sys_file" ]]; then
          if _owned_by_pacman "$_sys_file"; then
            info "skipping ${_sys_file} (owned by a pacman package)"
          else
            rm -f "$_sys_file"
            ok "removed ${_sys_file}"
          fi
        fi
      done
    fi
  else
    local _user_mime="${XDG_DATA_HOME:-$HOME/.local/share}/applications/lumeos-mimeapps.list"
    if [[ -e "$_user_mime" || -L "$_user_mime" ]]; then
      rm -f "$_user_mime"
      ok "removed ${_user_mime}"
    fi
    # Clean legacy ~/.config/lumeos-mimeapps.list only if byte-identical to repo copy
    local _legacy_user_mime="${XDG_CONFIG_HOME:-$HOME/.config}/lumeos-mimeapps.list"
    local _repo_mime="${SCRIPT_DIR}/data/xdg/lumeos-mimeapps.list"
    if [[ -f "$_legacy_user_mime" && -f "$_repo_mime" ]] && cmp -s "$_legacy_user_mime" "$_repo_mime"; then
      rm -f "$_legacy_user_mime"
      ok "removed legacy ${_legacy_user_mime}"
    fi
  fi
  if [[ -e "${SHARE_DIR}/lumeos/wallpaper.jpg" ]]; then
    rm -f "${SHARE_DIR}/lumeos/wallpaper.jpg"
    ok "removed ${SHARE_DIR}/lumeos/wallpaper.jpg"
  fi
  if [[ -e "${SHARE_DIR}/wayland-sessions/lumeos-comp.desktop" || -L "${SHARE_DIR}/wayland-sessions/lumeos-comp.desktop" ]]; then
    rm -f "${SHARE_DIR}/wayland-sessions/lumeos-comp.desktop"
    ok "removed ${SHARE_DIR}/wayland-sessions/lumeos-comp.desktop"
  fi
  if [[ -e "/usr/share/wayland-sessions/lumeos-comp.desktop" || -L "/usr/share/wayland-sessions/lumeos-comp.desktop" ]]; then
    if _owned_by_pacman "/usr/share/wayland-sessions/lumeos-comp.desktop"; then
      info "skipping /usr/share/wayland-sessions/lumeos-comp.desktop (owned by a pacman package)"
    elif grep -q "${BIN_DIR}/lume-session-comp" "/usr/share/wayland-sessions/lumeos-comp.desktop" 2>/dev/null; then
      if [[ $EUID -eq 0 || -w "/usr/share/wayland-sessions" ]]; then
        rm -f "/usr/share/wayland-sessions/lumeos-comp.desktop"
        ok "removed /usr/share/wayland-sessions/lumeos-comp.desktop"
      else
        warn "could not remove /usr/share/wayland-sessions/lumeos-comp.desktop (run with sudo)"
      fi
    fi
  fi

  # Remove helper scripts directory
  if [[ -d "${LUME_SCRIPTS_DIR}" ]]; then
    rm -rf "${LUME_SCRIPTS_DIR}"
    ok "removed ${LUME_SCRIPTS_DIR}"
  fi

  # Remove systemd user units (including legacy /etc/systemd/user copies on system installs)
  for unit in "${SYSTEMD_UNITS[@]}" xdg-desktop-portal-lume-files.service; do
    if [[ -e "${SYSTEMD_USER_DIR}/${unit}" || -L "${SYSTEMD_USER_DIR}/${unit}" ]]; then
      rm -f "${SYSTEMD_USER_DIR}/${unit}"
      ok "removed ${SYSTEMD_USER_DIR}/${unit}"
    fi
    if [[ "$IS_SYSTEM_PREFIX" -eq 1 && "${SYSTEMD_USER_DIR}" != "/etc/systemd/user" ]] \
       && [[ -e "/etc/systemd/user/${unit}" || -L "/etc/systemd/user/${unit}" ]]; then
      rm -f "/etc/systemd/user/${unit}"
      ok "removed legacy /etc/systemd/user/${unit}"
    fi
  done

  if has_cmd systemctl && systemctl --user show-environment >/dev/null 2>&1; then
    systemctl --user daemon-reload 2>/dev/null || true
  fi
  if has_cmd update-desktop-database && [[ -d "${APPS_DIR}" ]]; then
    update-desktop-database "${APPS_DIR}" 2>/dev/null || true
  fi

  if [[ "$DO_PURGE" -eq 1 ]]; then
    if [[ "$ASSUME_YES" -eq 1 ]] || confirm "Purge ${CONFIG_DIR} and ${CACHE_DIR}?" "n"; then
      rm -rf "${CONFIG_DIR}" "${CACHE_DIR}"
      ok "purged ${CONFIG_DIR} and ${CACHE_DIR}"
    else
      info "Kept ${CONFIG_DIR} and ${CACHE_DIR}."
    fi
  else
    info "Preserved user configuration in ${CONFIG_DIR} (pass --purge to remove)."
  fi

  step "Uninstall complete"
}

if [[ "$DO_UNINSTALL" -eq 1 ]]; then
  uninstall_lumeos
  exit 0
fi

# --- Distro detection & dependency checks -----------------------------------

DISTRO_FAMILY="generic"
DISTRO_NAME="Linux"

detect_distro() {
  local id="" id_like="" pretty="Linux"
  if [[ -r /etc/os-release ]]; then
    # shellcheck disable=SC1091
    id="$(. /etc/os-release && printf '%s' "${ID:-}")"
    # shellcheck disable=SC1091
    id_like="$(. /etc/os-release && printf '%s' "${ID_LIKE:-}")"
    # shellcheck disable=SC1091
    pretty="$(. /etc/os-release && printf '%s' "${PRETTY_NAME:-${NAME:-Linux}}")"
  fi
  DISTRO_NAME="$pretty"
  case " ${id} ${id_like} " in
    *" arch "*|*" cachyos "*|*" endeavouros "*|*" manjaro "*|*" garuda "*|*" artix "*)
      DISTRO_FAMILY="arch"
      ;;
    *" fedora "*|*" nobara "*|*" bazzite "*|*" rhel "*)
      DISTRO_FAMILY="fedora"
      ;;
    *" debian "*|*" ubuntu "*|*" pop "*|*" linuxmint "*)
      DISTRO_FAMILY="debian"
      ;;
    *" nixos "*)
      DISTRO_FAMILY="nixos"
      ;;
    *)
      DISTRO_FAMILY="generic"
      ;;
  esac
}

check_dependencies() {
  step "Checking core system dependencies (${DISTRO_NAME})"

  local missing_cmds=()
  local missing_arch=()
  local missing_fedora=()
  local missing_debian=()

  check_dep() {
    local check_fn="$1" label="$2" arch_pkg="$3" fedora_pkg="$4" debian_pkg="$5"
    if eval "$check_fn" >/dev/null 2>&1; then
      ok "$label"
    else
      warn "missing: $label"
      missing_cmds+=("$label")
      if [[ -n "$arch_pkg" ]]; then
        read -r -a _pkgs <<< "$arch_pkg"
        missing_arch+=("${_pkgs[@]}")
      fi
      if [[ -n "$fedora_pkg" ]]; then
        read -r -a _pkgs <<< "$fedora_pkg"
        missing_fedora+=("${_pkgs[@]}")
      fi
      if [[ -n "$debian_pkg" ]]; then
        read -r -a _pkgs <<< "$debian_pkg"
        missing_debian+=("${_pkgs[@]}")
      fi
    fi
  }

  if [[ "$COMPOSITOR" == "hyprland" ]]; then
    check_dep "has_cmd Hyprland || has_cmd hyprctl" \
      "hyprland" "hyprland" "hyprland" "hyprland"
  else
    check_dep "has_cmd swaybg || has_cmd cosmic-bg" \
      "swaybg" "swaybg" "swaybg" "swaybg"
    check_dep "has_cmd lume-idle || has_cmd swayidle" \
      "swayidle" "swayidle" "swayidle" "swayidle"
    check_dep "[[ -x /usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1 || -x /usr/lib/hyprpolkitagent/hyprpolkitagent || -x /usr/lib/polkit-kde-authentication-agent-1 || -x /usr/libexec/polkit-gnome-authentication-agent-1 ]]" \
      "polkit-agent" "polkit-gnome" "polkit-gnome" "policykit-1-gnome"
  fi
  check_dep "has_cmd nmcli" \
    "networkmanager" "networkmanager" "NetworkManager" "network-manager"
  check_dep "has_cmd bluetoothctl" \
    "bluez" "bluez bluez-utils" "bluez" "bluez"
  check_dep "has_cmd wpctl" \
    "pipewire/wireplumber" "pipewire wireplumber" "pipewire wireplumber" "pipewire wireplumber"
  check_dep "has_cmd wl-copy" \
    "wl-clipboard" "wl-clipboard" "wl-clipboard" "wl-clipboard"
  check_dep "has_cmd cliphist" \
    "cliphist" "cliphist" "cliphist" "cliphist"
  check_dep "has_cmd grim" \
    "grim" "grim" "grim" "grim"
  check_dep "has_cmd slurp" \
    "slurp" "slurp" "slurp" "slurp"
  check_dep "has_cmd gst-inspect-1.0 || (has_cmd pkg-config && pkg-config --exists gstreamer-1.0)" \
    "gstreamer" "gstreamer gst-plugins-base gst-plugins-good" "gstreamer1 gstreamer1-plugins-base gstreamer1-plugins-good" "gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good"
  check_dep "gst-inspect-1.0 h264parse && { gst-inspect-1.0 vah264dec || gst-inspect-1.0 nvh264dec || gst-inspect-1.0 openh264dec || gst-inspect-1.0 avdec_h264; }" \
    "H.264 decoder (Phone Mirroring)" "gst-plugins-bad gst-plugin-va gst-libav" "gstreamer1-plugins-bad-free gstreamer1-plugin-openh264" "gstreamer1.0-plugins-bad gstreamer1.0-libav"
  check_dep "has_cmd qalc || (has_cmd pkg-config && pkg-config --exists libqalculate) || ldconfig -p 2>/dev/null | grep -q 'libqalculate\.so'" \
    "libqalculate" "libqalculate" "libqalculate" "qalc libqalculate-dev"
  check_dep "has_cmd heif-info || (has_cmd pkg-config && pkg-config --exists libheif) || ldconfig -p 2>/dev/null | grep -q 'libheif\.so'" \
    "libheif" "libheif" "libheif" "libheif1 libheif-examples"
  check_dep "has_cmd fd || has_cmd fdfind" \
    "fd" "fd" "fd-find" "fd-find"
  check_dep "has_cmd fzf" \
    "fzf" "fzf" "fzf" "fzf"
  if [[ "$COMPOSITOR" == "hyprland" ]]; then
    check_dep "[[ -x /usr/lib/xdg-desktop-portal-hyprland || -x /usr/libexec/xdg-desktop-portal-hyprland ]] || has_cmd xdg-desktop-portal-hyprland" \
      "xdg-desktop-portal-hyprland" "xdg-desktop-portal xdg-desktop-portal-hyprland" "xdg-desktop-portal xdg-desktop-portal-hyprland" "xdg-desktop-portal xdg-desktop-portal-hyprland"
  else
    check_dep "[[ -x /usr/lib/xdg-desktop-portal-gtk || -x /usr/libexec/xdg-desktop-portal-gtk || -x /usr/lib/xdg-desktop-portal-cosmic || -x /usr/libexec/xdg-desktop-portal-cosmic ]]" \
      "xdg-desktop-portal-gtk" "xdg-desktop-portal xdg-desktop-portal-gtk" "xdg-desktop-portal xdg-desktop-portal-gtk" "xdg-desktop-portal xdg-desktop-portal-gtk"
  fi

  if [[ ${#missing_cmds[@]} -eq 0 ]]; then
    ok "All core runtime dependencies are present."
    return 0
  fi

  printf '\n'
  warn "Missing core dependencies: ${missing_cmds[*]}"

  case "$DISTRO_FAMILY" in
    arch)
      local cmd="sudo pacman -S --needed ${missing_arch[*]}"
      info "Install command (Arch / CachyOS / EndeavourOS):"
      printf '    %s\n' "$cmd"
      if [[ "$ASSUME_YES" -eq 0 ]] && [[ -t 0 ]] && has_cmd pacman; then
        if confirm "Install missing packages with pacman now?" "n"; then
          sudo pacman -S --needed "${missing_arch[@]}"
        fi
      fi
      ;;
    fedora)
      local cmd="sudo dnf install ${missing_fedora[*]}"
      info "Install command (Fedora):"
      printf '    %s\n' "$cmd"
      if [[ "$ASSUME_YES" -eq 0 ]] && [[ -t 0 ]] && has_cmd dnf; then
        if confirm "Install missing packages with dnf now?" "n"; then
          sudo dnf install "${missing_fedora[@]}"
        fi
      fi
      ;;
    debian)
      info "Install command (Debian / Ubuntu — Hyprland may require backports or a PPA):"
      printf '    sudo apt update && sudo apt install %s\n' "${missing_debian[*]}"
      ;;
    nixos)
      info "NixOS: add programs.hyprland.enable = true; and the missing packages to environment.systemPackages:"
      printf '    %s\n' "${missing_cmds[*]}"
      ;;
    *)
      info "Install the following packages using your distribution's package manager:"
      printf '    %s\n' "${missing_cmds[*]}"
      ;;
  esac
}

# --- Source / Release acquisition -------------------------------------------

WORK_TMP=""
# A binary on its way to its place.
NEW_BIN=""
cleanup_tmp() {
  if [[ -n "$WORK_TMP" && -d "$WORK_TMP" ]]; then
    rm -rf "$WORK_TMP"
  fi
  if [[ -n "$NEW_BIN" ]]; then
    rm -f "$NEW_BIN"
  fi
}

# Its installer failed, and could not undo itself either (its exit code 70).
LOGIN_BROKEN=0
LOGIN_BROKEN_SAYS="The login screen is only half installed: do NOT restart before asking for help"

# However it ends, also by a later step that fails: the last thing said, so
# that nothing above it hides it, and never a success.
at_exit() {
  local rc=$?
  cleanup_tmp || true
  if [[ "$LOGIN_BROKEN" -eq 1 ]]; then
    err "$LOGIN_BROKEN_SAYS"
    [[ "$rc" -ne 0 ]] || rc=1
  fi
  exit "$rc"
}
trap at_exit EXIT

BIN_SRC_DIR=""
ASSETS_ROOT="${SCRIPT_DIR}"

choose_install_mode() {
  if [[ -n "$MODE" ]]; then
    return 0
  fi

  # If local prebuilt binaries already exist in target/release, reuse them
  if [[ -x "${SCRIPT_DIR}/target/release/lume-bar" ]]; then
    MODE="local-target"
    return 0
  fi

  if [[ "$ASSUME_YES" -eq 1 || ! -t 0 ]]; then
    MODE="release"
    return 0
  fi

  step "Select installation source"
  printf '  1) Download prebuilt GitHub Release (recommended, fastest)\n'
  printf '  2) Build from source with Cargo (requires Rust toolchain)\n'
  local choice
  printf '  Choose [1/2] (default 1): '
  read -r choice || choice="1"
  case "${choice:-1}" in
    2) MODE="source" ;;
    *) MODE="release" ;;
  esac
}

prepare_from_source() {
  step "Building LumeOS workspace from source"
  [[ -f "${SCRIPT_DIR}/Cargo.toml" ]] || die "Cargo.toml not found in ${SCRIPT_DIR}; cannot build from source"
  has_cmd cargo || die "cargo not found in PATH — install Rust via https://rustup.rs"

  (
    cd "${SCRIPT_DIR}"
    cargo build --release --workspace
  )
  BIN_SRC_DIR="${SCRIPT_DIR}/target/release"
  ASSETS_ROOT="${SCRIPT_DIR}"
}

prepare_from_release() {
  step "Downloading LumeOS prebuilt release (${LUMEOS_REPO})"

  local arch
  arch="$(uname -m)"
  if [[ "$arch" != "x86_64" ]]; then
    die "Prebuilt release tarballs are only published for x86_64 (detected: ${arch}). Use --from-source."
  fi

  has_cmd curl || die "curl is required for --from-release"
  has_cmd sha256sum || die "sha256sum is required to verify release checksums"
  has_cmd tar || die "tar is required to extract release archives"
  has_cmd zstd || die "zstd is required to extract .tar.zst archives"

  WORK_TMP="$(mktemp -d)"
  local base_url
  if [[ -n "$LUMEOS_VERSION" ]]; then
    base_url="https://github.com/${LUMEOS_REPO}/releases/download/${LUMEOS_VERSION}"
  else
    base_url="https://github.com/${LUMEOS_REPO}/releases/latest/download"
  fi

  local tarball="lumeos-x86_64-linux.tar.zst"
  local sums="SHA256SUMS.txt"

  info "Fetching ${base_url}/${tarball}"
  curl -fL --retry 3 --progress-bar -o "${WORK_TMP}/${tarball}" "${base_url}/${tarball}" \
    || die "Failed to download ${tarball}. If no release is published yet, run with --from-source."

  info "Fetching ${base_url}/${sums}"
  curl -fsSL --retry 3 -o "${WORK_TMP}/${sums}" "${base_url}/${sums}" \
    || die "Failed to download ${sums} for checksum verification."

  # Verify only the tarball entry from SHA256SUMS.txt
  (
    cd "${WORK_TMP}"
    grep -E "[[:space:]](\./)?${tarball}$" "${sums}" > "${sums}.tarball" \
      || die "Entry for ${tarball} not found in ${sums}"
    sha256sum -c "${sums}.tarball"
  )
  ok "SHA256 checksum verified"

  mkdir -p "${WORK_TMP}/extract"
  tar --zstd -xf "${WORK_TMP}/${tarball}" -C "${WORK_TMP}/extract"

  # Support both flat archive layout and a single top-level directory
  local extracted="${WORK_TMP}/extract"
  if [[ ! -d "${extracted}/bin" ]]; then
    local sub
    sub="$(find "${extracted}" -mindepth 1 -maxdepth 1 -type d | head -n 1 || true)"
    if [[ -n "$sub" && -d "${sub}/bin" ]]; then
      extracted="$sub"
    fi
  fi

  if [[ -d "${extracted}/bin" ]]; then
    BIN_SRC_DIR="${extracted}/bin"
  else
    BIN_SRC_DIR="${extracted}"
  fi

  # Prefer local checkout assets if running from repo, else use extracted bundle
  if [[ ! -f "${SCRIPT_DIR}/Cargo.toml" ]]; then
    ASSETS_ROOT="${extracted}"
  fi
}

# --- Installation helpers ---------------------------------------------------

rewrite_exec_prefix() {
  local src="$1" dst="$2"
  mkdir -p "$(dirname "$dst")"
  sed -E \
    -e "s|@BINDIR@|${BIN_DIR}|g" \
    -e "s|@SCRIPTDIR@|${LUME_SCRIPTS_DIR}|g" \
    -e "s|/home/[^/]+/\.local/bin/|${BIN_DIR}/|g" \
    -e "s|%h/\.local/bin/|${BIN_DIR}/|g" \
    -e "s|%h/\.local/share/lumeos/scripts/|${LUME_SCRIPTS_DIR}/|g" \
    "$src" > "$dst"
}

_install_binary() {
  local src="${BIN_SRC_DIR}/$1" dst="${BIN_DIR}/$1"
  # Already in place.
  if [[ "${BIN_SRC_DIR}" -ef "${BIN_DIR}" ]]; then
    return 0
  fi
  # A link left by a development setup is replaced too: Dive only trusts a regular file here.
  if [[ ! -L "$dst" && "$src" -ef "$dst" ]]; then
    return 0
  fi
  # Whole or not at all: an install that is cut leaves the binary of before.
  # What stops here is cleaned by the trap.
  NEW_BIN="$(mktemp "${BIN_DIR}/.$1.XXXXXX")"
  install -m755 "$src" "$NEW_BIN"
  mv -fT "$NEW_BIN" "$dst"
  NEW_BIN=""
}

# Dive takes an app of LumeOS for one only where nobody else can change it. The mode of a folder of the
# user is theirs: this only says it.
_warn_shared_bin_dir() {
  local dir
  for dir in "${PREFIX%/*}" "${PREFIX}" "${BIN_DIR}"; do
    [[ -n "$dir" && -d "$dir" ]] || continue
    if [[ -L "$dir" ]]; then
      warn "${dir} is a link: Dive will not click in the LumeOS apps installed there"
    elif [[ -n "$(find "$dir" -maxdepth 0 -perm /022 2>/dev/null)" ]]; then
      warn "others can write to ${dir}: Dive will not click in the LumeOS apps installed there (chmod go-w to allow it)"
    fi
  done
}

install_binaries() {
  step "Installing binaries to ${BIN_DIR}"
  # 0755 whatever the umask is, and only for the folders that are not there yet.
  _mkdir_owned "${BIN_DIR}" ""
  _warn_shared_bin_dir

  local installed=0
  for bin in "${BINARIES[@]}"; do
    if [[ -x "${BIN_SRC_DIR}/${bin}" ]]; then
      _install_binary "${bin}"
      ok "${bin}"
      installed=$((installed + 1))
    else
      warn "binary not found in ${BIN_SRC_DIR}: ${bin}"
    fi
  done

  for bin in "${OPTIONAL_BINARIES[@]}"; do
    if [[ -x "${BIN_SRC_DIR}/${bin}" ]]; then
      _install_binary "${bin}"
      ok "${bin}"
      installed=$((installed + 1))
    fi
  done

  if [[ "$installed" -eq 0 ]]; then
    die "No LumeOS binaries were found in ${BIN_SRC_DIR}."
  fi
}

_exec_bin() {
  local file="$1" line first rest
  line="$(awk -F= '/^Exec=/{sub(/^[^=]*=/, ""); print; exit}' "$file")"
  read -r first rest <<< "$line"
  if [[ "${first##*/}" == "env" ]]; then
    read -r first _ <<< "$rest"
  fi
  first="${first##*/}"
  printf '%s' "$first"
}

_cleanup_legacy_etc_unit() {
  local unit="$1"
  [[ "$IS_SYSTEM_PREFIX" -eq 1 && "${SYSTEMD_USER_DIR}" != "/etc/systemd/user" ]] || return 0
  local legacy="/etc/systemd/user/${unit}"
  [[ -e "$legacy" || -L "$legacy" ]] || return 0
  if _owned_by_pacman "$legacy"; then
    warn "legacy ${legacy} shadows ${SYSTEMD_USER_DIR}/${unit} (owned by a pacman package)"
    return 0
  fi
  if [[ $EUID -eq 0 || -w "/etc/systemd/user" ]]; then
    rm -f "$legacy"
    ok "removed legacy ${legacy} (superseded by ${SYSTEMD_USER_DIR}/${unit})"
  else
    warn "legacy ${legacy} shadows ${SYSTEMD_USER_DIR}/${unit}; remove with: sudo rm -f '${legacy}'"
  fi
}

install_desktop_dbus_portal() {
  step "Installing desktop entries, D-Bus services, and XDG portal"
  mkdir -p "${APPS_DIR}" "${DBUS_DIR}" "${PORTALS_DIR}" "${SYSTEMD_USER_DIR}"

  shopt -s nullglob

  # Desktop files (from source tree or release bundle)
  local desktop_files=(
    "${ASSETS_ROOT}"/apps/lume-*/data/org.lumeos.*.desktop
    "${ASSETS_ROOT}"/share/applications/org.lumeos.*.desktop
  )
  for f in "${desktop_files[@]}"; do
    local base exec_bin
    base="$(basename "$f")"
    exec_bin="$(_exec_bin "$f")"
    if [[ "$exec_bin" == lume-* && ! -x "${BIN_DIR}/${exec_bin}" ]] && ! has_cmd "$exec_bin"; then
      rm -f "${APPS_DIR}/${base}"
      info "skip desktop: ${base} (${exec_bin} not installed in ${BIN_DIR} or PATH)"
      continue
    fi
    rewrite_exec_prefix "$f" "${APPS_DIR}/${base}"
    chmod 644 "${APPS_DIR}/${base}"
    ok "desktop: ${base}"
  done

  # The icons of our own that they name
  for f in "${ASSETS_ROOT}"/apps/lume-*/data/org.lumeos.*.svg "${ASSETS_ROOT}"/share/icons/hicolor/scalable/apps/org.lumeos.*.svg; do
    install -Dm644 "$f" "${ICONS_DIR}/$(basename "$f")"
    ok "icon: $(basename "$f")"
  done

  # D-Bus & portal systemd service files
  local service_files=(
    "${ASSETS_ROOT}"/apps/lume-*/data/*.service
    "${ASSETS_ROOT}"/share/dbus-1/services/*.service
  )
  for f in "${service_files[@]}"; do
    local base exec_bin
    base="$(basename "$f")"
    if [[ "$base" == xdg-desktop-portal-*.service ]]; then
      rewrite_exec_prefix "$f" "${SYSTEMD_USER_DIR}/${base}"
      chmod 644 "${SYSTEMD_USER_DIR}/${base}"
      ok "portal systemd unit: ${base}"
      _cleanup_legacy_etc_unit "$base"
    else
      exec_bin="$(_exec_bin "$f")"
      if [[ "$exec_bin" == lume-* && ! -x "${BIN_DIR}/${exec_bin}" ]] && ! has_cmd "$exec_bin"; then
        rm -f "${DBUS_DIR}/${base}"
        info "skip D-Bus service: ${base} (${exec_bin} not installed in ${BIN_DIR} or PATH)"
        continue
      fi
      rewrite_exec_prefix "$f" "${DBUS_DIR}/${base}"
      chmod 644 "${DBUS_DIR}/${base}"
      ok "D-Bus service: ${base}"
    fi
  done

  # Portal registration file
  local portal_src=""
  if [[ -f "${ASSETS_ROOT}/apps/lume-files/data/lume-files.portal" ]]; then
    portal_src="${ASSETS_ROOT}/apps/lume-files/data/lume-files.portal"
  elif [[ -f "${ASSETS_ROOT}/share/xdg-desktop-portal/portals/lume-files.portal" ]]; then
    portal_src="${ASSETS_ROOT}/share/xdg-desktop-portal/portals/lume-files.portal"
  fi
  if [[ -n "$portal_src" ]]; then
    install -Dm644 "$portal_src" "${PORTALS_DIR}/lume-files.portal"
    ok "portal: lume-files.portal"
  fi

  # Portal routing config for XDG_CURRENT_DESKTOP=LumeOS
  local portal_conf_src=""
  if [[ -f "${ASSETS_ROOT}/apps/lume-files/data/lumeos-portals.conf" ]]; then
    portal_conf_src="${ASSETS_ROOT}/apps/lume-files/data/lumeos-portals.conf"
  elif [[ -f "${ASSETS_ROOT}/share/xdg-desktop-portal/lumeos-portals.conf" ]]; then
    portal_conf_src="${ASSETS_ROOT}/share/xdg-desktop-portal/lumeos-portals.conf"
  fi
  if [[ -n "$portal_conf_src" ]]; then
    mkdir -p "${PORTAL_CONF_DIR}"
    install -Dm644 "$portal_conf_src" "${PORTAL_CONF_DIR}/lumeos-portals.conf"
    ok "portal config: ${PORTAL_CONF_DIR}/lumeos-portals.conf"
  fi

  # Default MIME associations for XDG_CURRENT_DESKTOP=LumeOS
  # System prefix -> /etc/xdg/lumeos-mimeapps.list
  # User prefix   -> ${XDG_DATA_HOME:-$HOME/.local/share}/applications/lumeos-mimeapps.list
  # Both sit BELOW ~/.config/mimeapps.list under the XDG MIME spec (NEVER write
  # ~/.config/lumeos-mimeapps.list, which would shadow user preferences).
  local mimeapps_src="" viewer_frag="" mimeapps_dst_dir=""
  if [[ "$IS_SYSTEM_PREFIX" -eq 1 ]]; then
    mimeapps_dst_dir="${ETC_XDG_DIR}"
  else
    mimeapps_dst_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  fi
  if [[ -f "${ASSETS_ROOT}/data/xdg/lumeos-mimeapps.list" ]]; then
    mimeapps_src="${ASSETS_ROOT}/data/xdg/lumeos-mimeapps.list"
    [[ -f "${ASSETS_ROOT}/data/xdg/lumeos-mimeapps.viewer.list" ]] && viewer_frag="${ASSETS_ROOT}/data/xdg/lumeos-mimeapps.viewer.list"
  elif [[ -f "${ASSETS_ROOT}/share/lumeos/lumeos-mimeapps.list" ]]; then
    mimeapps_src="${ASSETS_ROOT}/share/lumeos/lumeos-mimeapps.list"
    [[ -f "${ASSETS_ROOT}/share/lumeos/lumeos-mimeapps.viewer.list" ]] && viewer_frag="${ASSETS_ROOT}/share/lumeos/lumeos-mimeapps.viewer.list"
  fi
  if [[ -n "$mimeapps_src" ]]; then
    local mime_tmp
    mime_tmp="$(mktemp)"
    cat "$mimeapps_src" > "$mime_tmp"
    if [[ -x "${BIN_DIR}/lume-viewer" && -n "$viewer_frag" ]]; then
      grep -v '^\[Default Applications\]$' "$viewer_frag" >> "$mime_tmp" || true
    fi
    mkdir -p "${mimeapps_dst_dir}"
    install -Dm644 "$mime_tmp" "${mimeapps_dst_dir}/lumeos-mimeapps.list"
    rm -f "$mime_tmp"
    ok "mimeapps: ${mimeapps_dst_dir}/lumeos-mimeapps.list"
  fi

  # Bundled default wallpaper (used by lume-greeter and lume-session-comp fallback)
  local wall_src=""
  if [[ -f "${ASSETS_ROOT}/assets/wallpapers/lume-default.jpg" ]]; then
    wall_src="${ASSETS_ROOT}/assets/wallpapers/lume-default.jpg"
  elif [[ -f "${ASSETS_ROOT}/share/lumeos/wallpaper.jpg" ]]; then
    wall_src="${ASSETS_ROOT}/share/lumeos/wallpaper.jpg"
  fi
  if [[ -n "$wall_src" ]]; then
    install -Dm644 "$wall_src" "${SHARE_DIR}/lumeos/wallpaper.jpg"
    ok "default wallpaper: ${SHARE_DIR}/lumeos/wallpaper.jpg"
  fi

  # Wayland session entry for display managers (greetd / SDDM / GDM)
  local session_src="${ASSETS_ROOT}/scripts/lumeos-comp.desktop"
  if [[ -f "$session_src" ]]; then
    local session_dst="/usr/share/wayland-sessions/lumeos-comp.desktop"
    if [[ $EUID -eq 0 || -w "/usr/share/wayland-sessions" ]]; then
      rewrite_exec_prefix "$session_src" "$session_dst"
      chmod 644 "$session_dst"
      ok "wayland session: ${session_dst}"
    else
      rewrite_exec_prefix "$session_src" "${SHARE_DIR}/wayland-sessions/lumeos-comp.desktop"
      chmod 644 "${SHARE_DIR}/wayland-sessions/lumeos-comp.desktop"
      info "To register LumeOS in system display managers, run:"
      info "  sudo install -Dm644 '${SHARE_DIR}/wayland-sessions/lumeos-comp.desktop' '${session_dst}'"
    fi
  fi

  shopt -u nullglob

  if has_cmd update-desktop-database; then
    update-desktop-database "${APPS_DIR}" 2>/dev/null || true
  fi
}

install_scripts() {
  step "Installing helper scripts to ${LUME_SCRIPTS_DIR}"
  mkdir -p "${LUME_SCRIPTS_DIR}" "${BIN_DIR}"

  local found_any=0
  local manifest="${LUME_SCRIPTS_DIR}/.lume-manifest"
  declare -A seen_scripts=()
  declare -A script_srcs=()
  declare -A prev_hashes=()
  declare -A new_hashes=()

  if [[ -f "$manifest" ]]; then
    local _mh _mf
    while read -r _mh _mf; do
      [[ -n "$_mh" && -n "$_mf" ]] && prev_hashes["$_mf"]="$_mh"
    done < "$manifest"
  fi

  _install_managed_file() {
    local src="$1" dst="$2" key="$3" label="$4" src_hash dst_hash
    src_hash="$(_file_sha256 "$src")"

    if [[ -L "$dst" ]]; then
      install -Dm755 "$src" "${dst}.new"
      [[ -n "${prev_hashes[$key]:-}" ]] && new_hashes["$key"]="${prev_hashes[$key]}"
      warn "preserved symlink ${dst} -> $(readlink "$dst" 2>/dev/null || printf '?') (new version saved as ${dst}.new)"
    elif [[ -e "$dst" ]]; then
      dst_hash="$(_file_sha256 "$dst")"
      if [[ "$dst_hash" == "$src_hash" ]]; then
        chmod 755 "$dst" 2>/dev/null || true
        rm -f "${dst}.new"
        new_hashes["$key"]="$src_hash"
        ok "${label} (up to date)"
      elif [[ "$FORCE_SCRIPTS" -eq 1 ]]; then
        install -Dm755 "$src" "$dst"
        rm -f "${dst}.new"
        new_hashes["$key"]="$src_hash"
        ok "${label} (forced overwrite)"
      elif [[ -n "${prev_hashes[$key]:-}" && "${prev_hashes[$key]}" == "$dst_hash" ]]; then
        install -Dm755 "$src" "$dst"
        rm -f "${dst}.new"
        new_hashes["$key"]="$src_hash"
        ok "${label} (updated)"
      else
        install -Dm755 "$src" "${dst}.new"
        [[ -n "${prev_hashes[$key]:-}" ]] && new_hashes["$key"]="${prev_hashes[$key]}"
        warn "preserved modified ${dst} (new version saved as ${dst}.new; pass --force-scripts to overwrite)"
      fi
    else
      install -Dm755 "$src" "$dst"
      rm -f "${dst}.new"
      new_hashes["$key"]="$src_hash"
      ok "${label}"
    fi
  }

  _install_one_script() {
    local src="$1" base
    [[ -f "$src" ]] || return 0
    base="$(basename "$src")"
    [[ -z "${seen_scripts[$base]:-}" ]] || return 0
    seen_scripts["$base"]=1
    script_srcs["$base"]="$src"
    _install_managed_file "$src" "${LUME_SCRIPTS_DIR}/${base}" "$base" "script: ${base}"
    found_any=1
  }

  for s in "${HELPER_SCRIPTS[@]}"; do
    if [[ -f "${ASSETS_ROOT}/scripts/${s}" ]]; then
      _install_one_script "${ASSETS_ROOT}/scripts/${s}"
    elif [[ -f "${ASSETS_ROOT}/share/lumeos/scripts/${s}" ]]; then
      _install_one_script "${ASSETS_ROOT}/share/lumeos/scripts/${s}"
    elif [[ -f "${ASSETS_ROOT}/themes/bin/${s}" ]]; then
      _install_one_script "${ASSETS_ROOT}/themes/bin/${s}"
    fi
  done

  # Automatically install all *.py and *.sh helper scripts present in scripts/
  shopt -s nullglob
  for f in \
    "${ASSETS_ROOT}"/scripts/*.py \
    "${ASSETS_ROOT}"/scripts/*.sh \
    "${ASSETS_ROOT}"/share/lumeos/scripts/*.py \
    "${ASSETS_ROOT}"/share/lumeos/scripts/*.sh \
    "${ASSETS_ROOT}"/themes/bin/*.py \
    "${ASSETS_ROOT}"/themes/bin/*.sh; do
    _install_one_script "$f"
  done
  shopt -u nullglob

  # Expose CLI helpers on PATH using the same hash-manifest + symlink protection
  for s in "${PATH_BIN_SCRIPTS[@]}"; do
    if [[ -n "${script_srcs[$s]:-}" && -f "${script_srcs[$s]}" ]]; then
      _install_managed_file "${script_srcs[$s]}" "${BIN_DIR}/${s}" "bin/${s}" "bin script: ${s}"
    fi
  done

  # Persist hash manifest atomically (covers both LUME_SCRIPTS_DIR and BIN_DIR scripts)
  if [[ "$found_any" -eq 1 ]]; then
    local manifest_tmp="${manifest}.tmp.$$"
    : > "$manifest_tmp"
    local _k
    for _k in "${!new_hashes[@]}"; do
      printf '%s  %s\n' "${new_hashes[$_k]}" "$_k"
    done | LC_ALL=C sort > "$manifest_tmp"
    chmod 644 "$manifest_tmp"
    mv -f "$manifest_tmp" "$manifest"
  fi

  # Privileged Software Update helper + Polkit policy (root system installs ONLY;
  # never installed into ~/.local/bin or user-writable locations).
  if [[ "$IS_SYSTEM_PREFIX" -eq 1 && $EUID -eq 0 ]]; then
    if [[ -f "${ASSETS_ROOT}/scripts/lume-update-helper" ]]; then
      install -Dm755 -o root -g root "${ASSETS_ROOT}/scripts/lume-update-helper" /usr/lib/lumeos/lume-update-helper
      ok "privileged helper: /usr/lib/lumeos/lume-update-helper"
    fi
    if [[ -f "${ASSETS_ROOT}/data/polkit/org.lumeos.update.policy" ]]; then
      install -Dm644 -o root -g root "${ASSETS_ROOT}/data/polkit/org.lumeos.update.policy" /usr/share/polkit-1/actions/org.lumeos.update.policy
      ok "polkit policy: /usr/share/polkit-1/actions/org.lumeos.update.policy"
    fi
  fi

  # PAM service of the screen locker. Root installs add it (an existing file
  # is the admin's and stays); without it lume-lock falls back to
  # /etc/pam.d/swaylock, then /etc/pam.d/login.
  if [[ -f "${ASSETS_ROOT}/packaging/pam/lume-lock" ]]; then
    if [[ -e /etc/pam.d/lume-lock ]]; then
      :
    elif [[ $EUID -eq 0 ]]; then
      install -Dm644 -o root -g root "${ASSETS_ROOT}/packaging/pam/lume-lock" /etc/pam.d/lume-lock
      ok "PAM service: /etc/pam.d/lume-lock"
    else
      warn "lume-lock: /etc/pam.d/lume-lock missing (falls back to swaylock/login); add it with: sudo install -Dm644 ${ASSETS_ROOT}/packaging/pam/lume-lock /etc/pam.d/lume-lock"
    fi
  fi

  if [[ "$found_any" -eq 0 ]]; then
    warn "No helper scripts found under ${ASSETS_ROOT}/scripts"
  fi
}

install_systemd_units() {
  step "Installing systemd user units to ${SYSTEMD_USER_DIR}"
  mkdir -p "${SYSTEMD_USER_DIR}"

  local installed=0
  for unit in "${SYSTEMD_UNITS[@]}"; do
    local src=""
    if [[ -f "${ASSETS_ROOT}/systemd/${unit}" ]]; then
      src="${ASSETS_ROOT}/systemd/${unit}"
    elif [[ -f "${ASSETS_ROOT}/lib/systemd/user/${unit}" ]]; then
      src="${ASSETS_ROOT}/lib/systemd/user/${unit}"
    fi
    if [[ -n "$src" ]]; then
      rewrite_exec_prefix "$src" "${SYSTEMD_USER_DIR}/${unit}"
      chmod 644 "${SYSTEMD_USER_DIR}/${unit}"
      ok "unit: ${unit}"
      _cleanup_legacy_etc_unit "$unit"
      installed=$((installed + 1))
    fi
  done

  if [[ "$installed" -eq 0 ]]; then
    warn "No systemd user units found in ${ASSETS_ROOT}/systemd"
  elif has_cmd systemctl && systemctl --user show-environment >/dev/null 2>&1; then
    systemctl --user daemon-reload 2>/dev/null || true
  fi
}

_mkdir_owned() {
  local dir="$1" owner="$2" parent
  if [[ -d "$dir" ]]; then
    return 0
  fi
  parent="$(dirname "$dir")"
  if [[ "$parent" != "$dir" ]]; then
    _mkdir_owned "$parent" "$owner"
  fi
  mkdir -m 0755 "$dir"
  if [[ -n "$owner" ]]; then
    chown "$owner" "$dir"
  fi
}

seed_default_config() {
  step "Ensuring LumeOS user configuration"
  local target_config_dir="${CONFIG_DIR}"
  local target_cache_dir="${CACHE_DIR}"
  local target_owner=""

  if [[ $EUID -eq 0 ]]; then
    if [[ -n "${SUDO_USER:-}" && "${SUDO_USER}" != "root" ]]; then
      local sudo_entry="" sudo_uid="" sudo_gid="" sudo_home=""
      sudo_entry="$(getent passwd "${SUDO_USER}" 2>/dev/null || true)"
      IFS=: read -r _ _ sudo_uid sudo_gid _ sudo_home _ <<< "$sudo_entry"
      if [[ -z "$sudo_home" || "$sudo_home" == "/" || ! -d "$sudo_home" || -z "$sudo_uid" || -z "$sudo_gid" ]]; then
        info "Could not resolve home directory for SUDO_USER=${SUDO_USER}; skipping user config seeding."
        return 0
      fi
      target_config_dir="${sudo_home}/.config/lumeos"
      target_cache_dir="${sudo_home}/.cache/lumeos"
      target_owner="${sudo_uid}:${sudo_gid}"
    else
      info "Running as root without SUDO_USER; skipping user config seeding (lume-session-comp seeds on first login)."
      return 0
    fi
  fi

  _mkdir_owned "${target_config_dir}" "${target_owner}"
  _mkdir_owned "${target_cache_dir}" "${target_owner}"

  local settings_file="${target_config_dir}/settings.json"
  if [[ ! -e "$settings_file" && ! -L "$settings_file" ]]; then
    cat > "$settings_file" <<'EOF'
{
  "theme": "dark",
  "blur_enabled": true,
  "dock_favorites": [
    "org.lumeos.files",
    "org.lumeos.term",
    "org.lumeos.settings",
    "org.lumeos.monitor",
    "org.lumeos.edit",
    "org.lumeos.calc"
  ]
}
EOF
    chmod 0644 "$settings_file"
    if [[ -n "$target_owner" ]]; then
      chown "$target_owner" "$settings_file"
    fi
    ok "created default ${settings_file}"
  else
    ok "existing ${settings_file} preserved"
  fi

  local wall_file="${target_config_dir}/wallpaper"
  if [[ ! -e "$wall_file" && ! -L "$wall_file" && -f "${SHARE_DIR}/lumeos/wallpaper.jpg" ]]; then
    printf '%s\n' "${SHARE_DIR}/lumeos/wallpaper.jpg" > "$wall_file"
    chmod 0644 "$wall_file"
    if [[ -n "$target_owner" ]]; then
      chown "$target_owner" "$wall_file"
    fi
    ok "seeded default wallpaper in ${wall_file}"
  fi
}

install_greeter() {
  step "Installing LumeOS greetd + lume-greeter"
  local greeter_script="${ASSETS_ROOT}/scripts/greeter/install-greeter.sh"
  [[ -x "$greeter_script" ]] || { warn "Greeter installer not found at ${greeter_script}"; return 0; }
  local comp_bin="${LUME_COMP_BIN:-}" greeter_bin="${LUME_GREETER_BIN:-}"
  if [[ -x "${BIN_DIR}/lume-comp" ]]; then
    comp_bin="${BIN_DIR}/lume-comp"
  fi
  if [[ -x "${BIN_DIR}/lume-greeter" ]]; then
    greeter_bin="${BIN_DIR}/lume-greeter"
  fi
  [[ -x "$comp_bin" && -x "$greeter_bin" ]] || { warn "Greeter skipped: lume-comp or lume-greeter is not built"; return 0; }
  has_cmd patchelf || { warn "Greeter skipped: patchelf is not installed"; return 0; }
  # The library lume-comp was built with goes along with it.
  local display_info
  display_info="$(ldd "$comp_bin" 2>/dev/null | sed -n 's/^[[:space:]]*libdisplay-info[^ ]* => \(\/[^ ]*\) .*/\1/p' || true)"
  [[ -f "$display_info" ]] || { warn "Greeter skipped: the libdisplay-info of ${comp_bin} is not installed"; return 0; }
  # The installer only takes binaries from a package directory with MD5SUMS.
  local pkg
  pkg="$(mktemp -d)"
  if ! "${ASSETS_ROOT}/scripts/greeter/make-package.sh" "$pkg" "$comp_bin" "$greeter_bin" "$display_info"; then
    rm -rf "$pkg"
    warn "Greeter skipped: its package could not be made"
    return 0
  fi
  local as_root=()
  if [[ $EUID -ne 0 ]]; then
    has_cmd sudo || { warn "Root privileges required to install greetd/lume-greeter; run: sudo ${pkg}/install-greeter.sh"; return 0; }
    as_root=(sudo)
  fi
  # It undoes what it did when it fails, and says why.
  local rc=0
  "${as_root[@]}" "${pkg}/install-greeter.sh" || rc=$?
  case $rc in
    0) ;;
    70) LOGIN_BROKEN=1; err "$LOGIN_BROKEN_SAYS" ;;
    *) warn "The login screen was not installed; the one in use stays" ;;
  esac
  rm -rf "$pkg"
}

# --- Optional components ----------------------------------------------------

install_hypr_preset() {
  step "Installing Hyprland Lua preset to ${CONFIG_DIR}/hypr"

  local src_hypr="${ASSETS_ROOT}/hypr"
  [[ -d "$src_hypr" ]] || { warn "Hyprland preset directory not found at ${src_hypr}"; return 0; }

  local dst_hypr="${CONFIG_DIR}/hypr"
  if [[ -d "$dst_hypr" ]]; then
    local ts backup
    ts="$(date +%Y%m%d-%H%M%S)"
    backup="${dst_hypr}.bak-${ts}"
    cp -a "$dst_hypr" "$backup"
    ok "backed up existing ${dst_hypr} -> ${backup}"
  fi

  mkdir -p "$dst_hypr"
  cp -a "${src_hypr}/." "${dst_hypr}/"
  ok "installed preset to ${dst_hypr}"

  printf '\n'
  info "Your ~/.config/hypr was NOT modified."
  info "To load the LumeOS Hyprland preset, choose one of the following:"
  printf '\n'
  printf '  Option A (Lua config — ~/.config/hypr/hyprland.lua):\n'
  printf '    package.path = "%s/?.lua;" .. package.path\n' "${dst_hypr}"
  printf '    dofile("%s/hyprland.lua")\n' "${dst_hypr}"
  printf '\n'
  printf '  Option B (Traditional hyprland.conf — source individual modules):\n'
  printf '    source = %s/hyprland.conf\n' "${dst_hypr}"
  printf '\n'
  info "If replacing ~/.config/hypr completely, back it up first:"
  printf '    mv ~/.config/hypr ~/.config/hypr.bak-$(date +%%Y%%m%%d-%%H%%M%%S)\n'
}

install_themes() {
  step "Installing LumeOS themes"
  local theme_script=""
  if [[ -x "${ASSETS_ROOT}/themes/install-themes.sh" ]]; then
    theme_script="${ASSETS_ROOT}/themes/install-themes.sh"
  elif [[ -x "${ASSETS_ROOT}/themes/install.sh" ]]; then
    theme_script="${ASSETS_ROOT}/themes/install.sh"
  fi

  if [[ -n "$theme_script" ]]; then
    "$theme_script"
    ok "themes installed via $(basename "$theme_script")"
  else
    warn "Theme installer script not found under ${ASSETS_ROOT}/themes/"
  fi
}

install_icons() {
  step "Setting up LumeOS icons"
  local icon_script=""
  if [[ -x "${ASSETS_ROOT}/scripts/setup-icons.sh" ]]; then
    icon_script="${ASSETS_ROOT}/scripts/setup-icons.sh"
  elif [[ -x "${LUME_SCRIPTS_DIR}/setup-icons.sh" ]]; then
    icon_script="${LUME_SCRIPTS_DIR}/setup-icons.sh"
  fi

  if [[ -z "$icon_script" ]]; then
    warn "scripts/setup-icons.sh not found"
    return 0
  fi

  "$icon_script"
  ok "icons configured"
}

build_hypr_plugins() {
  step "Building optional Hyprland plugins"
  local plugins_dir="${ASSETS_ROOT}/hypr/plugins"
  [[ -d "$plugins_dir" ]] || { warn "Plugins directory not found at ${plugins_dir}"; return 0; }

  local built=0
  if [[ -x "${plugins_dir}/lume-winanim/build.sh" ]]; then
    info "Building lume-winanim plugin..."
    "${plugins_dir}/lume-winanim/build.sh"
    ok "built lume-winanim plugin"
    built=1
  fi

  if [[ -x "${plugins_dir}/build-hyprbars.sh" ]]; then
    info "Building patched hyprbars plugin..."
    "${plugins_dir}/build-hyprbars.sh"
    ok "built hyprbars plugin"
    built=1
  fi

  if [[ "$built" -eq 0 ]]; then
    warn "No buildable Hyprland plugin scripts found in ${plugins_dir}"
  else
    info "Plugins take effect on your next Hyprland login (never hot-reload plugins)."
  fi
}

enable_systemd_services() {
  step "Enabling LumeOS systemd user services"
  if ! has_cmd systemctl; then
    warn "systemctl not found; skipping service enablement."
    return 0
  fi

  if [[ $EUID -eq 0 ]]; then
    local unit
    for unit in "${ENABLE_UNITS[@]}"; do
      if [[ -f "${SYSTEMD_USER_DIR}/${unit}" ]]; then
        systemctl --global enable "$unit" 2>/dev/null \
          && ok "enabled globally: ${unit}" \
          || warn "could not enable globally: ${unit}"
      fi
    done
    return 0
  fi

  if ! systemctl --user show-environment >/dev/null 2>&1; then
    warn "systemd --user session unavailable; skipping service enablement."
    return 0
  fi

  systemctl --user daemon-reload
  for unit in "${ENABLE_UNITS[@]}"; do
    if [[ -f "${SYSTEMD_USER_DIR}/${unit}" ]]; then
      systemctl --user enable --now "$unit" 2>/dev/null \
        && ok "enabled & started ${unit}" \
        || warn "enabled ${unit} (will start in active graphical session)"
    fi
  done
}

# --- Main flow --------------------------------------------------------------

detect_distro
resolve_compositor
if [[ "$COMPOSITOR" == "hyprland" ]]; then
  ENABLE_UNITS=(lume-bar.service lume-launcherd.service "${ENABLE_UNITS[@]}")
fi
check_dependencies
choose_install_mode

case "$MODE" in
  bin-dir)
    [[ -d "$CUSTOM_BIN_DIR" ]] || die "--bin-dir directory does not exist: ${CUSTOM_BIN_DIR}"
    step "Using prebuilt binaries in ${CUSTOM_BIN_DIR}"
    BIN_SRC_DIR="${CUSTOM_BIN_DIR}"
    ASSETS_ROOT="${SCRIPT_DIR}"
    ;;
  local-target)
    step "Using existing local build in ${SCRIPT_DIR}/target/release"
    BIN_SRC_DIR="${SCRIPT_DIR}/target/release"
    ASSETS_ROOT="${SCRIPT_DIR}"
    ;;
  source)
    prepare_from_source
    ;;
  release)
    prepare_from_release
    ;;
  *)
    die "Unexpected install mode: ${MODE}"
    ;;
esac

install_binaries
install_desktop_dbus_portal
install_scripts
install_systemd_units
seed_default_config

[[ "$WITH_GREETER" -eq 1 ]]    && install_greeter
[[ "$WITH_HYPR" -eq 1 ]]       && install_hypr_preset
[[ "$WITH_THEMES" -eq 1 ]]     && install_themes
[[ "$WITH_ICONS" -eq 1 ]]      && install_icons
[[ "$WITH_PLUGINS" -eq 1 ]]    && build_hypr_plugins
if [[ "$ENABLE_SERVICES" -eq 1 || "$IS_SYSTEM_PREFIX" -eq 1 ]]; then
  enable_systemd_services
fi

step "Running lume-doctor"
if [[ -x "${BIN_DIR}/lume-doctor" ]]; then
  "${BIN_DIR}/lume-doctor" || true
elif [[ -x "${SCRIPT_DIR}/scripts/lume-doctor" ]]; then
  "${SCRIPT_DIR}/scripts/lume-doctor" || true
fi

step "LumeOS installation complete!"
case ":${PATH}:" in
  *":${BIN_DIR}:"*) ;;
  *)
    warn "${BIN_DIR} is not on your \$PATH."
    info "Add this line to ~/.bashrc or ~/.zshrc:"
    printf '    export PATH="%s:$PATH"\n' "${BIN_DIR}"
    ;;
esac

printf '\n'
info "Next steps:"
[[ "$ENABLE_SERVICES" -eq 0 && "$IS_SYSTEM_PREFIX" -eq 0 ]] && printf '  - Enable background services:  ./install.sh --enable-services\n'
[[ "$WITH_HYPR" -eq 0 ]]       && printf '  - Install Hyprland preset:     ./install.sh --with-hypr\n'
[[ "$WITH_THEMES" -eq 0 ]]     && printf '  - Install GTK/Qt themes:       ./install.sh --with-themes\n'
[[ "$WITH_ICONS" -eq 0 ]]      && printf '  - Set up icon theme & fonts:   ./install.sh --with-icons\n'
[[ "$WITH_PLUGINS" -eq 0 ]]    && printf '  - Build Hyprland plugins:      ./install.sh --with-plugins\n'
printf '  - Re-run diagnostics anytime:  lume-doctor (or lume-doctor --markdown for bug reports)\n'
