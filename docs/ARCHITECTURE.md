# LumeOS Architecture

LumeOS is a modular Rust desktop environment and native application suite built specifically for **Hyprland** on Wayland. Rather than embedding web views or scripting runtimes, every shell surface, daemon, settings pane, and bundled application compiles to native Rust backed by **`wgpu`**, **`iced`**, and **`libcosmic`**.

---

## 1. Crate Dependency Graph

```mermaid
flowchart TB
    subgraph Shell["Shell & System Apps (apps/)"]
        BAR["lume-bar<br/>Top bar, Dock, Control Center,<br/>Overview, OSDs, Switcher"]
        LUI["lume-launcher-ui<br/>Spotlight overlay"]
        LD["lume-launcherd<br/>Search & frequency daemon"]
        SET["lume-settings<br/>System Settings UI"]
        MON["lume-monitor<br/>Process & resource monitor"]
        CTH["lume-cosmic-theme<br/>COSMIC theme writer"]
    end

    subgraph Suite["Native App Suite (apps/)"]
        FILES["lume-files<br/>File Manager + XDG Portal"]
        TERM["lume-term<br/>GPU Terminal"]
        EDIT["lume-edit<br/>Text Editor"]
        PLAY["lume-player<br/>Media Player"]
        VIEW["lume-viewer<br/>Image Viewer"]
        CALC["lume-calc<br/>Calculator"]
        MIRR["lume-mirror<br/>Phone Mirroring"]
    end

    subgraph Core["Shared Workspace Crates (crates/)"]
        UI["lume-ui<br/>Glass surfaces, Palette, Motion,<br/>Scroll, Traffic Lights, Icons"]
        SC["lume-shell-core<br/>Hyprland IPC, D-Bus, Audio, Net,<br/>Monitors, Dock, Notifications, Shot"]
        SETC["lume-settings-core<br/>Atomic settings.json store,<br/>Decorations, Input, Power, Wallpapers"]
        RES["lume-resources<br/>Embedded SVG/icon assets"]
    end

    subgraph ThirdParty["Vendored Rendering & App Backends (third_party/)"]
        LC["libcosmic + iced<br/>Wayland blur, smooth scroll,<br/>straight-alpha SVG, clipboard"]
        CT["cosmic-text<br/>Unhinted swash + disk font cache"]
        CG["cryoglyph<br/>CoreText luminance WGSL shader"]
        CB["COSMIC Library Backends<br/>cosmic-files · cosmic-term · cosmic-edit<br/>cosmic-player · cosmic-viewer · cosmic-calculator<br/>iced_video_player"]
    end

    subgraph Platform["Wayland / Linux Platform"]
        HYPR["Hyprland Compositor<br/>+ lume-winanim / lume-decor"]
        DBUS["D-Bus & XDG Portals<br/>NetworkManager · BlueZ · UPower<br/>PipeWire · MPRIS · SNI"]
        GPU["Vulkan / OpenGL ES via wgpu"]
    end

    BAR --> UI & SC & SETC & RES
    LUI --> UI & SC & RES
    LUI -. "Unix socket IPC" .-> LD
    SET --> UI & SETC & SC & RES
    MON --> UI & SC & RES

    FILES & TERM & EDIT & PLAY & VIEW & CALC --> UI & RES
    MIRR --> UI
    FILES & TERM & EDIT & PLAY & VIEW & CALC --> CB

    UI --> LC
    CB --> LC
    LC --> CG --> CT
    LC --> GPU

    SC --> HYPR & DBUS
    SETC --> HYPR & DBUS
    FILES -. "org.freedesktop.impl.portal.FileChooser" .-> DBUS
    CTH -. "writes cosmic-theme" .-> LC
```

---

## 2. Core Workspace Layers

### Shared Crates (`crates/`)

| Crate | Purpose |
| :--- | :--- |
| **`lume-ui`** | LumeOS's design system and widget toolkit on top of `libcosmic`/`iced`: adaptive Light/Dark `Palette` synchronized with the XDG color-scheme portal, translucent glass cards (`glass.rs`), spring/easing animation primitives (`anim.rs`), calibrated scroll containers (`scroll.rs`), window chrome/controls (`lights.rs`), and vector icon registry (`lume_icons.rs`). |
| **`lume-shell-core`** | Pure-Rust system integration layer with zero UI widgets: Hyprland IPC event/command sockets (`hypr.rs`, `monitors.rs`, `overview.rs`, `dock.rs`, `desks.rs`), D-Bus clients (`dbus.rs`, `tray.rs`, `dbusmenu.rs`, `notifications/`, `bluetooth.rs`, `net.rs`, `power.rs`, `media.rs`), PipeWire/WirePlumber audio (`audio.rs`), backlight & DDC/CI brightness (`brightness.rs`), screenshot/screen-recording pipeline (`shot.rs`, `capture.rs`), and process telemetry (`procmon/`). |
| **`lume-settings-core`** | Atomic, read-before-write configuration store for `~/.config/lumeos/settings.json` (`store.rs`, `watch.rs`), plus domain controllers for Hyprland decorations (`decorations.rs`), input/keybinds (`hypr_input.rs`, `keybinds.rs`), multitasking/dock (`multitasking.rs`), power/idle (`power.rs`), wallpapers (`wallpapers.rs`), audio/network/Bluetooth, default apps, storage, and system info. |
| **`lume-resources`** | Compile-time embedded vector icons and static UI resources shared across the shell and app suite. |

### Shell & Daemons (`apps/`)

- **`lume-bar`** — Single multi-surface Wayland `wlr-layer-shell` process hosting the Top Bar, Dock, Control Center, Notification Center, Overview, Alt+Tab switcher, Display Mode switcher, Power Menu, Emoji Picker, OSD popups, and Screenshot/Capture HUD. Sharing one `wgpu` device and atlas across shell surfaces keeps VRAM usage low and popover open latency near-instant.
- **`lume-launcher-ui` + `lume-launcherd`** — Split into a resident background daemon (`lume-launcherd`, zero GUI dependencies) that maintains desktop entry, file, window, and usage-frequency indices, and a layer-shell frontend (`lume-launcher-ui`) that queries it over a local Unix socket.
- **`lume-settings` & `lume-monitor`** — First-party native windows sharing `lume-ui` and `lume-settings-core` / `lume-shell-core`.
- **`lume-cosmic-theme`** — Lightweight standalone utility invoked by `toggle-theme` and the accent-sync watcher to write synchronized `cosmic-theme` configuration files so every `libcosmic` app matches LumeOS's active Light/Dark palette and accent color immediately.

---

## 3. GPU Rendering & Typography Pipeline

LumeOS's visual clarity comes from four coordinated patches in `third_party/` (detailed in [`third_party/UPSTREAM.md`](../third_party/UPSTREAM.md)):

```mermaid
flowchart LR
    T["Text Buffer<br/>(cosmic-text)"] --> S["Unhinted Swash Rasterizer<br/>+ On-Disk Font/Weight Cache"]
    S --> A["Glyph Texture Atlas<br/>(cryoglyph / etagere)"]
    A --> W["WGSL Text Fragment Shader<br/>CoreText Luminance Gamma<br/>& Stem Darkening"]
    W --> FB["wgpu Surface"]
    B["ext-background-effect-v1<br/>Wayland Blur Regions"] --> COMP["Hyprland Compositor<br/>Dual-Kawase Backdrop Blur"]
    FB --> COMP
```

### 3.1 `cosmic-text` — Fast Startup & Unhinted Smooth Stems
- **Persistent disk cache:** System font faces and variable-font weight axes are cached on disk between launches, eliminating repeated system-font scanning overhead on cold start.
- **Globally unhinted swash rasterization:** Grid-fitting hinting is disabled in `src/swash.rs` so glyph stems preserve their true optical proportions across both `1×` and fractional (`1.25×`, `1.5×`) Wayland scales rather than snapping unevenly to integer pixels.

### 3.2 `cryoglyph` — CoreText-Inspired Luminance-Aware Text Shader
- Standard alpha blending on sRGB framebuffers thins light text on dark backgrounds and weakens dark ink on light backgrounds.
- In `third_party/cryoglyph/src/shader.wgsl`, LumeOS applies a luminance-aware gamma curve to glyph coverage masks before blending:
  - **sRGB framebuffer (`ColorMode::Web`, default):** computes foreground luminance (`Rec. 709`) and smoothly interpolates gamma from **`0.78`** (dark ink on light backgrounds — crisp optical stem weight) to **`0.72`** (light ink on dark backgrounds — compensating sRGB blend thinning).
  - **Linear framebuffer (`ColorMode::Accurate`):** applies dark-ink stem darkening (`gamma` from `0.60` to `1.0` via `smoothstep` on sRGB-encoded foreground luminance).

### 3.3 `libcosmic` / `iced` — Native Wayland Blur, Scroll Physics & SVG Fidelity
- **Native Wayland Backdrop Blur (`ext-background-effect-v1`):** `iced_winit` tracks per-window `ExtBackgroundEffectSurfaceV1` objects and pending blur regions so translucent glass panels request compositor-native Kawase blur from Hyprland instead of expensive client-side passes.
- **Smooth Scroll Physics:** Mouse wheel scrolling uses a calibrated 40 px notch with a 120 ms glide curve and up to 2.5× momentum boost, while touchpad gestures remain 1:1.
- **Straight-Alpha SVG Upload:** Rasterized SVGs are uploaded to the `wgpu` atlas with straight alpha rather than premultiplied dark edges, eliminating dark fringes around colored icons on light backgrounds.
- **Wayland Clipboard Persistence:** Clipboard ownership is handed off cleanly when a LumeOS window closes so copied text/items survive closing the source app.
- **Single-Portal Color Scheme Consistency:** Apps enable `lume-ui`'s `xdg-portal` feature (never `libcosmic`'s directly) so both window chrome and `lume-ui::Palette` follow the XDG `color-scheme` portal in lockstep.

---

## 4. Hyprland IPC, Plugins & System Integration

### Hyprland IPC & Global Shortcuts
- `lume-shell-core` connects directly to Hyprland's command socket (`.socket.sock`) and real-time event stream (`.socket2.sock`) to track workspaces, active windows, monitors, focus changes, and fullscreen states without polling.
- Shell overlays (Overview, Alt+Tab switcher, Emoji Picker, Power Menu, Display Mode switcher) bind through Hyprland global shortcuts (`lume:*` dispatchers in `hypr/config/keybinds.lua`).

### Dock ↔ `lume-winanim` Genie Animation Bridge
- When the Dock lays out app icons, `lume-bar` writes each app's live screen-space target rectangle to `$XDG_RUNTIME_DIR/lume-dock-targets.tsv`.
- The optional **`lume-winanim`** C++ Hyprland plugin reads those coordinates and registers a `Render::IWindowTransformer` that deforms the window's GPU FBO into a **16×16 triangle mesh** funneling directly into (and expanding back out of) its exact Dock icon, while suppressing compositor shadow/fade/wobble artifacts during the transition.

### D-Bus & XDG Desktop Portals
- All D-Bus communication uses pure-Rust async `zbus` over the session and system buses:
  - **System bus:** NetworkManager, BlueZ, UPower, power-profiles-daemon, systemd-logind.
  - **Session bus:** `org.freedesktop.Notifications`, `org.kde.StatusNotifierWatcher` / `StatusNotifierItem` + `com.canonical.dbusmenu`, `org.mpris.MediaPlayer2`, and `org.freedesktop.portal.Settings` (`color-scheme` + `accent-color`).
- **`lume-files`** registers as an `org.freedesktop.impl.portal.FileChooser` implementation so GTK, Qt, Electron, and browser file dialogs open natively in LumeOS Files.

---

## 5. Consuming Upstream COSMIC Backends as Libraries

A central architectural principle of LumeOS is **zero unnecessary forks of complex app engines**. Instead of reimplementing a terminal emulator, GVFS file backend, syntax highlighter, GStreamer pipeline, image decoder, or CAS calculator engine from scratch:

1. Each upstream COSMIC app (`cosmic-files`, `cosmic-term`, `cosmic-edit`, `cosmic-player`, `cosmic-viewer`, `cosmic-ext-calculator`) is vendored in `third_party/` with a **minimal, surgical patch** that exposes its tested backend modules via `src/lib.rs` (and, for `cosmic-ext-calculator`, gates the upstream GUI behind an optional `app` feature).
2. All LumeOS frontends (`apps/lume-{files,term,edit,player,viewer,calc}`) import those backends as normal Cargo library dependencies and wrap them in `lume-ui` chrome, palettes, glass sidebars, and unified keyboard shortcuts.
3. Because every crate shares a single workspace `Cargo.lock` and a single pinned `libcosmic` / `iced` tree in `third_party/`, all 10+ binaries compile against one unified rendering stack with zero duplicate `libcosmic` builds.

See [`third_party/UPSTREAM.md`](../third_party/UPSTREAM.md) for the exact commit hashes, licenses, and patch inventory of every vendored crate.
