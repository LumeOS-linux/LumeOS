# Changelog

All notable changes to **LumeOS** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Phone Mirroring (`lume-mirror`)**: an Android phone's screen in a window of its own shape, with pointer, touch, keyboard and rotation, over the local network, the tailnet, the Lume Connect relay or adb. Picture and input are encrypted with keys made for each session; the relay introduces the phone to the computer, so use one you trust. The phone stops sending while the window is hidden. It takes the place of `scrcpy` in Settings > Devices and in the top bar's phone page.

### Removed

- `lume-sidecar mirror` no longer has a renderer of its own: it starts `lume-mirror`. Its `--relay`, `--relay-url`, `--max-size`, `--screen-off` and `--new-display` options are gone.

## [0.1.0-alpha] - 2026-12-14

### Added

- **Native Rust Desktop Shell (`lume-bar`, `lume-shell-core`, `lume-ui`, `lume-resources`)**
  - Wayland layer-shell top bar with dynamic workspace pills, active application indicator, system tray (StatusNotifierItem + D-Bus menu), clock, and battery/network/audio indicators.
  - macOS-style Dock with icon magnification, tiled-window-aware auto-hide, click-to-minimize, and live icon target coordinates published for Genie window animations.
  - Control Center with customizable tile grid, quick toggles (Wi-Fi, Bluetooth, Night Light, Caffeine, Power Profiles, Do Not Disturb, Airplane Mode), brightness/DDC sliders, and media controls.
  - Notification Center, Alt+Tab window switcher, minimized window switcher, Overview, Display Mode picker, Power Menu, Emoji Picker, and Screenshot/Screen-Record HUD.
- **Spotlight-Style Launcher (`lume-launcher-ui`, `lume-launcherd`)**
  - Fast background indexing daemon covering desktop applications, recent files, open Hyprland windows, frequency ranking, and inline calculator expressions.
- **Native Settings & System Monitor (`lume-settings`, `lume-settings-core`, `lume-monitor`)**
  - Unified Settings application with atomic `settings.json` persistence covering Appearance, Decorations, Displays, Multitasking/Dock, Input, Keybinds, Audio, Wi-Fi, Bluetooth, Network, Power & Idle, Wallpapers, Default Apps, Storage, and System Info.
  - Real-time CPU, memory, GPU, disk, network, and process monitor.
- **Six Native Desktop Applications**
  - `lume-files` (with XDG Desktop Portal `FileChooser` integration), `lume-term`, `lume-edit`, `lume-player`, `lume-viewer` (including HEIF/AVIF via `libheif`), and `lume-calc` (powered by `qalc`).
- **Rendering & Typography Stack (`third_party/`)**
  - Vendored and patched `libcosmic` / `iced` with `ext-background-effect-v1` native Wayland blur, calibrated smooth scroll physics, straight-alpha SVG rendering, optical tracking, and Wayland clipboard persistence.
  - Patched `cryoglyph` with CoreText-inspired luminance-aware gamma and stem-darkening WGSL shader for both sRGB and Linear framebuffers.
  - Patched `cosmic-text` with persistent on-disk font/weight cache and globally unhinted swash rasterization for crisp fractional-scale rendering.
- **Hyprland Preset, GPU Plugins & Unified Themes (`hypr/`, `themes/`)**
  - Modular Lua Hyprland configuration (`hypr/lume.lua`), focus-raise navigation, `hyprlock` / `hypridle` configs, and optional C++ plugins (`lume-winanim` 16×16 GPU Genie minimize/restore, `lume-decor` physical-pixel borders & groupbar icons, patched `hyprbars`).
  - Synchronized Light & Dark theming across `libcosmic` (`lume-cosmic-theme`), GTK3/GTK4/`libadwaita`, Qt6/Kvantum, and `xsettingsd`.
- **Installer, Diagnostics, Packaging & CI**
  - Automated installer (`install.sh`), environment diagnostics (`lume-doctor`), icon normalization pipeline (`scripts/`), Arch AUR packaging templates (`packaging/arch/`), and GitHub Actions CI & draft release workflows.

[Unreleased]: https://github.com/gabrielrieger8-cmyk/LumeOS/compare/v0.1.0-alpha...HEAD
[0.1.0-alpha]: https://github.com/gabrielrieger8-cmyk/LumeOS/releases/tag/v0.1.0-alpha
