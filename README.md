<div align="center">

<img src="docs/assets/lumeos-logo.svg" alt="LumeOS Logo" width="112" height="112" />

# LumeOS

**A cohesive, native Rust desktop environment and app suite for Hyprland — built on `libcosmic`, `iced`, and `wgpu`.**

[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0--only-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-orange.svg?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Hyprland](https://img.shields.io/badge/Compositor-Hyprland-00A8E8.svg)](https://hyprland.org/)
[![Wayland](https://img.shields.io/badge/Display-Wayland-FFBC00.svg?logo=wayland&logoColor=black)](https://wayland.freedesktop.org/)
[![CI](https://github.com/gabrielrieger8-cmyk/LumeOS/actions/workflows/ci.yml/badge.svg)](https://github.com/gabrielrieger8-cmyk/LumeOS/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/gabrielrieger8-cmyk/LumeOS?include_prereleases&label=Release)](https://github.com/gabrielrieger8-cmyk/LumeOS/releases)
[![Discussions](https://img.shields.io/github/discussions/gabrielrieger8-cmyk/LumeOS?label=Discussions)](https://github.com/gabrielrieger8-cmyk/LumeOS/discussions)

[Why LumeOS?](#why-lumeos) · [What's Included](#whats-included) · [Quick Start](#quick-start) · [Architecture](docs/ARCHITECTURE.md) · [Configuration](docs/CONFIGURATION.md) · [Contributing](CONTRIBUTING.md)

</div>

---

## Showcase

<!--
  MEDIA PLACEHOLDERS — Ready for final verified captures before public release.
  See docs/MEDIA_CHECKLIST.md for the capture specs, lighting pairs, and privacy checklist.

<p align="center">
  <img src="docs/assets/hero.gif" alt="LumeOS Desktop Tour — Dock, Genie minimize, Launcher, Overview, and Light/Dark switch" width="100%" />
</p>

| Dark Mode | Light Mode |
| :---: | :---: |
| <img src="docs/assets/desktop-dark.png" alt="LumeOS Dark Mode Desktop" width="100%" /> | <img src="docs/assets/desktop-light.png" alt="LumeOS Light Mode Desktop" width="100%" /> |
-->

> **Screenshots & hero demo GIF coming with the `v0.1.0-alpha` release.**
> See [`docs/MEDIA_CHECKLIST.md`](docs/MEDIA_CHECKLIST.md) for the showcase capture checklist (`hero.gif`, `desktop-dark.png`, `desktop-light.png`, and app suite shots).

---

## Why LumeOS?

Hyprland gives Linux users an extraordinary Wayland compositor, yet assembling a complete desktop around it usually means stitching together disparate panels, launchers, settings scripts, portals, and mismatched GTK/Qt/Electron apps.

**LumeOS** is a ground-up, cohesive desktop environment and native application suite written in Rust for Hyprland — combining the speed and tiling power of Hyprland with the typographic craft, motion physics, and visual unity of a first-party desktop.

- **100% Native Rust Shell & 10-App Suite** — ~145k lines of Rust across shell surfaces, daemons, settings, and daily-driver apps. Zero Electron, zero QML runtime overhead, instant cold starts, and low idle memory.
- **CoreText-Inspired Text Rendering (`cryoglyph` + `cosmic-text`)** — Custom luminance-aware gamma and stem-darkening WGSL text shader for both sRGB and Linear framebuffers, paired with unhinted swash rasterization and persistent on-disk font/weight caching for crisp text at both `1×` and fractional display scales.
- **Native Wayland Blur & Smooth Scroll Physics (`libcosmic` / `iced`)** — Compositor-native backdrop blur via `ext-background-effect-v1`, macOS-calibrated smooth scroll glide (40 px wheel notch, 120 ms glide, 1:1 touchpad, up to 2.5× momentum boost), straight-alpha SVG rendering without dark fringes, and Wayland clipboard persistence across window close.
- **Optional GPU Genie Minimize/Restore (`lume-winanim`)** — Native Hyprland C++ plugin rendering a 16×16 deformable GPU FBO triangle mesh aimed directly at each app's live Dock icon coordinates, with zero shadow/blur flicker.
- **Unified Light & Dark Theming Everywhere** — One toggle synchronizes `libcosmic` / `iced` apps, GTK3/GTK4/`libadwaita`, Qt6/Kvantum, and Hyprland borders/decorations with a single shared accent color.
- **Graceful Degradation by Design** — Optional hardware and workflow integrations (Bluetooth earbuds battery, wireless screen cast, voice dictation, DDC/CI external monitor brightness, companion phone bridge, VPN/Tailscale status) stay cleanly hidden when unconfigured.

---

## What's Included

### Desktop Shell & System Tools

| Component | Binary / Crate | Role |
| :--- | :--- | :--- |
| **Top Bar, Dock & Overlays** | `lume-bar` | Layer-shell top bar, macOS-style magnifying Dock, Control Center, Notification Center, Alt+Tab window switcher, Overview, OSDs, Power Menu, Display Mode switcher, Emoji picker, Screenshot/Screen-record HUD |
| **App & File Launcher** | `lume-launcher-ui` + `lume-launcherd` | Instant Spotlight-style launcher UI backed by a lightweight Rust indexing daemon (apps, files, open windows, frequency ranking, calculator evaluation) |
| **System Settings** | `lume-settings` | Native multi-pane Settings app (Appearance, Decorations, Displays, Multitasking & Dock, Input, Keybinds, Audio, Wi-Fi, Bluetooth, Network, Power & Idle, Wallpapers, Default Apps, Storage, System Info) |
| **System Monitor** | `lume-monitor` | Native process, CPU, memory, GPU, disk, and network activity monitor |
| **Theme Synchronizer** | `lume-cosmic-theme` | Translates LumeOS's active Light/Dark mode and accent hex into native `cosmic-theme` configs on the fly |

### Native Application Suite

Powered by upstream System76 COSMIC backends consumed cleanly as Rust libraries with LumeOS's unified chrome, glass surfaces, and typography:

| Application | Binary | Highlights |
| :--- | :--- | :--- |
| **Files** | `lume-files` | Full-featured file manager + native **XDG Desktop Portal** (`FileChooser`) integration with GVFS, `io_uring`, tabs, previews, and trash |
| **Terminal** | `lume-term` | GPU-accelerated terminal (`alacritty_terminal` backend) with custom selection colors, Kitty-style cursor trail, fading blink, and splits/tabs |
| **Text Editor** | `lume-edit` | Fast syntax-highlighted code & prose editor (`cosmic-text` + `syntect` + optional Vi mode) |
| **Media Player** | `lume-player` | Hardware-accelerated GStreamer audio/video player with zero idle redraws when paused |
| **Image Viewer** | `lume-viewer` | Crisp image viewer with EXIF support, animated GIF/WebP, SVG, and HEIF/AVIF decoding via `libheif` |
| **Calculator** | `lume-calc` | Precision scientific & unit-aware calculator powered by `qalc` (`libqalculate`) with exact chaining and formula history |
| **Phone Mirroring** | `lume-mirror` | An Android phone's screen in a window of its own shape, used with pointer, touch and keyboard, over Lume Connect or adb |

### Hyprland Configuration, GPU Plugins & Themes

- **`hypr/`** — Modular Lua-based Hyprland preset (`hypr/lume.lua`), animations, decorations, window rules, focus-raise logic, `hyprlock` / `hypridle` configs, and optional native C++ plugins:
  - **`lume-winanim`** — 16×16 GPU deformable Genie minimize/restore mesh synced with Dock icon positions.
  - **`lume-decor`** — Physical-pixel window borders at fractional scales, app icons inside groupbar tabs, and a group-menu button.
  - **Patched `hyprbars`** — Titlebar buttons with opposite-side placement support.
- **`themes/`** — Coordinated Light & Dark styles for GTK3, GTK4/`libadwaita`, Qt6/Kvantum (`KvLibadwaita`), `xsettingsd`, `toggle-theme`, and accent synchronization.
- **`scripts/`** — Icon pipeline (`setup-icons.sh`, `fetch-app-icons.sh`, `normalize-theme-icons.py`) and diagnostics (`lume-doctor`).
- **`lume-connect/`** — Optional Android ↔ Linux companion bridge (Rust desktop daemon `lumed` + `lume-ctl`, standalone WebSocket relay `lume-relay`, systemd unit [`systemd/lumed.service`](systemd/lumed.service), Android companion app, AIDL SDK, and home-screen widgets) for bidirectional Wayland clipboard sync, Bluetooth headset handoff, and phone telemetry. See [`lume-connect/README.md`](lume-connect/README.md).

---

## Quick Start

> **Status:** `v0.1.0-alpha` — LumeOS is in active early development and targets Wayland sessions running **Hyprland**.

### 1. Clone & Build from Source

```bash
git clone https://github.com/gabrielrieger8-cmyk/LumeOS.git
cd LumeOS
./install.sh
```

The installer builds the Rust workspace, installs binaries, `.desktop` entries, XDG Desktop Portal / D-Bus service files, systemd user units, GTK/Qt/COSMIC themes, and links the Hyprland preset.

### 2. Verify Your Environment

```bash
lume-doctor
```

`lume-doctor` checks your compositor version, Wayland/Vulkan stack, installed binaries, XDG portals, fonts, icon themes, and optional runtime dependencies (and supports `lume-doctor --markdown` for pasting directly into GitHub bug reports).

### 3. Log Into Hyprland

Select **Hyprland** from your display manager (SDDM / greetd / GDM) and sign in. Use `Super + Space` for the Launcher and `Super + Tab` for Overview.

### Packages & Prebuilt Releases

- **Prebuilt Tarballs:** Every tagged release publishes a prebuilt `lumeos-x86_64-linux.tar.zst` archive + `SHA256SUMS.txt` on the [GitHub Releases](https://github.com/gabrielrieger8-cmyk/LumeOS/releases) page.
- **Arch Linux (AUR):** `PKGBUILD` templates for `lumeos-bin` and `lumeos-git` live in `packaging/arch/` for Arch, CachyOS, and EndeavourOS users.
- **Fedora / Debian / Ubuntu / NixOS:** Full dependency lists and build instructions are in [`docs/INSTALLATION.md`](docs/INSTALLATION.md).

---

## Documentation

- [**Architecture**](docs/ARCHITECTURE.md) — Crate dependency graph, `wgpu` + `cryoglyph` + `cosmic-text` rendering pipeline, Hyprland IPC, D-Bus, XDG Desktop Portal, and how upstream COSMIC backends are consumed as libraries.
- [**Installation Guide**](docs/INSTALLATION.md) — Distro-specific dependencies (Arch/CachyOS/EndeavourOS, Fedora, Debian/Ubuntu, NixOS notes), building from source, optional C++ Hyprland plugins, fonts & icons, and `lume-doctor` troubleshooting.
- [**Configuration Guide**](docs/CONFIGURATION.md) — `~/.config/lumeos/settings.json` schema, Hyprland Lua integration (`hypr/lume.lua`), default keybinds, theme switching (`toggle-theme`), and optional integrations.
- [**Upstream Attribution & Patches**](third_party/UPSTREAM.md) — Exact upstream repositories, base versions/commits, licenses, and patch summaries for all 10 vendored crates.
- [**Media Checklist**](docs/MEDIA_CHECKLIST.md) — Capture specifications and privacy checklist for showcase screenshots and hero GIFs.

---

## Contributing

Contributions, bug reports, distro packaging, and hardware compatibility notes are warmly welcome!

- Read [`CONTRIBUTING.md`](CONTRIBUTING.md) for the workspace layout, coding conventions (`cargo fmt`, `cargo clippy`), and PR checklist.
- Please include `lume-doctor --markdown` output when filing a bug report.
- All participants are expected to uphold our [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).
- To report a security issue privately, see [`SECURITY.md`](SECURITY.md).

---

## Community & Support

- **Questions, Show & Tell & Ideas:** [GitHub Discussions](https://github.com/gabrielrieger8-cmyk/LumeOS/discussions)
- **Bug Reports & Feature Requests:** [GitHub Issues](https://github.com/gabrielrieger8-cmyk/LumeOS/issues)
- **Diagnostics:** Run `lume-doctor --markdown` to generate a clean, privacy-safe system report.

---

## License & Acknowledgments

LumeOS is licensed under the **GNU General Public License v3.0 only (`GPL-3.0-only`)** — see [`LICENSE`](LICENSE).

LumeOS stands on the shoulders of extraordinary open-source projects:

- **[System76 / Pop!\_OS COSMIC](https://github.com/pop-os)** (`libcosmic`, `cosmic-text`, `cosmic-files`, `cosmic-term`, `cosmic-edit`, `cosmic-player`, `cosmic-viewer`) and **[cosmic-ext-calculator](https://github.com/edfloreshz/cosmic-ext-calculator)** — for pioneering a pure-Rust Wayland desktop toolkit and application ecosystem.
- **[iced](https://github.com/iced-rs/iced)**, **[cryoglyph](https://github.com/iced-rs/cryoglyph)**, and **[iced\_video\_player](https://github.com/wash2/iced_video_player)** — for the Elm-inspired reactive GPU GUI architecture and `wgpu` text/media rendering.
- **[Hyprland](https://github.com/hyprwm/Hyprland)** — for a blazing-fast, scriptable, plugin-extensible Wayland compositor.
- **[MacTahoe](https://github.com/vinceliuice/MacTahoe-icon-theme)** & **[WhiteSur](https://github.com/vinceliuice/WhiteSur-icon-theme)** icon themes (by vinceliuice) — optional icon theme packs supported by the LumeOS icon pipeline (never bundled; fetched on demand if chosen).

See [`third_party/UPSTREAM.md`](third_party/UPSTREAM.md) for full crate-by-crate licensing and patch provenance.
