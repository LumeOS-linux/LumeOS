# Arch Linux & CachyOS Packaging (`lume-comp` + `lumeos-desktop`)

This directory contains production Arch / CachyOS PKGBUILDs for installing LumeOS as a standalone, COSMIC-style Wayland desktop (`pacman -S lumeos-desktop`) with zero Hyprland dependency.

## Packages

| File | Package | Purpose |
|---|---|---|
| `PKGBUILD.lume-comp` | `lume-comp` | Native Rust Wayland compositor dynamically linked against the target distro's shared libraries (`libdisplay-info.so`, `libseat.so`, `libinput.so`, `libpixman-1.so`, `libxkbcommon.so`, `libudev.so`, `lua`). |
| `PKGBUILD.lumeos-desktop` | `lumeos-desktop` | Full LumeOS desktop: shell, native apps, `lume-greeter`, helper scripts, `/usr/lib/systemd/user/` units, Wayland session, XDG portals, MIME defaults, default wallpaper, greetd template, and OOTB runtime dependencies. |
| `lumeos-desktop.install` | *(pacman hook)* | Creates `/var/cache/lume-greeter` (`greeter:greeter`), enables `lume-accent-sync.path` and `lume-cosmic-theme.path` via `systemctl --global`, and prints non-destructive `greetd` setup guidance. |
| `test-pkgbuilds.sh` | *(validator)* | Static + `makepkg --printsrcinfo` validation suite (never compiles Rust locally). |
| `PKGBUILD`, `PKGBUILD.bin` | `lumeos-git`, `lumeos-bin` | Legacy Hyprland-mode PKGBUILDs. |

### Why `lume-comp` is a separate package

Rolling Arch and CachyOS systems periodically bump shared-library SONAMEs (for example `libdisplay-info.so.3` -> `libdisplay-info.so.4`). Shipping a prebuilt binary compiled on an older machine fails to launch on newer installations.

`PKGBUILD.lume-comp` builds `lume-comp` against the target distro's installed headers and declares explicit SONAME dependencies (`libdisplay-info.so`, `libseat.so`, etc.). `makepkg` automatically records the exact ABI version (e.g. `libdisplay-info.so=4-64`) in `.PKGINFO`, so `pacman` protects against silent ABI breaks and rebuilding `lume-comp` alone refreshes the compositor without rebuilding the entire desktop suite.

## Building Packages

Build `lume-comp` first, then `lumeos-desktop` (use a dedicated build host or clean Arch/CachyOS chroot):

```bash
# 1. Build lume-comp
mkdir -p /tmp/build-lume-comp
cp packaging/arch/PKGBUILD.lume-comp /tmp/build-lume-comp/PKGBUILD
(cd /tmp/build-lume-comp && makepkg -s)

# 2. Build lumeos-desktop
mkdir -p /tmp/build-lumeos-desktop
cp packaging/arch/PKGBUILD.lumeos-desktop /tmp/build-lumeos-desktop/PKGBUILD
cp packaging/arch/lumeos-desktop.install /tmp/build-lumeos-desktop/lumeos-desktop.install
(cd /tmp/build-lumeos-desktop && makepkg -s)
```

For clean-chroot builds with `devtools` (recommended for CachyOS / Arch binary repos):

```bash
extra-x86_64-build
```

Override upstream GitHub slugs during testing with `LUME_COMP_REPO=<owner/repo>` or `LUMEOS_REPO=<owner/repo>`.

## Local / Custom `pacman` Repository (1-command install)

Publish both built `.pkg.tar.zst` archives into a local or HTTP pacman repository:

```bash
mkdir -p /srv/repo/lumeos/x86_64
cp /tmp/build-lume-comp/lume-comp-*.pkg.tar.zst \
   /tmp/build-lumeos-desktop/lumeos-desktop-*.pkg.tar.zst \
   /srv/repo/lumeos/x86_64/

repo-add /srv/repo/lumeos/x86_64/lumeos.db.tar.zst \
  /srv/repo/lumeos/x86_64/*.pkg.tar.zst
```

Add the repository to `/etc/pacman.conf` on target machines:

```ini
[lumeos]
SigLevel = Optional TrustAll
Server = file:///srv/repo/lumeos/$arch
# Or over HTTPS:
# Server = https://pkg.example.org/lumeos/$arch
```

Then install the complete LumeOS desktop in a single command on a clean Arch or CachyOS (`No Desktop`) system:

```bash
sudo pacman -Syu lumeos-desktop
```

## Enabling the Login Screen (`greetd` + `lume-greeter`)

`lumeos-desktop` deliberately never overwrites `/etc/greetd/config.toml` or disables an existing display manager during package installation. Instead it ships a ready-to-use config referencing `/usr/bin/lume-greeter-session` at `/usr/share/lumeos/greeter/greetd.config.toml`:

```bash
sudo install -Dm644 /usr/share/lumeos/greeter/greetd.config.toml /etc/greetd/config.toml \
  && sudo systemctl enable greetd.service
```

If another display manager (`sddm`, `gdm`, `lightdm`) is already enabled, either pick **LumeOS (lume-comp)** from it or disable it first (`sudo systemctl disable sddm.service`) before enabling `greetd.service`.

After logging in, run `lume-doctor` to check GPU/Vulkan, portals, fonts, and systemd user units.

## Validation (No Compilation)

Verify syntax, `.SRCINFO` generation, path rewriting, and packaging invariants without running `cargo` or building packages:

```bash
./packaging/arch/test-pkgbuilds.sh
```
