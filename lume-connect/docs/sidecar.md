# Lume Sidecar

**Native low-latency Sidecar display streaming for LumeOS (Hyprland + Android) — written in Rust and Kotlin.**

Lume Sidecar turns your Android tablet or phone into a native second Hyprland monitor (Apple Sidecar style) with 10-finger Wayland multitouch, full S-Pen/stylus fidelity (pressure, tilt, hover, barrel buttons, palm rejection), Artemis-inspired Natural Trackpad mode, and wired USB (`adb reverse`) or wireless LAN/Tailscale transport.

## Architecture

- **Host (`lume-sidecar`, Rust)**
  - **Virtual display (`hypr.rs`)**: dynamically creates `HEADLESS-sidecar` via `hyprctl output create headless` + Lua `hl.monitor(...)` (`hyprctl eval`, never mutating `~/.config/hypr/monitors.lua`), with exact `1/120` scale quantization and gap-free lateral placement (`right` / `left` / `above`).
  - **Wayland capture (`capture.rs`)**: silent `zwlr_screencopy_manager_v1` capture with `overlay_cursor = 1` and damage-driven `copy_with_damage` (no interactive portal picker dialog, near-zero idle CPU/GPU).
  - **Hardware encode (`encoder.rs`)**: GStreamer `vah265enc` / `vah264enc` (AMD/Intel VA-API) with automatic fallback (`nvh265enc` / `x264enc`), `b-frames=0`, inline VPS/SPS/PPS headers (`config-interval=-1`), on-demand IDR keyframes, and live bitrate tuning.
  - **Virtual input (`uinput.rs`)**: opens `/dev/uinput` to create `Lume Sidecar Touch` (10-finger Type B multitouch), `Lume Sidecar Stylus` (pen + eraser + pressure + tilt X/Y + hover + barrel buttons), and `Lume Sidecar Input` (relative pointer + hi-res scroll + full keyboard), binding Touch & Stylus exclusively to `HEADLESS-sidecar` in Hyprland.
  - **USB Sidecar (`usb.rs`)**: automatically runs `adb reverse tcp:4785 tcp:4785` for plugged-in Android devices so they connect over USB-C to `127.0.0.1:4785` (<10 ms latency while charging).
- **Client (`com.lume.connect.sidecar`, Kotlin / Android)**
  - **`SidecarDecoder`**: Android `MediaCodec` with `KEY_LOW_LATENCY = 1`, `KEY_PRIORITY = 0`, vendor low-latency hints, and immediate zero-queue rendering onto `SurfaceView`.
  - **`SidecarInputController`**: 3 instant modes (`Touch`, `Trackpad`, `Mouse`), always-on native S-Pen/stylus with automatic palm rejection, letterbox-accurate coordinate mapping, and 3-finger horizontal swipe for Hyprland workspace switching.
  - **`SidecarActivity`**: immersive fullscreen surface with a retractable glassmorphic Apple Sidecar sidebar (`Ctrl`/`Alt`/`Super`/`Shift` sticky modifiers, `Esc`, `Undo`, UTF-8 soft keyboard bar, `Fit/Resize`, and live Performance HUD).

## Quick Start

### 1. Check host readiness

```bash
cd lume-connect
cargo run --release --bin lume-sidecar -- doctor
```

### 2. Run as a persistent host (systemd user unit or terminal)

```bash
cargo build --release --workspace
install -Dm755 target/release/lume-sidecar ~/.local/bin/lume-sidecar
install -Dm644 systemd/lume-sidecar.service ~/.config/systemd/user/lume-sidecar.service
systemctl --user daemon-reload
systemctl --user enable --now lume-sidecar.service
```

Then open **Lume Connect** on your tablet/phone and tap **Estender Desktop para esta Tela** (USB-C via `adb reverse` is tried first automatically, falling back to your LAN/Tailscale IP).

### 3. Or launch from the desktop with 1 command (auto-opens on Android via `lumed`)

```bash
lume-sidecar connect tablet --mode extend --codec hevc --fps 60 --bitrate-kbps 20000
```
