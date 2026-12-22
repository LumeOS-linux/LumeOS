# Lume Connect

**A modular Android ↔ Linux companion bridge for LumeOS — written in Rust and Kotlin.**

Lume Connect links your Linux Wayland desktop with your Android phone and tablet over WebSocket (direct LAN/Tailscale, Bluetooth PAN fallback, or an optional self-hosted TLS relay). It provides bidirectional clipboard sync (text, images, and password-manager secret hints), fast Bluetooth headset switching across devices, real-time phone telemetry & radio controls, a privileged `uid=2000` Shizuku bridge, and a signature-protected AIDL SDK for companion Android apps.

## Architecture

```text
                  ┌──────────────────────────────────────┐
                  │   lume-relay (Optional WSS Relay)    │
                  └───────────▲──────────────▲───────────┘
                              │ WSS          │ WSS
                              │ (outbound)   │ (outbound)
  ┌───────────────────────────┴───┐      ┌───┴──────────────────────────────┐
  │  lume-desktop (Linux, Rust)   │◄────►│  Lume (Android, Kotlin)          │
  │  • lumed (hub + WS :4780)     │ LAN /│  • LumeShellService (uid=2000)   │
  │  • Wayland ClipSync (wl-copy) │ BT   │    - exec(), IClipboard, BtCtl   │
  │  • Unix sock ($XDG_RUNTIME)   │      │    - PhoneStatus & radio control │
  │  • lume-ctl CLI               │      │  • LumeForegroundService (WS)    │
  └───────────────────────────────┘      │  • SystemHealthChecker UI        │
                                         │  • LumeBridgeService (AIDL)      │
                                         └───────────────▲──────────────────┘
                                                         │ protectionLevel="signature"
                                                         │ (shared release keystore)
                                         ┌───────────────┴──────────────────┐
                                         │   Satellite Apps (lume-sdk)      │
                                         │   • Custom AIDL satellites       │
                                         └──────────────────────────────────┘
```

## Components

- **`crates/lume-protocol/`** — Shared JSON/WebSocket wire protocol and local Unix IPC message schema used by the relay, desktop daemon, CLI, and Android companion.
- **`crates/lume-relay/`** — Lightweight WebSocket relay server (`lume-relay`) for self-hosting behind Caddy/Nginx TLS. Automatically evicts stale sessions when a `device_id` reconnects.
- **`crates/lume-desktop/`** — Desktop daemon (`lumed`) and instant CLI client (`lume-ctl`) communicating over `$XDG_RUNTIME_DIR/lume-connect.sock`, with native Wayland clipboard watching (`wl-paste` / `wl-copy`).
- **`android/sdk/`** — `lume-sdk` Android library (AIDL + Kotlin coroutines/Flow `LumeClient`) allowing signature-matched satellite apps to reuse Lume Connect's `uid=2000` Shizuku session and desktop event bus.
- **`android/app/`** — `Lume`, the Android app (`com.lume.connect`), with three tabs, home, routines and settings: persistent WebSocket client, Shizuku `UserService`, ClipSync, Bluetooth headset handoff, instant phone status, health diagnostics, and home-screen widgets.
- **`android/routines/`** — The routines (screen off, display, animations, network, wireless ADB, wallpaper), their 6 home-screen widgets, the Quick Settings tile and the floating panel. A library of the app: they run in its one foreground service.
- **`android/brand/`** — Lume's mark, section icons, typeface, palette and Compose parts. The drawables come from `tools/brand.py`.
- **`android/widgets/`** — The last version of the former `Lume Routines` app (`com.lume.widgets`): it runs nothing and only hands its routines over to Lume (`HandoverProvider`, behind the `BRIDGE` signature permission). Install it over the old one, open Lume, then uninstall it.
- **`systemd/`** — Ready-to-use systemd units for the desktop user daemon (`lumed.service`) and optional relay server (`lume-relay.service`).
- **`docs/protocol.md`** — Wire protocol and AIDL bridge specification.

## Quick Start

### 1. Build & Test Rust Crates (Desktop + Relay)

```bash
cd lume-connect
cargo test --workspace
cargo build --release --workspace
```

Install the desktop binaries to `~/.local/bin/`:

```bash
install -Dm755 target/release/lumed target/release/lume-ctl ~/.local/bin/
```

### 2. Configure the Desktop Daemon (`lumed`)

Create a shared secret token and optional environment file:

```bash
mkdir -p ~/.config/lume-connect
openssl rand -hex 32 > ~/.config/lume-connect/token
chmod 600 ~/.config/lume-connect/token
```

Optional `~/.config/lume-connect/env`:

```bash
LUME_DEVICE_ID=desktop
LUME_DEVICE_NAME=MyDesktop
LUME_DIRECT_BIND=0.0.0.0:4780
# Optional self-hosted WSS relay:
# LUME_RELAY_URL=wss://relay.example.com/ws
# Optional Bluetooth MAC of a shared headset for fast switching:
# LUME_HEADSET_MAC=AA:BB:CC:DD:EE:FF
```

Enable the user service (also installed in the top-level `systemd/lumed.service`):

```bash
install -Dm644 systemd/lumed.service ~/.config/systemd/user/lumed.service
systemctl --user daemon-reload
systemctl --user enable --now lumed.service
```

Test with `lume-ctl`:

```bash
lume-ctl status
lume-ctl devices
lume-ctl clip "Hello from Linux!"
```

### 3. Optional Self-Hosted Relay (`lume-relay`)

On a VPS or always-on host behind a TLS reverse proxy (Caddy/Nginx):

```bash
sudo install -Dm755 target/release/lume-relay /usr/local/bin/lume-relay
sudo install -Dm644 systemd/lume-relay.service /etc/systemd/system/lume-relay.service
# Place the same shared token in /etc/lume-connect/token (owned by lume-relay, mode 0600)
sudo systemctl daemon-reload
sudo systemctl enable --now lume-relay.service
```

### 4. Build the Android Companion & Widgets

Requires Android SDK (compileSdk 36) and JDK 17:

```bash
# Debug build (all modules: :sdk, :app, :widgets)
./android/build.sh

# Release build signed with your own keystore properties file
./android/build.sh --release --signing /path/to/release-signing.properties
```

Signing properties format (`release-signing.properties`):

```properties
storeFile=release.keystore
storePassword=your-store-password
keyAlias=your-key-alias
keyPassword=your-key-password
```

> **Note:** Both `:app` (`com.lume.connect`) and `:widgets` (`com.lume.widgets`) must be signed with the **same keystore** so Android grants the `signature`-level `com.lume.connect.permission.BRIDGE` AIDL permission.

## License

The Rust crates in `lume-connect` are dual-compatible under the MIT license (see `Cargo.toml`) as part of the LumeOS repository.
