# Installation Guide

This guide covers installing **LumeOS** on Arch-based distributions, Fedora, Debian/Ubuntu, and NixOS, building optional Hyprland C++ plugins, setting up open-source fonts and icons, and verifying your installation with `lume-doctor`.

---

## Prerequisites

- **Display Server:** Wayland with **Hyprland** (recommended: Hyprland with Lua config support and `ext-background-effect-v1` blur).
- **Graphics:** Vulkan-capable GPU (Intel, AMD, or NVIDIA with Wayland KMS enabled) for `wgpu` rendering.
- **Rust Toolchain:** Rust **1.85+** (Rust 2024 edition) via [`rustup`](https://rustup.rs/).
- **Core Runtime Services:** `pipewire` + `wireplumber`, `dbus`, `polkit`, `networkmanager`, `bluez`, `upower`, `gvfs`, `xdg-desktop-portal-hyprland`, `qalc` (`libqalculate`).

---

## 1. Install System Dependencies

### Arch Linux / CachyOS / EndeavourOS

```bash
sudo pacman -S --needed \
  base-devel git cmake nasm pkgconf clang \
  hyprland hyprlock hypridle hyprpaper xdg-desktop-portal-hyprland \
  wayland wayland-protocols libxkbcommon libdrm mesa vulkan-icd-loader \
  gtk3 gtk4 libadwaita qt6-base qt6ct kvantum xsettingsd \
  glib2 gvfs gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugin-va gst-libav \
  libheif libjpeg-turbo zstd dbus systemd-libs fontconfig freetype2 \
  libqalculate pipewire wireplumber playerctl brightnessctl \
  wl-clipboard grim slurp wf-recorder networkmanager bluez upower \
  power-profiles-daemon polkit-gnome jq python
```

> **AUR Packages (Arch):**
> PKGBUILD templates for prebuilt binaries (`lumeos-bin`) and source builds (`lumeos-git`) are provided in [`packaging/arch/`](../packaging/arch/). You can build locally with:
> ```bash
> cd packaging/arch/lumeos-git
> makepkg -si
> ```

### Fedora (41+)

```bash
sudo dnf install -y \
  gcc gcc-c++ make cmake nasm pkg-config clang clang-devel git \
  hyprland hyprlock hypridle hyprpaper xdg-desktop-portal-hyprland \
  wayland-devel wayland-protocols-devel libxkbcommon-devel libdrm-devel \
  mesa-libEGL-devel mesa-vulkan-drivers vulkan-loader-devel \
  gtk3-devel gtk4 libadwaita qt6-qtbase qt6ct kvantum xsettingsd \
  glib2-devel gvfs gstreamer1-devel gstreamer1-plugins-base-devel \
  gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugin-openh264 libheif-devel turbojpeg-devel libzstd-devel \
  dbus-devel systemd-devel fontconfig-devel freetype-devel openssl-devel \
  qalc pipewire wireplumber playerctl brightnessctl \
  wl-clipboard grim slurp jq python3
```

### Debian (Trixie/Sid) / Ubuntu (24.04+)

```bash
sudo apt update && sudo apt install -y \
  build-essential git cmake nasm pkg-config clang libclang-dev gettext \
  libwayland-dev wayland-protocols libxkbcommon-dev libdrm-dev libgbm-dev \
  libegl-dev libvulkan-dev libudev-dev libdbus-1-dev libssl-dev \
  libfontconfig1-dev libfreetype-dev libglib2.0-dev libgtk-3-dev \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav \
  libheif-dev libturbojpeg0-dev libzstd-dev \
  gvfs qt6ct qt6-style-kvantum xsettingsd \
  qalc pipewire wireplumber playerctl brightnessctl \
  wl-clipboard grim slurp jq python3
```

> **Note:** On Ubuntu 24.04, ensure Hyprland and `xdg-desktop-portal-hyprland` are installed from an up-to-date PPA or built from source so `ext-background-effect-v1` and Lua configuration are supported.

### NixOS Notes

LumeOS is a standard Cargo workspace with all modified crates vendored under `third_party/` (no external private git dependencies). On NixOS:

- Enable `programs.hyprland.enable = true;`, `services.gvfs.enable = true;`, `services.upower.enable = true;`, and `security.polkit.enable = true;`.
- Enter a dev shell providing `rustc`, `cargo`, `pkg-config`, `cmake`, `nasm`, `clang`, `wayland`, `libxkbcommon`, `vulkan-loader`, `glib`, `gtk3`, `gst_all_1.gstreamer`, `gst_all_1.gst-plugins-base`, `libheif`, `libjpeg_turbo`, `zstd`, `dbus`, `udev`, and `libqalculate` (`qalc`), then build with `cargo build --release --workspace`.
- Set `LD_LIBRARY_PATH` (or wrap binaries with `makeWrapper`) so `wgpu` can dynamically open `libvulkan.so.1`, `libwayland-client.so`, and `libxkbcommon.so`.

---

## 2. Build & Install LumeOS from Source

```bash
git clone https://github.com/gabrielrieger8-cmyk/LumeOS.git
cd LumeOS
./install.sh
```

What `./install.sh` does:
1. Compiles all workspace crates in `--release` mode (`apps/lume-*` + `lume-launcherd` + `lume-cosmic-theme`).
2. Installs binaries into `~/.local/bin/` (or your configured `--prefix`).
3. Installs `.desktop` entries, D-Bus service files, and the `lume-files` XDG Desktop Portal registration into `~/.local/share/`.
4. Installs and enables systemd user services (`lume-launcherd.service`, `lume-accent-sync.path`).
5. Links the coordinated GTK3, GTK4/`libadwaita`, Qt6/Kvantum, and `xsettingsd` themes (`themes/`).
6. Links the modular Hyprland preset (`hypr/`) without overwriting existing custom user configs (backs up conflicts first).

To compile manually without running the full installer:

```bash
cargo build --release --workspace
```

---

## 3. Prebuilt Releases

If you prefer not to compile from source, download the latest `lumeos-x86_64-linux.tar.zst` and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/gabrielrieger8-cmyk/LumeOS/releases):

```bash
sha256sum -c SHA256SUMS.txt
tar --zstd -xf lumeos-x86_64-linux.tar.zst
cd lumeos-x86_64-linux
./install.sh --prebuilt
```

---

## 4. Optional Hyprland C++ Plugins

LumeOS works out of the box without any C++ plugins, and degrades gracefully when they are absent. To enable the GPU Genie minimize/restore animation, physical-pixel borders/groupbar icons, and opposite-side titlebar buttons, compile the optional plugins in `hypr/plugins/` against your installed Hyprland headers:

### `lume-winanim` (16×16 GPU Genie Minimize/Restore)

```bash
cd hypr/plugins/lume-winanim
./build.sh
```

### `lume-decor` (Physical-Pixel Borders & Groupbar Icons)

```bash
cd hypr/plugins/lume-decor
./build.sh
```

### Patched `hyprbars` (Opposite-Side Titlebar Buttons)

```bash
cd hypr/plugins
./build-hyprbars.sh
```

> **ABI Notice:** Hyprland C++ plugins must be rebuilt whenever you upgrade Hyprland to a new version. If a plugin fails to load after a Hyprland update, simply re-run its `build.sh` script.

---

## 5. Recommended Open-Source Fonts & Icon Themes

LumeOS ships with clean open-source defaults and never bundles proprietary fonts or third-party icon packs.

### Fonts

Install these freely licensed fonts for optimal rendering with LumeOS's `cryoglyph` CoreText-inspired shader:

| Role | Recommended Open-Source Font | Arch Package | Fedora Package | Debian/Ubuntu Package |
| :--- | :--- | :--- | :--- | :--- |
| **UI Sans** | **Inter** or **Adwaita Sans** | `inter-font` / `adwaita-fonts` | `rsms-inter-fonts` | `fonts-inter` |
| **Monospace** | **JetBrainsMono Nerd Font** | `ttf-jetbrains-mono-nerd` | `jetbrains-mono-fonts` | `fonts-jetbrains-mono` |
| **UI Symbols** | **Material Symbols Rounded** | `ttf-material-symbols-variable` (AUR) | Manual / Google Fonts | Manual / Google Fonts |
| **Color Emoji** | **Noto Color Emoji** | `noto-fonts-emoji` | `google-noto-emoji-color-fonts` | `fonts-noto-color-emoji` |

After installing fonts, refresh fontconfig:

```bash
fc-cache -fv
```

### Icon Themes

LumeOS works with any freedesktop-compliant icon theme (such as **Adwaita**, **Papirus**, or optional **MacTahoe** / **WhiteSur** icon packs). Run the included icon helper to configure and normalize squircle app icons:

```bash
./scripts/setup-icons.sh
```

---

## 6. Verification & Troubleshooting (`lume-doctor`)

Run `lume-doctor` after installation (or whenever something behaves unexpectedly):

```bash
lume-doctor
```

To generate a clean Markdown report ready to paste into a GitHub Issue:

```bash
lume-doctor --markdown
```

### Common Issues

- **Blank / black window or Vulkan init failure:** Verify Vulkan ICD drivers are installed (`vulkaninfo --summary`). On hybrid laptops, check `AQ_DRM_DEVICES` or `WGPU_BACKEND=vulkan`.
- **No backdrop blur behind bar or glass cards:** Ensure your Hyprland version supports `ext-background-effect-v1` and that `blur_enabled` is `true` in `~/.config/lumeos/settings.json` (or **Settings → Appearance**).
- **File picker still opens GTK/KDE dialog:** Verify `lume-files` portal registration in `~/.local/share/xdg-desktop-portal/portals/` and restart `xdg-desktop-portal.service` (`systemctl --user restart xdg-desktop-portal`).
- **Calculator shows engine unavailable:** Ensure the `qalc` binary (`libqalculate`) is installed and in `$PATH`.
- **Video playback missing codecs in `lume-player`:** Install `gst-plugins-good`, `gst-plugins-bad`, and `gst-libav` (or distro equivalents).
- **Theme switch doesn't update GTK or Qt apps:** Check that `lume-accent-sync.path` is active (`systemctl --user status lume-accent-sync.path`) and that `QT_QPA_PLATFORMTHEME=qt6ct` is set in your session environment.
