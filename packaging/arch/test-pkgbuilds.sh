#!/usr/bin/env bash
# Validate Arch/CachyOS PKGBUILDs and install hooks without building packages.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

PKG_COMP="${SCRIPT_DIR}/PKGBUILD.lume-comp"
PKG_DESKTOP="${SCRIPT_DIR}/PKGBUILD.lumeos-desktop"
INSTALL_HOOK="${SCRIPT_DIR}/lumeos-desktop.install"

PASS=0
FAIL=0
SKIP=0

TMP_ROOT="$(mktemp -d)"
cleanup() {
  rm -rf "${TMP_ROOT}"
}
trap cleanup EXIT

ok() {
  PASS=$((PASS + 1))
  printf '  [PASS] %s\n' "$*"
}

fail() {
  FAIL=$((FAIL + 1))
  printf '  [FAIL] %s\n' "$*" >&2
}

skip() {
  SKIP=$((SKIP + 1))
  printf '  [SKIP] %s\n' "$*"
}

assert_grep() {
  local pattern="$1" file="$2" desc="$3"
  if grep -Eq -- "$pattern" "$file"; then
    ok "$desc"
  else
    fail "$desc (pattern not found: ${pattern})"
  fi
}

assert_not_grep() {
  local pattern="$1" file="$2" desc="$3"
  if grep -Ev '^[[:space:]]*#' "$file" | grep -Eq -- "$pattern"; then
    fail "$desc (unexpected match: ${pattern})"
  else
    ok "$desc"
  fi
}

printf '== 1. Bash syntax checks (bash -n) ==\n'
for f in "${PKG_COMP}" "${PKG_DESKTOP}" "${INSTALL_HOOK}" "${BASH_SOURCE[0]}"; do
  if bash -n "$f"; then
    ok "bash -n $(basename "$f")"
  else
    fail "bash -n $(basename "$f")"
  fi
done

printf '\n== 2. Metadata & .SRCINFO validation ==\n'
if command -v makepkg >/dev/null 2>&1; then
  # 2a. PKGBUILD.lume-comp
  comp_dir="${TMP_ROOT}/lume-comp"
  mkdir -p "${comp_dir}"
  cp "${PKG_COMP}" "${comp_dir}/PKGBUILD"
  if (cd "${comp_dir}" && makepkg --printsrcinfo > "${comp_dir}/.SRCINFO"); then
    ok "makepkg --printsrcinfo (PKGBUILD.lume-comp)"
    assert_grep '^pkgbase = lume-comp$' "${comp_dir}/.SRCINFO" "lume-comp pkgbase"
    assert_grep '^pkgname = lume-comp$' "${comp_dir}/.SRCINFO" "lume-comp pkgname"
    assert_grep '^[[:space:]]+license = GPL-3\.0-only$' "${comp_dir}/.SRCINFO" "lume-comp license"
    assert_grep '^[[:space:]]+depends = libdisplay-info$' "${comp_dir}/.SRCINFO" "lume-comp depends on libdisplay-info"
    assert_grep '^[[:space:]]+depends = libdisplay-info\.so$' "${comp_dir}/.SRCINFO" "lume-comp pins libdisplay-info.so SONAME"
    assert_grep '^[[:space:]]+depends = libseat\.so$' "${comp_dir}/.SRCINFO" "lume-comp pins libseat.so SONAME"
    assert_grep '^[[:space:]]+depends = libinput\.so$' "${comp_dir}/.SRCINFO" "lume-comp pins libinput.so SONAME"
    assert_grep '^[[:space:]]+depends = libpixman-1\.so$' "${comp_dir}/.SRCINFO" "lume-comp pins libpixman-1.so SONAME"
    assert_grep '^[[:space:]]+depends = libxkbcommon\.so$' "${comp_dir}/.SRCINFO" "lume-comp pins libxkbcommon.so SONAME"
    assert_grep '^[[:space:]]+depends = libudev\.so$' "${comp_dir}/.SRCINFO" "lume-comp pins libudev.so SONAME"
  else
    fail "makepkg --printsrcinfo (PKGBUILD.lume-comp)"
  fi

  # 2b. PKGBUILD.lumeos-desktop
  desk_dir="${TMP_ROOT}/lumeos-desktop"
  mkdir -p "${desk_dir}"
  cp "${PKG_DESKTOP}" "${desk_dir}/PKGBUILD"
  cp "${INSTALL_HOOK}" "${desk_dir}/lumeos-desktop.install"
  if (cd "${desk_dir}" && makepkg --printsrcinfo > "${desk_dir}/.SRCINFO"); then
    ok "makepkg --printsrcinfo (PKGBUILD.lumeos-desktop)"
    assert_grep '^pkgbase = lumeos-desktop$' "${desk_dir}/.SRCINFO" "lumeos-desktop pkgbase"
    assert_grep '^pkgname = lumeos-desktop$' "${desk_dir}/.SRCINFO" "lumeos-desktop pkgname"
    assert_grep '^[[:space:]]+install = lumeos-desktop\.install$' "${desk_dir}/.SRCINFO" "lumeos-desktop install hook"
    assert_grep '^[[:space:]]+backup = etc/xdg/xdg-desktop-portal/lumeos-portals\.conf$' "${desk_dir}/.SRCINFO" "backup lumeos-portals.conf"
    assert_grep '^[[:space:]]+backup = etc/xdg/lumeos-mimeapps\.list$' "${desk_dir}/.SRCINFO" "backup lumeos-mimeapps.list"

    required_deps=(
      lume-comp noto-fonts-emoji xorg-xrdb xdg-user-dirs swaylock pacman-contrib
      pipewire wireplumber polkit-gnome xdg-desktop-portal xdg-desktop-portal-gtk
      xdg-desktop-portal-cosmic swaybg swayidle greetd brightnessctl playerctl
      wl-clipboard cliphist grim slurp fd fzf networkmanager bluez bluez-utils
      upower power-profiles-daemon kvantum qt6ct xsettingsd inter-font
      ttf-jetbrains-mono-nerd adwaita-fonts
    )
    missing_deps=()
    for dep in "${required_deps[@]}"; do
      if ! grep -Eq "^[[:space:]]+depends = ${dep}$" "${desk_dir}/.SRCINFO"; then
        missing_deps+=("${dep}")
      fi
    done
    if [[ ${#missing_deps[@]} -eq 0 ]]; then
      ok "lumeos-desktop declares all ${#required_deps[@]} required OOTB runtime depends"
    else
      fail "lumeos-desktop missing depends in .SRCINFO: ${missing_deps[*]}"
    fi

    required_optdeps=(flatpak fwupd snapper vulkan-tools gnome-network-displays)
    missing_optdeps=()
    for opt in "${required_optdeps[@]}"; do
      if ! grep -Eq "^[[:space:]]+optdepends = ${opt}:" "${desk_dir}/.SRCINFO"; then
        missing_optdeps+=("${opt}")
      fi
    done
    if [[ ${#missing_optdeps[@]} -eq 0 ]]; then
      ok "lumeos-desktop declares all ${#required_optdeps[@]} required optdepends"
    else
      fail "lumeos-desktop missing optdepends in .SRCINFO: ${missing_optdeps[*]}"
    fi
  else
    fail "makepkg --printsrcinfo (PKGBUILD.lumeos-desktop)"
  fi
else
  skip "makepkg not installed; falling back to bash metadata check"
  if bash -c '
    set -euo pipefail
    source "$1"
    [[ "${pkgname}" == "lume-comp" ]]
    printf "%s\n" "${depends[@]}" | grep -qx "libdisplay-info.so"
    source "$2"
    [[ "${pkgname}" == "lumeos-desktop" ]]
    [[ "${install}" == "lumeos-desktop.install" ]]
    printf "%s\n" "${depends[@]}" | grep -qx "lume-comp"
  ' _ "${PKG_COMP}" "${PKG_DESKTOP}"; then
    ok "fallback bash metadata check passed"
  else
    fail "fallback bash metadata check failed"
  fi
fi

printf '\n== 3. Packaging invariants & zero /usr/local/bin leak checks ==\n'
assert_not_grep '/etc/systemd/user' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop never targets /etc/systemd/user"
assert_grep '/usr/lib/systemd/user' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop targets /usr/lib/systemd/user"
assert_not_grep 'install-greeter\.sh' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop does not ship broken install-greeter.sh"
assert_not_grep 'pkgdir.*/etc/greetd/config\.toml' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop never clobbers /etc/greetd/config.toml"
assert_grep 'greetd\.config\.toml' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop installs /usr/share/lumeos/greeter/greetd.config.toml"
assert_not_grep '/usr/share/cosmic' "${PKG_COMP}" "PKGBUILD.lume-comp avoids file conflict with cosmic-comp"
assert_grep 'pkgdir.*/usr/bin/lume-comp' "${PKG_COMP}" "PKGBUILD.lume-comp installs /usr/bin/lume-comp"

# Verify all expected binaries and launchers are listed in PKGBUILD.lumeos-desktop
expected_bins=(
  lume-viewer lume-bar lume-files lume-settings lume-term lume-edit lume-calc
  lume-player lume-monitor lume-launcher-ui lume-launcherd lume-launchpad
  lume-cosmic-theme lume-greeter lume-desktop lume-hints
)
missing_bins=()
for b in "${expected_bins[@]}"; do
  if ! grep -Eq "(^|[[:space:]])${b}([[:space:]]|$)" "${PKG_DESKTOP}"; then
    missing_bins+=("${b}")
  fi
done
if [[ ${#missing_bins[@]} -eq 0 ]]; then
  ok "PKGBUILD.lumeos-desktop covers all ${#expected_bins[@]} LumeOS binaries"
else
  fail "PKGBUILD.lumeos-desktop missing binaries: ${missing_bins[*]}"
fi

expected_launchers=(
  lume-session-comp lume-greeter-session lume-doctor
  lume-lock-session lume-firstboot-setup lume-update-helper
)
missing_launchers=()
for l in "${expected_launchers[@]}"; do
  if ! grep -Fq "${l}" "${PKG_DESKTOP}"; then
    missing_launchers+=("${l}")
  fi
done
if [[ ${#missing_launchers[@]} -eq 0 ]]; then
  ok "PKGBUILD.lumeos-desktop covers all ${#expected_launchers[@]} session/helper launchers"
else
  fail "PKGBUILD.lumeos-desktop missing launchers: ${missing_launchers[*]}"
fi

# Verify lumeos-desktop.install hooks
assert_grep '^post_install\(\)' "${INSTALL_HOOK}" "install hook defines post_install()"
assert_grep '^post_upgrade\(\)' "${INSTALL_HOOK}" "install hook defines post_upgrade()"
assert_grep '^pre_remove\(\)' "${INSTALL_HOOK}" "install hook defines pre_remove()"
assert_grep '/var/cache/lume-greeter' "${INSTALL_HOOK}" "install hook creates /var/cache/lume-greeter"
assert_grep 'id -u greeter' "${INSTALL_HOOK}" "install hook checks greeter user before chown"
assert_grep 'systemctl --global enable lume-accent-sync\.path lume-cosmic-theme\.path' "${INSTALL_HOOK}" "install hook enables theme watchers globally"
assert_not_grep '>[[:space:]]*/etc/greetd/config\.toml' "${INSTALL_HOOK}" "install hook never overwrites /etc/greetd/config.toml"

# Dry-run package() for PKGBUILD.lume-comp with a stub binary (zero compilation)
comp_src="${TMP_ROOT}/dry-comp-src"
comp_pkg="${TMP_ROOT}/dry-comp-pkg"
mkdir -p "${comp_src}/lume-comp" "${comp_src}/target/release" "${comp_pkg}"
cp "${REPO_ROOT}/LICENSE" "${comp_src}/lume-comp/LICENSE"
printf '#!/bin/sh\nexit 0\n' > "${comp_src}/target/release/lume-comp"
chmod 755 "${comp_src}/target/release/lume-comp"
if bash -c '
  set -euo pipefail
  srcdir="$2"
  pkgdir="$3"
  source "$1"
  package
' _ "${PKG_COMP}" "${comp_src}" "${comp_pkg}"; then
  ok "dry-run package() for PKGBUILD.lume-comp"
  if [[ -x "${comp_pkg}/usr/bin/lume-comp" && -f "${comp_pkg}/usr/share/licenses/lume-comp/LICENSE" ]]; then
    ok "lume-comp pkgdir contains /usr/bin/lume-comp and license"
  else
    fail "lume-comp pkgdir missing expected binary or license"
  fi
else
  fail "dry-run package() for PKGBUILD.lume-comp"
fi

# Dry-run package() for PKGBUILD.lumeos-desktop with stub binaries (zero compilation)
desk_src="${TMP_ROOT}/dry-desk-src"
desk_pkg="${TMP_ROOT}/dry-desk-pkg"
mkdir -p "${desk_src}/target/release" "${desk_pkg}"
ln -s "${REPO_ROOT}" "${desk_src}/lumeos"
for b in "${expected_bins[@]}"; do
  printf '#!/bin/sh\nexit 0\n' > "${desk_src}/target/release/${b}"
  chmod 755 "${desk_src}/target/release/${b}"
done
if bash -c '
  set -euo pipefail
  srcdir="$2"
  pkgdir="$3"
  source "$1"
  package
' _ "${PKG_DESKTOP}" "${desk_src}" "${desk_pkg}"; then
  ok "dry-run package() for PKGBUILD.lumeos-desktop"

  expected_pkg_files=(
    usr/bin/lume-bar
    usr/bin/lume-viewer
    usr/bin/lume-greeter
    usr/bin/lume-desktop
    usr/bin/lume-hints
    usr/bin/lume-session-comp
    usr/bin/lume-greeter-session
    usr/bin/lume-doctor
    usr/lib/systemd/user/lume.slice
    usr/lib/systemd/user/lume-ui.slice
    usr/lib/systemd/user/lume-accent-sync.service
    usr/lib/systemd/user/lume-accent-sync.path
    usr/lib/systemd/user/lume-cosmic-theme.service
    usr/lib/systemd/user/lume-cosmic-theme.path
    usr/lib/systemd/user/xdg-desktop-portal-lume-files.service
    usr/share/wayland-sessions/lumeos-comp.desktop
    usr/share/xdg-desktop-portal/portals/lume-files.portal
    etc/xdg/xdg-desktop-portal/lumeos-portals.conf
    etc/xdg/lumeos-mimeapps.list
    usr/share/lumeos/wallpaper.jpg
    usr/share/lumeos/greeter/greetd.config.toml
    usr/share/licenses/lumeos-desktop/LICENSE
  )
  missing_pkg_files=()
  for pf in "${expected_pkg_files[@]}"; do
    if [[ ! -f "${desk_pkg}/${pf}" ]]; then
      missing_pkg_files+=("${pf}")
    fi
  done
  if [[ ${#missing_pkg_files[@]} -eq 0 ]]; then
    ok "lumeos-desktop pkgdir contains all ${#expected_pkg_files[@]} expected packaged files"
  else
    fail "lumeos-desktop pkgdir missing files: ${missing_pkg_files[*]}"
  fi

  if [[ ! -e "${desk_pkg}/etc/systemd/user" ]]; then
    ok "lumeos-desktop pkgdir has no /etc/systemd/user"
  else
    fail "lumeos-desktop pkgdir unexpectedly created /etc/systemd/user"
  fi

  if [[ ! -e "${desk_pkg}/etc/greetd/config.toml" ]]; then
    ok "lumeos-desktop pkgdir does not own /etc/greetd/config.toml"
  else
    fail "lumeos-desktop pkgdir must not own /etc/greetd/config.toml"
  fi

  if [[ ! -e "${desk_pkg}/usr/share/lumeos/greeter/install-greeter.sh" ]]; then
    ok "lumeos-desktop pkgdir omits broken install-greeter.sh"
  else
    fail "lumeos-desktop pkgdir unexpectedly shipped install-greeter.sh"
  fi

  assert_grep '^command = "/usr/bin/lume-greeter-session"$' "${desk_pkg}/usr/share/lumeos/greeter/greetd.config.toml" \
    "packaged greetd.config.toml invokes /usr/bin/lume-greeter-session"
  assert_grep '^Exec=/usr/bin/lume-session-comp$' "${desk_pkg}/usr/share/wayland-sessions/lumeos-comp.desktop" \
    "packaged lumeos-comp.desktop invokes /usr/bin/lume-session-comp"
  assert_grep '^ExecStart=/usr/bin/lume-files --portal$' "${desk_pkg}/usr/lib/systemd/user/xdg-desktop-portal-lume-files.service" \
    "packaged portal systemd service invokes /usr/bin/lume-files --portal"

  leaks="$(grep -RnE '/usr/local/bin|/home/[^/]+/\.local/bin|%h/\.local/bin|@BINDIR@|@SCRIPTDIR@' \
    "${desk_pkg}/usr/share/lumeos/greeter" \
    "${desk_pkg}/usr/share/wayland-sessions" \
    "${desk_pkg}/usr/share/applications" \
    "${desk_pkg}/usr/share/dbus-1" \
    "${desk_pkg}/usr/lib/systemd/user" \
    "${desk_pkg}/etc/xdg" \
    "${desk_pkg}/usr/share/xdg-desktop-portal" || true)"
  if [[ -z "${leaks}" ]]; then
    ok "zero /usr/local/bin, /home/*/.local/bin, %h/.local/bin, or @BINDIR@ leaks in packaged configs/units"
  else
    fail "path leaks found in packaged configs/units"
    printf '%s\n' "${leaks}" >&2
  fi
else
  fail "dry-run package() for PKGBUILD.lumeos-desktop"
fi

printf '\n== 4. Optional linters (shellcheck / namcap) ==\n'
if command -v shellcheck >/dev/null 2>&1; then
  if shellcheck -s bash -e SC2034,SC2154,SC2164 "${PKG_COMP}" "${PKG_DESKTOP}"; then
    ok "shellcheck PKGBUILDs"
  else
    fail "shellcheck PKGBUILDs"
  fi
  if shellcheck -s bash "${INSTALL_HOOK}" "${BASH_SOURCE[0]}"; then
    ok "shellcheck install hook and test script"
  else
    fail "shellcheck install hook and test script"
  fi
else
  skip "shellcheck not installed"
fi

if command -v namcap >/dev/null 2>&1; then
  for pkg in "${PKG_COMP}" "${PKG_DESKTOP}"; do
    namcap_out="$(namcap "$pkg" 2>&1 || true)"
    if printf '%s\n' "${namcap_out}" | grep -q ' E: '; then
      fail "namcap reported errors on $(basename "$pkg"): ${namcap_out}"
    else
      ok "namcap $(basename "$pkg") (0 errors)"
    fi
  done
else
  skip "namcap not installed"
fi

printf '\n== Summary: %d passed, %d failed, %d skipped ==\n' "${PASS}" "${FAIL}" "${SKIP}"
(( FAIL == 0 ))
