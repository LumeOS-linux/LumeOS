# Arch Linux & CachyOS Packaging (`lume-comp` + `lumeos-desktop`)

This directory contains Arch / CachyOS PKGBUILDs for installing LumeOS as a standalone, COSMIC-style Wayland desktop (`pacman -S lumeos-desktop`) with zero Hyprland dependency.

> **Internal / Dev Status (Private `lume-comp` Repository):**
> `LumeOS-linux/lume-comp` is currently a **private** GitHub repository. Do **not** publish built `.pkg.tar.zst` binaries to a public repository while `lume-comp` remains private (`lume-comp` is licensed under GPL-3.0-only). For internal, VM, and clean-chroot builds, either authenticate via a git credential helper (`gh auth setup-git`) or point `LUME_COMP_SRC` at a local checkout — **never** embed tokens in URLs or `LUME_COMP_REPO`.

## Packages

| File | Package | Purpose |
|---|---|---|
| `PKGBUILD.lume-comp` | `lume-comp` | Native Rust Wayland compositor dynamically linked against the target distro's shared libraries (`libdisplay-info.so`, `libseat.so`, `libinput.so`, `libpixman-1.so`, `libxkbcommon.so`, `libudev.so`, `mesa`, `vulkan-icd-loader`). |
| `PKGBUILD.lumeos-desktop` | `lumeos-desktop` | Full LumeOS desktop: shell, native apps (`lume-viewer`, `lume-hints`, `lume-desktop`, `lume-greeter`, etc.), helper scripts, `/usr/lib/lumeos/lume-update-helper` + Polkit policy, `/usr/lib/systemd/user/` units & `90-lumeos.preset`, `tmpfiles.d` greeter cache rule, Wayland session, XDG portals, MIME defaults, Kvantum theme, default wallpaper, greetd template, and OOTB runtime dependencies (`hyprlock`, fonts, portals, theming). |
| `lumeos-desktop.install` | *(pacman hook)* | Applies `/usr/lib/systemd/user-preset/90-lumeos.preset` via `systemctl --global preset` on `post_install` (preserving admin overrides across upgrades), prints non-destructive `greetd` guidance, and warns on `post_remove` if `/etc/greetd/config.toml` still references `lume-greeter-session`. |
| `test-pkgbuilds.sh` | *(validator)* | Static + `makepkg --printsrcinfo` + dry-run `package()` validation suite (never compiles Rust locally). |
| `PKGBUILD`, `PKGBUILD.bin` | `lumeos-git`, `lumeos-bin` | Legacy Hyprland-mode PKGBUILDs. |

### Why `lume-comp` is a separate package

Rolling Arch and CachyOS systems periodically bump shared-library SONAMEs (for example `libdisplay-info.so.3` -> `libdisplay-info.so.4`). Shipping a prebuilt binary compiled on an older machine fails to launch on newer installations.

`PKGBUILD.lume-comp` builds `lume-comp` against the target distro's installed headers and declares explicit SONAME dependencies (`libdisplay-info.so`, `libseat.so`, `libinput.so`, `libpixman-1.so`, `libxkbcommon.so`, `libudev.so`). `makepkg` automatically records the exact ABI version (e.g. `libdisplay-info.so=4-64`) in `.PKGINFO`, so `pacman` prevents silent ABI breaks and rebuilding `lume-comp` alone refreshes the compositor without rebuilding the entire desktop suite.

## Building Packages

Build `lume-comp` first, then `lumeos-desktop` on a dedicated build host or VM:

```bash
# 1. Build lume-comp (from a local checkout to avoid private-repo auth in the build dir)
mkdir -p /tmp/build-lume-comp
cp packaging/arch/PKGBUILD.lume-comp /tmp/build-lume-comp/PKGBUILD
(cd /tmp/build-lume-comp && LUME_COMP_SRC=/path/to/lume-comp makepkg -s)

# 2. Build lumeos-desktop
mkdir -p /tmp/build-lumeos-desktop
cp packaging/arch/PKGBUILD.lumeos-desktop /tmp/build-lumeos-desktop/PKGBUILD
cp packaging/arch/lumeos-desktop.install /tmp/build-lumeos-desktop/lumeos-desktop.install
(cd /tmp/build-lumeos-desktop && LUMEOS_SRC=/path/to/LumeOS makepkg -s)
```

For clean-chroot builds with `devtools`, stage `PKGBUILD` (and `lumeos-desktop.install` for the desktop package) into a build directory first. Because chroots have no git credentials by default, bind-mount a local clone or pre-fetch sources (`makepkg -o`) before invoking `extra-x86_64-build`:

```bash
cd /tmp/build-lume-comp
LUME_COMP_SRC=/path/to/lume-comp makepkg -o --nodeps
extra-x86_64-build -- -d /path/to/lume-comp:/path/to/lume-comp:ro
```

If using git over HTTPS instead of `LUME_COMP_SRC` / `LUMEOS_SRC`, configure a git credential helper (`gh auth setup-git`) and optionally override the slug with `LUME_COMP_REPO=<owner/repo>` or `LUMEOS_REPO=<owner/repo>`.

## Local Development `pacman` Repository

For internal testing on a clean Arch or CachyOS (`No Desktop`) VM, publish both `.pkg.tar.zst` archives into a local `file://` repository:

```bash
mkdir -p /srv/repo/lumeos/x86_64
cp /tmp/build-lume-comp/lume-comp-*.pkg.tar.zst \
   /tmp/build-lumeos-desktop/lumeos-desktop-*.pkg.tar.zst \
   /srv/repo/lumeos/x86_64/

repo-add /srv/repo/lumeos/x86_64/lumeos.db.tar.zst \
  /srv/repo/lumeos/x86_64/*.pkg.tar.zst
```

Add the local dev repository to `/etc/pacman.conf` on the target test machine:

```ini
[lumeos]
# Local file:// development repo only.
# Any remote HTTP/HTTPS repo must sign packages and databases (`SigLevel = Required DatabaseOptional`).
SigLevel = Optional TrustAll
Server = file:///srv/repo/lumeos/$arch
```

Then install the full desktop in one command:

```bash
sudo pacman -Syu lumeos-desktop
```

## Switching from `install.sh --prefix /usr`

Do **not** mix `pacman -S lumeos-desktop` with `install.sh --prefix /usr` on the same machine — both manage `/usr/bin/lume-*`, `/usr/lib/systemd/user/`, and `/etc/xdg/`. Choose one installation method.

If you previously installed system-wide with `install.sh`, uninstall it before installing the pacman package (otherwise `pacman` will report `exists in filesystem` conflicts):

```bash
sudo ./install.sh --prefix /usr --uninstall
sudo pacman -Syu lumeos-desktop
```

## Enabling the Login Screen (`greetd` + `lume-greeter`)

`lumeos-desktop` deliberately never overwrites `/etc/greetd/config.toml` or disables an existing display manager during package installation. Instead it ships a ready-to-use template referencing `/usr/bin/lume-greeter-session` at `/usr/share/lumeos/greeter/greetd.config.toml`, and creates `/var/cache/lume-greeter` (`0750 greeter:greeter`) via `/usr/lib/tmpfiles.d/lume-greeter.conf` after `greetd`'s `sysusers.d` hook creates the `greeter` user:

```bash
sudo install -Dm644 /usr/share/lumeos/greeter/greetd.config.toml /etc/greetd/config.toml \
  && sudo systemctl enable greetd.service
```

If another display manager (`sddm`, `gdm`, `lightdm`) is already enabled, either pick **LumeOS (lume-comp)** from it or disable it first (`sudo systemctl disable sddm.service`) before enabling `greetd.service`.

After logging in, run `lume-doctor` to check GPU/Vulkan, portals, fonts, and systemd user units.

## Validation (No Compilation)

Verify syntax, `.SRCINFO` generation, dry-run `package()` output, path rewriting, and packaging invariants without running `cargo` or compiling packages:

```bash
./packaging/arch/test-pkgbuilds.sh
```
