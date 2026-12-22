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

## On lume-comp (LumeOS)

When `$XDG_RUNTIME_DIR/lume-comp.sock` answers `sidecar_status`, the host asks the compositor for the
screen instead of making one (`src/lumecomp.rs`):

- **Extend:** `sidecar_start` with the device's screen size, refresh and scale. The compositor makes a
  virtual output with no connector, which draws only when something changed, places it right of the
  others and removes it when the session's connection closes.
- **Mirror:** `sidecar_start` with `target` (the output to show, or the first enabled one). The
  stream carries the whole output; the device fits it into its screen, and touch and pen positions
  across the picture are moved into `fit` before they reach `uinput` (`ScreenMap`).
- **Input:** the touch and pen devices take the names the session gives (`Lume Sidecar Touch N`,
  `Lume Sidecar Pen N`), the same product id and a `phys` of their own (`lume-sidecar/sessionN`), so
  libinput pairs them for palm rejection and two tablets stay apart. The pen comes in and out of
  range once right after it is made. No `hyprctl` binding: the compositor routes by name, and reads
  edge and three-finger gestures from the touch device itself.
- **Events:** `fit` updates the mapping; `target_lost` and `ended` end the stream.
- A left/above/below placement is not applied yet: move the output in Settings.

The protocol is described in the lume-comp report of `feat/tela-virtual` (`sidecar_*` requests).

## Who comes in

Knowing the pairing token is not enough: the relay has it too. After the token is proved the
desktop's user is asked once for each device, address and way in (`src/door.rs`), and nothing changes
for a device that was not let in: not the choice of cable or Wi-Fi, not the session that is on.

- **Once for each new device and place.** It is remembered for 30 days without use in
  `~/.config/lume-connect/sidecar-known.json` (0600, no secret): by its address on the home network
  or Tailscale, or by the serial number of the phone on the cable. A broken file: nobody is known.
- **The cable does not prove which program of the phone dialled.** Once a phone was let in, any
  program on it that has the token comes in too.
- **The device waits for the answer** and comes in on the same connection. The app dials again by
  itself for 15 seconds, or for the `waits_s` of its hello (60 at most); after that it is told to open Sidecar again, and an «Allow» still
  holds for two minutes.
- **After a no, or no answer,** nobody is asked about for 1, 5, 30, then 120 minutes. Who is known
  still comes in.
- **The input channel** is taken only from the device of the session, at the same address and way.

The question is a card of the bar (`apps/lume-bar/src/consent.rs`), on lume-comp only. A program's
click on «Allow» does not count: the card asks for the keyboard after the click, and lume-comp gives
it only for a click of the user. Without the bar beside this program, a device nobody let in is
refused with "This computer can't ask yet: update LumeOS.", on the device and on the desktop.

```bash
lume-sidecar status                # who was let in, and the networks listened on or left out
lume-sidecar forget <id> [--addr]  # its session ends now; asked about again next time
lume-sidecar allow-new             # ask about new devices for 2 minutes, also after a no
```

They talk to the running service on `$XDG_RUNTIME_DIR/lume-sidecar/control.sock` (0600,
`src/control.rs`). It holds `lock` in the same folder while it runs: `forget` fails and says so when
the service is alive and does not confirm.

**Where it listens** (`src/nets.rs`): the loopback for the cable, the interfaces of the home network
(a network card, with a default route and a private address: not a bridge nor a VPN) and `tailscale0`, each socket tied to its interface. A
virtual machine or a container cannot reach it, not even at the desktop's home address.
A card without a default route (a cable straight to another computer) is left out; the log and
`status` say so. `LUME_SIDECAR_BIND` replaces all of it with one address, for test benches.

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
