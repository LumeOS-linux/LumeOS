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
  if (cd "${comp_dir}" && env -u LUME_COMP_SRC makepkg --printsrcinfo > "${comp_dir}/.SRCINFO"); then
    ok "makepkg --printsrcinfo (PKGBUILD.lume-comp)"
    assert_grep '^pkgbase = lume-comp$' "${comp_dir}/.SRCINFO" "lume-comp pkgbase"
    assert_grep '^pkgname = lume-comp$' "${comp_dir}/.SRCINFO" "lume-comp pkgname"
    assert_grep '^[[:space:]]+license = GPL-3\.0-only$' "${comp_dir}/.SRCINFO" "lume-comp license"
    assert_grep '^[[:space:]]+makedepends = cargo$' "${comp_dir}/.SRCINFO" "lume-comp makedepends on cargo"
    assert_not_grep '^[[:space:]]+makedepends = rust$' "${comp_dir}/.SRCINFO" "lume-comp avoids rust/rustup makedepends conflict"
    assert_not_grep '^[[:space:]]+provides = ' "${comp_dir}/.SRCINFO" "lume-comp omits redundant provides"
    assert_not_grep '^[[:space:]]+depends = lua$' "${comp_dir}/.SRCINFO" "lume-comp drops unused lua dependency"
    assert_grep '^[[:space:]]+depends = vulkan-icd-loader$' "${comp_dir}/.SRCINFO" "lume-comp depends on vulkan-icd-loader"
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

  # Local checkout override (LUME_COMP_SRC -> git+file://)
  if (cd "${comp_dir}" && LUME_COMP_SRC=/srv/src/lume-comp makepkg --printsrcinfo > "${comp_dir}/.SRCINFO.local"); then
    assert_grep '^[[:space:]]+source = lume-comp::git\+file:///srv/src/lume-comp$' "${comp_dir}/.SRCINFO.local" \
      "LUME_COMP_SRC selects local git+file:// source"
  else
    fail "makepkg --printsrcinfo with LUME_COMP_SRC"
  fi

  # 2b. PKGBUILD.lumeos-desktop
  desk_dir="${TMP_ROOT}/lumeos-desktop"
  mkdir -p "${desk_dir}"
  cp "${PKG_DESKTOP}" "${desk_dir}/PKGBUILD"
  cp "${INSTALL_HOOK}" "${desk_dir}/lumeos-desktop.install"
  if (cd "${desk_dir}" && env -u LUMEOS_SRC makepkg --printsrcinfo > "${desk_dir}/.SRCINFO"); then
    ok "makepkg --printsrcinfo (PKGBUILD.lumeos-desktop)"
    assert_grep '^pkgbase = lumeos-desktop$' "${desk_dir}/.SRCINFO" "lumeos-desktop pkgbase"
    assert_grep '^pkgname = lumeos-desktop$' "${desk_dir}/.SRCINFO" "lumeos-desktop pkgname"
    assert_grep '^[[:space:]]+provides = lumeos$' "${desk_dir}/.SRCINFO" "lumeos-desktop provides lumeos"
    assert_not_grep '^[[:space:]]+provides = lumeos-desktop$' "${desk_dir}/.SRCINFO" "lumeos-desktop omits redundant self-provides"
    assert_grep '^[[:space:]]+makedepends = cargo$' "${desk_dir}/.SRCINFO" "lumeos-desktop makedepends on cargo"
    assert_not_grep '^[[:space:]]+makedepends = rust$' "${desk_dir}/.SRCINFO" "lumeos-desktop avoids rust/rustup makedepends conflict"
    assert_grep '^[[:space:]]+install = lumeos-desktop\.install$' "${desk_dir}/.SRCINFO" "lumeos-desktop install hook"
    assert_grep '^[[:space:]]+backup = etc/xdg/xdg-desktop-portal/lumeos-portals\.conf$' "${desk_dir}/.SRCINFO" "backup lumeos-portals.conf"
    assert_grep '^[[:space:]]+backup = etc/xdg/lumeos-mimeapps\.list$' "${desk_dir}/.SRCINFO" "backup lumeos-mimeapps.list"
    assert_not_grep '^[[:space:]]+depends = hyprlock$' "${desk_dir}/.SRCINFO" "hyprlock is not in required depends (swaylock is primary)"

    total_deps="$(grep -Ec '^[[:space:]]+depends = ' "${desk_dir}/.SRCINFO")"
    required_deps=(
      lume-comp swaylock noto-fonts-emoji xorg-xrdb xdg-user-dirs pacman-contrib
      pipewire wireplumber polkit-gnome xdg-desktop-portal xdg-desktop-portal-gtk
      xdg-desktop-portal-cosmic swaybg swayidle greetd brightnessctl playerctl
      'wl-clipboard>=1:2.3.0' cliphist grim slurp fd fzf networkmanager bluez bluez-utils
      upower power-profiles-daemon kvantum qt6ct xsettingsd inter-font
      ttf-jetbrains-mono-nerd adwaita-fonts python-gobject glib2 pam
      libjpeg-turbo libturbojpeg.so libheif libheif.so
    )
    missing_deps=()
    for dep in "${required_deps[@]}"; do
      if ! grep -Eq "^[[:space:]]+depends = ${dep//./\\.}$" "${desk_dir}/.SRCINFO"; then
        missing_deps+=("${dep}")
      fi
    done
    if [[ ${#missing_deps[@]} -eq 0 ]]; then
      ok "lumeos-desktop declares all ${#required_deps[@]} checked OOTB/SONAME depends (of ${total_deps} total depends)"
    else
      fail "lumeos-desktop missing depends in .SRCINFO: ${missing_deps[*]}"
    fi

    required_optdeps=(flatpak fwupd snapper hyprlock vulkan-tools gnome-network-displays jq libnotify)
    missing_optdeps=()
    for opt in "${required_optdeps[@]}"; do
      if ! grep -Eq "^[[:space:]]+optdepends = ${opt}:" "${desk_dir}/.SRCINFO"; then
        missing_optdeps+=("${opt}")
      fi
    done
    if [[ ${#missing_optdeps[@]} -eq 0 ]]; then
      ok "lumeos-desktop declares all ${#required_optdeps[@]} checked optdepends"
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
    printf "%s\n" "${depends[@]}" | grep -qx "swaylock"
  ' _ "${PKG_COMP}" "${PKG_DESKTOP}"; then
    ok "fallback bash metadata check passed"
  else
    fail "fallback bash metadata check failed"
  fi
fi

printf '\n== 3. Packaging invariants & dry-run package() checks ==\n'
assert_not_grep '/etc/systemd/user' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop never targets /etc/systemd/user"
assert_grep '/usr/lib/systemd/user' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop targets /usr/lib/systemd/user"
# `--show` of lume-polkit-agent asks for a password nobody checks: pictures only.
for f in "${SCRIPT_DIR}/PKGBUILD" "${SCRIPT_DIR}/PKGBUILD.bin" "${PKG_DESKTOP}"; do
  assert_not_grep '--all-features|--features[= ].*demo' "$f" "$(basename "$f") builds no demo"
  assert_grep 'grep -q LUME_DEMO_ICON' "$f" "$(basename "$f") refuses a demo that got in"
done
assert_not_grep '^default *=' "${REPO_ROOT}/apps/lume-polkit-agent/Cargo.toml" "lume-polkit-agent has no default feature"
assert_not_grep 'install-greeter\.sh' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop does not ship broken install-greeter.sh"
assert_not_grep 'install-themes\.sh' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop does not ship broken install-themes.sh"
assert_not_grep 'pkgdir.*/etc/greetd/config\.toml' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop never clobbers /etc/greetd/config.toml"
assert_not_grep '^[^#]*(greetd\.config\.toml|lume-greeter-session)' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop sets no login screen up: it does not have all of it"
assert_grep 'data/xdg/lumeos-mimeapps\.list' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop uses F28 data/xdg/lumeos-mimeapps.list"
assert_grep 'data/xdg/lumeos-mimeapps\.viewer\.list' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop appends F28 viewer mimeapps fragment"
assert_grep 'data/polkit/org\.lumeos\.update\.policy' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop installs F29 Polkit update policy"
assert_grep '/usr/lib/lumeos/lume-update-helper' "${PKG_DESKTOP}" "PKGBUILD.lumeos-desktop places update helper in /usr/lib/lumeos/"
assert_not_grep '/usr/share/cosmic' "${PKG_COMP}" "PKGBUILD.lume-comp avoids file conflict with cosmic-comp"
assert_grep 'pkgdir.*/usr/bin/lume-comp' "${PKG_COMP}" "PKGBUILD.lume-comp installs /usr/bin/lume-comp"

# Verify all expected binaries and launchers are listed in PKGBUILD.lumeos-desktop
expected_bins=(
  lume-viewer lume-bar lume-files lume-settings lume-term lume-edit lume-calc lume-routines lume-routined
  lume-player lume-mirror lume-monitor lume-launcher-ui lume-launcherd lume-launchpad
  lume-cosmic-theme lume-greeter lume-desktop lume-hints lume-lock lume-idle
  lume-polkit-agent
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

# Verify lumeos-desktop.install hooks
assert_grep '^post_install\(\)' "${INSTALL_HOOK}" "install hook defines post_install()"
assert_grep '^post_upgrade\(\)' "${INSTALL_HOOK}" "install hook defines post_upgrade()"
assert_grep '^pre_remove\(\)' "${INSTALL_HOOK}" "install hook defines pre_remove()"
assert_grep '^post_remove\(\)' "${INSTALL_HOOK}" "install hook defines post_remove()"
assert_grep 'systemctl --global preset' "${INSTALL_HOOK}" "install hook applies systemd user preset on post_install"
assert_grep 'systemctl --global disable' "${INSTALL_HOOK}" "install hook disables global user units on pre_remove"
assert_not_grep 'chown.*lume-greeter' "${INSTALL_HOOK}" "install hook delegates greeter cache ownership to tmpfiles.d"
assert_not_grep '>[[:space:]]*/etc/greetd/config\.toml' "${INSTALL_HOOK}" "install hook never overwrites /etc/greetd/config.toml"

# Ensure _LUME_PRESET_UNITS does not include lume-lock.service (A4: opt-in only)
if awk '/^_LUME_PRESET_UNITS=\(/,/^\)/' "${INSTALL_HOOK}" | grep -Ev '^[[:space:]]*#' | grep -Eq 'lume-lock\.service'; then
  fail "_LUME_PRESET_UNITS must not preset lume-lock.service"
else
  ok "_LUME_PRESET_UNITS excludes opt-in lume-lock.service"
fi

# lume-routined gives back what it changed as it stops: before its program is removed
if awk '/^pre_remove\(\)/,/^}/' "${INSTALL_HOOK}" | grep -Eq '^[[:space:]]*_stop_routines$'; then
  ok "pre_remove() stops lume-routined while its program is there"
else
  fail "pre_remove() must stop lume-routined before its program is removed"
fi

# Ensure post_upgrade does not re-enable/preset user units (preserves admin overrides)
if awk '/^post_upgrade\(\)/,/^}/' "${INSTALL_HOOK}" | grep -Ev '^[[:space:]]*#' | grep -Eq 'systemctl|_preset_user_units'; then
  fail "post_upgrade() must not re-enable/preset user units"
else
  ok "post_upgrade() preserves admin unit overrides"
fi

# 3a. Dry-run package() for PKGBUILD.lume-comp with a stub binary (zero compilation)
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

# 3b. Dry-run package() for PKGBUILD.lumeos-desktop on unmodified repo tree (65da6f5)
desk_base_src="${TMP_ROOT}/dry-desk-base-src"
desk_base_pkg="${TMP_ROOT}/dry-desk-base-pkg"
mkdir -p "${desk_base_src}/target/release" "${desk_base_pkg}"
ln -s "${REPO_ROOT}" "${desk_base_src}/lumeos"
for b in "${expected_bins[@]}"; do
  printf '#!/bin/sh\nexit 0\n' > "${desk_base_src}/target/release/${b}"
  chmod 755 "${desk_base_src}/target/release/${b}"
done
if bash -c '
  set -euo pipefail
  srcdir="$2"
  pkgdir="$3"
  source "$1"
  package
' _ "${PKG_DESKTOP}" "${desk_base_src}" "${desk_base_pkg}"; then
  ok "dry-run package() for PKGBUILD.lumeos-desktop (base 65da6f5 tree)"
  assert_grep '^enable lume-accent-sync\.path$' "${desk_base_pkg}/usr/lib/systemd/user-preset/90-lumeos.preset" \
    "base preset enables lume-accent-sync.path"
  assert_grep '^enable lume-cosmic-theme\.path$' "${desk_base_pkg}/usr/lib/systemd/user-preset/90-lumeos.preset" \
    "base preset enables lume-cosmic-theme.path"
  assert_grep '^enable lume-routined\.service$' "${desk_base_pkg}/usr/lib/systemd/user-preset/90-lumeos.preset" \
    "base preset enables lume-routined.service"
  assert_not_grep 'enable lume-lock\.service' "${desk_base_pkg}/usr/lib/systemd/user-preset/90-lumeos.preset" \
    "base preset refuses enable lume-lock.service"
  if [[ -f "${REPO_ROOT}/data/xdg/lumeos-mimeapps.list" ]]; then
    assert_grep '^image/png=org\.lumeos\.Viewer\.desktop;$' "${desk_base_pkg}/etc/xdg/lumeos-mimeapps.list" \
      "base tree packages real F28 lumeos-mimeapps.list + viewer fragment"
  elif [[ -e "${desk_base_pkg}/etc/xdg/lumeos-mimeapps.list" ]]; then
    fail "base tree unexpectedly emitted hardcoded fallback lumeos-mimeapps.list"
  else
    ok "base tree has no diverging hardcoded mimeapps fallback"
  fi
else
  fail "dry-run package() for PKGBUILD.lumeos-desktop (base tree)"
fi

# 3c. Dry-run package() for PKGBUILD.lumeos-desktop with F27 + F28 + F29 sibling assets staged
desk_full_src="${TMP_ROOT}/dry-desk-full-src"
desk_full_pkg="${TMP_ROOT}/dry-desk-full-pkg"
mkdir -p "${desk_full_src}/lumeos" "${desk_full_src}/target/release" "${desk_full_pkg}"
for entry in apps assets LICENSE scripts systemd themes; do
  cp -a "${REPO_ROOT}/${entry}" "${desk_full_src}/lumeos/${entry}"
done
mkdir -p "${desk_full_src}/lumeos/data/xdg" "${desk_full_src}/lumeos/data/polkit"
# Mock F27
printf '#!/usr/bin/env bash\nexit 0\n' > "${desk_full_src}/lumeos/scripts/lume-lock-session"
chmod 755 "${desk_full_src}/lumeos/scripts/lume-lock-session"
cat > "${desk_full_src}/lumeos/systemd/lume-lock.service" <<'EOF'
[Unit]
Description=LumeOS Lockscreen Daemon
[Service]
ExecStart=%h/.local/bin/lume-lock-session
[Install]
WantedBy=default.target
EOF
# Mock F28
printf '#!/usr/bin/env bash\nexit 0\n' > "${desk_full_src}/lumeos/scripts/lume-firstboot-setup"
chmod 755 "${desk_full_src}/lumeos/scripts/lume-firstboot-setup"
cat > "${desk_full_src}/lumeos/data/xdg/lumeos-mimeapps.list" <<'EOF'
[Default Applications]
inode/directory=org.lumeos.Files.desktop;
text/plain=org.lumeos.Edit.desktop;
EOF
cat > "${desk_full_src}/lumeos/data/xdg/lumeos-mimeapps.viewer.list" <<'EOF'
[Default Applications]
image/png=org.lumeos.Viewer.desktop;
image/jpeg=org.lumeos.Viewer.desktop;
EOF
# Mock F29
printf '#!/usr/bin/env bash\nexit 0\n' > "${desk_full_src}/lumeos/scripts/lume-update-helper"
chmod 755 "${desk_full_src}/lumeos/scripts/lume-update-helper"
cat > "${desk_full_src}/lumeos/data/polkit/org.lumeos.update.policy" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<policyconfig>
  <action id="org.lumeos.update.apply">
    <annotate key="org.freedesktop.policykit.exec.path">/usr/lib/lumeos/lume-update-helper</annotate>
  </action>
</policyconfig>
EOF
cat > "${desk_full_src}/lumeos/systemd/lume-update-check.service" <<'EOF'
[Unit]
Description=LumeOS Software Update Check
[Service]
Type=oneshot
TimeoutStartSec=5min
ExecStart=/usr/lib/lumeos/lume-update-helper --check
EOF
cat > "${desk_full_src}/lumeos/systemd/lume-update-check.timer" <<'EOF'
[Unit]
Description=Daily LumeOS Software Update Check
[Timer]
OnCalendar=daily
[Install]
WantedBy=timers.target
EOF

for b in "${expected_bins[@]}"; do
  printf '#!/bin/sh\nexit 0\n' > "${desk_full_src}/target/release/${b}"
  chmod 755 "${desk_full_src}/target/release/${b}"
done

if bash -c '
  set -euo pipefail
  srcdir="$2"
  pkgdir="$3"
  source "$1"
  package
' _ "${PKG_DESKTOP}" "${desk_full_src}" "${desk_full_pkg}"; then
  ok "dry-run package() for PKGBUILD.lumeos-desktop (full F27+F28+F29 tree)"

  expected_pkg_files=(
    usr/bin/lume-bar
    usr/bin/lume-viewer
    usr/bin/lume-greeter
    usr/bin/lume-desktop
    usr/bin/lume-hints
    usr/bin/lume-session-comp
    usr/bin/lume-doctor
    usr/bin/lume-lock-session
    usr/bin/lume-firstboot-setup
    usr/lib/lumeos/lume-update-helper
    usr/share/polkit-1/actions/org.lumeos.update.policy
    usr/lib/systemd/user/lume.slice
    usr/lib/systemd/user/lume-comp-session.target
    usr/lib/systemd/user/lume-ui.slice
    usr/lib/systemd/user/lume-accent-sync.service
    usr/lib/systemd/user/lume-accent-sync.path
    usr/lib/systemd/user/lume-cosmic-theme.service
    usr/lib/systemd/user/lume-cosmic-theme.path
    usr/lib/systemd/user/lume-routined.service
    usr/bin/lume-routined
    usr/lib/systemd/user/lume-lock.service
    usr/lib/systemd/user/lume-update-check.service
    usr/lib/systemd/user/lume-update-check.timer
    usr/lib/systemd/user/xdg-desktop-portal-lume-files.service
    usr/lib/systemd/user-preset/90-lumeos.preset
    usr/lib/tmpfiles.d/lume-greeter.conf
    usr/share/wayland-sessions/lumeos-comp.desktop
    usr/share/xdg-desktop-portal/portals/lume-files.portal
    etc/xdg/xdg-desktop-portal/lumeos-portals.conf
    etc/xdg/lumeos-mimeapps.list
    usr/share/lumeos/wallpaper.jpg
    usr/share/Kvantum/KvLibadwaita/KvLibadwaitaDark.kvconfig
    usr/share/licenses/lumeos-desktop/LICENSE
  )
  missing_pkg_files=()
  for pf in "${expected_pkg_files[@]}"; do
    if [[ ! -f "${desk_full_pkg}/${pf}" ]]; then
      missing_pkg_files+=("${pf}")
    fi
  done
  if [[ ${#missing_pkg_files[@]} -eq 0 ]]; then
    ok "full pkgdir contains all ${#expected_pkg_files[@]} expected packaged files"
  else
    fail "full pkgdir missing files: ${missing_pkg_files[*]}"
  fi

  if [[ -L "${desk_full_pkg}/usr/bin/lume-update-helper" && "$(readlink "${desk_full_pkg}/usr/bin/lume-update-helper")" == "/usr/lib/lumeos/lume-update-helper" ]]; then
    ok "/usr/bin/lume-update-helper symlinks to /usr/lib/lumeos/lume-update-helper"
  else
    fail "/usr/bin/lume-update-helper symlink missing or wrong target"
  fi

  if [[ ! -e "${desk_full_pkg}/etc/systemd/user" ]]; then
    ok "pkgdir has no /etc/systemd/user"
  else
    fail "pkgdir unexpectedly created /etc/systemd/user"
  fi

  if [[ ! -e "${desk_full_pkg}/etc/greetd/config.toml" ]]; then
    ok "pkgdir does not own /etc/greetd/config.toml"
  else
    fail "pkgdir must not own /etc/greetd/config.toml"
  fi

  if [[ ! -e "${desk_full_pkg}/usr/share/lumeos/greeter" && ! -e "${desk_full_pkg}/usr/bin/lume-greeter-session" ]]; then
    ok "pkgdir sets no login screen up"
  else
    fail "pkgdir has a part of the login screen, which would not open"
  fi

  if [[ ! -e "${desk_full_pkg}/usr/share/lumeos/themes/install-themes.sh" ]]; then
    ok "pkgdir omits broken install-themes.sh"
  else
    fail "pkgdir unexpectedly shipped install-themes.sh"
  fi

  assert_grep '^Exec=/usr/bin/lume-session-comp$' "${desk_full_pkg}/usr/share/wayland-sessions/lumeos-comp.desktop" \
    "packaged lumeos-comp.desktop invokes /usr/bin/lume-session-comp"
  assert_grep '^ExecStart=/usr/bin/lume-files --portal$' "${desk_full_pkg}/usr/lib/systemd/user/xdg-desktop-portal-lume-files.service" \
    "packaged portal systemd service invokes /usr/bin/lume-files --portal"
  assert_grep '^ExecStart=/usr/bin/lume-routined$' "${desk_full_pkg}/usr/lib/systemd/user/lume-routined.service" \
    "packaged lume-routined.service invokes /usr/bin/lume-routined"
  assert_grep '^ExecStopPost=-/usr/bin/lume-routined pay$' "${desk_full_pkg}/usr/lib/systemd/user/lume-routined.service" \
    "packaged lume-routined.service gives back with /usr/bin/lume-routined pay"
  assert_grep '^ExecStart=/usr/bin/lume-lock-session$' "${desk_full_pkg}/usr/lib/systemd/user/lume-lock.service" \
    "packaged lume-lock.service invokes /usr/bin/lume-lock-session"
  assert_grep '^ExecStart=/usr/lib/lumeos/lume-update-helper --check$' "${desk_full_pkg}/usr/lib/systemd/user/lume-update-check.service" \
    "packaged lume-update-check.service invokes /usr/lib/lumeos/lume-update-helper --check"
  assert_grep '^d /var/cache/lume-greeter 0750 greeter greeter -$' "${desk_full_pkg}/usr/lib/tmpfiles.d/lume-greeter.conf" \
    "tmpfiles.d sets /var/cache/lume-greeter 0750 greeter:greeter"
  assert_not_grep 'enable lume-lock\.service' "${desk_full_pkg}/usr/lib/systemd/user-preset/90-lumeos.preset" \
    "90-lumeos.preset refuses enable lume-lock.service (A4: opt-in only)"
  assert_grep '^enable lume-update-check\.timer$' "${desk_full_pkg}/usr/lib/systemd/user-preset/90-lumeos.preset" \
    "90-lumeos.preset enables lume-update-check.timer"
  assert_grep '^image/png=org\.lumeos\.Viewer\.desktop;$' "${desk_full_pkg}/etc/xdg/lumeos-mimeapps.list" \
    "packaged lumeos-mimeapps.list merges F28 viewer fragment"

  header_count="$(grep -Ec '^\[Default Applications\]$' "${desk_full_pkg}/etc/xdg/lumeos-mimeapps.list")"
  if [[ "${header_count}" -eq 1 ]]; then
    ok "packaged lumeos-mimeapps.list has a single [Default Applications] header"
  else
    fail "packaged lumeos-mimeapps.list has ${header_count} [Default Applications] headers"
  fi

  leaks="$(grep -RnE '/usr/local/bin|/home/[^/]+/\.local/bin|%h/\.local/bin|@BINDIR@|@SCRIPTDIR@' \
    "${desk_full_pkg}/usr/share/wayland-sessions" \
    "${desk_full_pkg}/usr/share/applications" \
    "${desk_full_pkg}/usr/share/dbus-1" \
    "${desk_full_pkg}/usr/lib/systemd/user" \
    "${desk_full_pkg}/usr/lib/systemd/user-preset" \
    "${desk_full_pkg}/usr/lib/tmpfiles.d" \
    "${desk_full_pkg}/usr/share/polkit-1" \
    "${desk_full_pkg}/etc/xdg" \
    "${desk_full_pkg}/usr/share/xdg-desktop-portal" || true)"
  if [[ -z "${leaks}" ]]; then
    ok "zero /usr/local/bin, /home/*/.local/bin, %h/.local/bin, or @BINDIR@ leaks in packaged configs/units"
  else
    fail "path leaks found in packaged configs/units"
    printf '%s\n' "${leaks}" >&2
  fi
else
  fail "dry-run package() for PKGBUILD.lumeos-desktop (full F27+F28+F29 tree)"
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
