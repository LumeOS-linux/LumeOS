# Upstream Attribution & Vendored Patches

LumeOS vendors 13 upstream Rust crates under `third_party/` so that the entire desktop shell and 10-app suite build reproducibly against a single unified `libcosmic` / `iced` / `wgpu` rendering stack with zero external private dependencies.

Every upstream license is preserved verbatim in its corresponding `third_party/<crate>/` directory.

---

## Summary Table

| Vendored Directory | Upstream Repository | Base Version / Commit | Upstream License | Patch Summary |
| :--- | :--- | :--- | :--- | :--- |
| [`third_party/libcosmic`](libcosmic) | [`pop-os/libcosmic`](https://github.com/pop-os/libcosmic) *(+ embedded `iced`)* | `v1.0.0` (based on `be7937d`) | `MPL-2.0` *(embedded `iced`: `MIT`)* | Native Wayland backdrop blur (`ext-background-effect-v1`), macOS-calibrated smooth scroll physics, straight-alpha SVG upload, Wayland clipboard persistence on window close, optical text tracking, thin overlay scrollbars, bounded popover dropdowns with beak arrow, `Motion` widget, `mouse_area` exit fixes, and logical layer-surface sizing. |
| [`third_party/cosmic-text`](cosmic-text) | [`pop-os/cosmic-text`](https://github.com/pop-os/cosmic-text) | `v0.19.0` (`c24886c`) | `MIT OR Apache-2.0` | Persistent on-disk cache for system font faces and variable weight axes, single-pass weight-axis reading, last-line ellipsize fix, and globally unhinted swash rasterization (`hint(false)`) for smooth optical stems across `1×` and fractional display scales. |
| [`third_party/onig`](onig) | [`iwillspeak/rust-onig`](https://github.com/iwillspeak/rust-onig) | `v6.5.3` | `MIT` | `Region` compares its captures, not where they are kept, so that `syntect` states that are the same are equal; and it is `Send` and `Sync`, so that a file is highlighted on a thread. |
| [`third_party/cryoglyph`](cryoglyph) | [`iced-rs/cryoglyph`](https://github.com/iced-rs/cryoglyph) | `v0.1.0` (`e429a02`) | `MIT OR Apache-2.0 OR Zlib` | CoreText / Ghostty-inspired luminance-aware gamma compensation and stem darkening in `src/shader.wgsl` for both sRGB (`ColorMode::Web`: `0.78` dark ink → `0.72` light ink) and Linear (`ColorMode::Accurate`: `0.60` → `1.0`) framebuffers. |
| [`third_party/smithay-clipboard`](smithay-clipboard) | [`pop-os/smithay-clipboard`](https://github.com/pop-os/smithay-clipboard) *(fork of [`Smithay/smithay-clipboard`](https://github.com/Smithay/smithay-clipboard))* | `v0.8.0` (`sctk-0.20`, `859b02c`) | `MIT` | Lets the clipboard's thread sleep through whatever comes in on the Wayland connection for the rest of the program. |
| [`third_party/wayland-backend`](wayland-backend) | [`Smithay/wayland-rs`](https://github.com/Smithay/wayland-rs) | `v0.3.17` (crates.io) | `MIT` | One lock for every `Backend` on a `wl_display`, so that an object freed on one thread is not read by the event of another. |
| [`third_party/cosmic-term`](cosmic-term) | [`pop-os/cosmic-term`](https://github.com/pop-os/cosmic-term) | `v1.12.0` (`epoch-1.12.0`, `92b3fb5`) | `GPL-3.0-only` | Exposes terminal backend as a Rust library (`src/lib.rs`), adds dedicated selection cell colors, Kitty-style cursor trail and fading blink animation, and ensures clicks focus the terminal even while mouse reporting mode is active. |
| [`third_party/cosmic-files`](cosmic-files) | [`pop-os/cosmic-files`](https://github.com/pop-os/cosmic-files) | `v1.12.0` (`epoch-1.12.0`, `f120c0c`) | `GPL-3.0-only` | Exposes backend modules publicly via `src/lib.rs` so `lume-files` (and `lume-term`'s file dialogs) consume GVFS, `io_uring`, thumbnails, operations, and directory models as a shared Rust library. |
| [`third_party/cosmic-player`](cosmic-player) | [`pop-os/cosmic-player`](https://github.com/pop-os/cosmic-player) | `v1.12.0` (`epoch-1.12.0`, `eb64fd1`) | `GPL-3.0-only` | Exposes the GStreamer `playbin` backend and `iced_video_player` re-exports as a Rust library (`src/lib.rs`) without pulling extra `libcosmic` portal features. |
| [`third_party/cosmic-viewer`](cosmic-viewer) | [`pop-os/cosmic-viewer`](https://github.com/pop-os/cosmic-viewer) | `v1.12.0` (`master`, `5343598`) | `GPL-3.0-only` | Adds AVIF decoding through system `libheif` (`v1_17`) alongside existing HEIF/GIF/WebP/SVG loaders, consumed via its `viewer-core`, `viewer-canvas`, and `viewer-config` workspace crates. |
| [`third_party/cosmic-edit`](cosmic-edit) | [`pop-os/cosmic-edit`](https://github.com/pop-os/cosmic-edit) | `v1.12.0` (`epoch-1.12.0` + `f1113c0`) | `GPL-3.0-only` | Exposes the editor tab, text box, and config backend as a library (`src/lib.rs`) and leaves `Ctrl+PageUp` / `Ctrl+PageDown` unhandled in `text_box` so the host app (`lume-edit`) can handle tab switching. |
| [`third_party/iced_video_player`](iced_video_player) | [`wash2/iced_video_player`](https://github.com/wash2/iced_video_player) *(fork of [`jazzfool/iced_video_player`](https://github.com/jazzfool/iced_video_player))* | `v0.6.0` (`iced-rebase`, `2e82b6b`) | `MIT OR Apache-2.0` | Stops redundant display-rate redraws while paused, lowers audio-only redraw cadence to 4 Hz, and removes `RedrawRequest::At` timers so audio progress rides on the host app's tick. |
| [`third_party/cosmic-calculator`](cosmic-calculator) | [`edfloreshz/cosmic-ext-calculator`](https://github.com/edfloreshz/cosmic-ext-calculator) | `v0.2.1` (`ab2b241`) | `GPL-3.0` | Splits the `qalc` wrapper and operator engine into a standalone library (`src/lib.rs`, crate `cosmic_ext_calculator`) with the upstream GUI gated behind an optional `app` feature so `lume-calc` imports the engine without duplicating `libcosmic`. |

---

## Detailed Patch Notes

### 1. `third_party/libcosmic` (+ embedded `iced`)
- **Wayland backdrop blur (`ext-background-effect-v1`):** Added `wayland::commands::blur` and per-window `ExtBackgroundEffectSurfaceV1` lifecycle management in `iced/winit` so windows and layer surfaces can declare hardware-blurred regions to Hyprland.
- **Partly opaque windows:** `wayland::commands::glass` declares where a window is blurred (`ext-background-effect`) and where it is opaque (`wl_surface.set_opaque_region`), on the thread that presents and in the commit of the frame, so a window with a glass sidebar still hides what is behind the rest of it, over resizes too.
- **No frame of its own:** `Core::window.frame`, on unless an app turns it off, is the 1 px line and padding around the main window; without it the content reaches the window's edge.
- **Corners of its own:** `Core::window.corner_radius` keeps a main window's corners (`cosmic-corner-radius`) through every state and theme change, in place of the theme's.
- **Smooth scroll physics:** Calibrated wheel scrolling to a 40 px notch with a 120 ms glide curve and up to 2.5× momentum acceleration while keeping touchpad scrolling strictly 1:1.
- **SVG & small-image rendering:** Uploaded rasterized SVGs with straight alpha to eliminate dark fringes on colored icons, avoided loading system fonts for SVGs without `<text>` elements, and resampled small raster images to exact physical pixels.
- **Optical text tracking:** Added size-sensitive tracking adjustments in `iced/graphics/src/text.rs` and `paragraph.rs`.
- **Tabular figures:** a font whose family name ends with ` +tnum` (`iced_graphics::text::TABULAR`) is shaped with OpenType `tnum`; asked for through `lume_ui::text::tabular`.
- **Wayland clipboard persistence:** Re-homed Wayland clipboard offers on window close in `iced/winit` so copied contents persist after closing an app.
- **Widgets & polish:** Added `Motion` animation widget, thin overlay scrollbars (`Minimal` style), bounded dropdown popovers with pointer beak and consumer ink color, accurate `mouse_area` `on_exit` semantics (`CursorLeft` only), logical-size layer surfaces, and `visible_bounds` traversal fix.
- **A shortcut is no text:** a letter with Super or Alt held is not written in a `text_input`, as with Ctrl. AltGr (a level of the layout) still writes.
- **Shift+Delete cuts the selection** of a `text_input` as Ctrl+X does; the field kept it all but one letter. With none neither does anything (Ctrl+X took the next letter), and a hidden text's goes by Shift+Delete without a copy.
- **The selected text of a `text_input` reads:** `theme/style/text_input.rs` writes it in the theme's on-accent colour only while that is 4.5:1 on the accent, else in white or black.
- **`text_input`:** opt-in `align_right`, `steady_caret` (no frames of its own while focused), `caret_color` and `caret_gap`, for the Calculator's display; the same text at a new size or in a new font is measured again. What is typed is drawn as it is measured, tracking and all, so the caret and the selection are where its letters are. Opt-in `on_copy`: what is copied or cut goes to the application instead of the clipboard, and nothing is dragged out. The context menu no longer copies or cuts a hidden text (`password()`), as the keyboard never did, and its Paste goes to `on_paste` where there is one.
- **A lens from one window to another:** `wayland::lens::trade`, said by two windows as they are drawn, holds the lens one takes and the one the other gives up until both are drawn, and commits the two one after the other with the buffers they have.
- **`iced/winit`:** a `window::resize` that winit applies at once (Wayland, a floating window) reaches the app as a resize event.
- **`iced/winit`:** a layer, popup or other window of the program's own that asked for no cursor is entered with the arrow, not with the cursor last asked for on another of its surfaces.
- **F11 of the app's own:** `Core::set_f11_maximizes(false)` for an app that uses the key itself (full screen in the Viewer and the Player), so that one press does not maximize the window as well.

### 2. `third_party/cosmic-text`
- **Disk font & weight cache:** Serializes discovered system font faces and variable `wght` axes to disk between runs and reads each face's weight axis once instead of once per `(family, weight)` query.
- **Unhinted rasterization (`src/swash.rs`):** Sets `.hint(false)` globally in `swash_image` and `swash_outline_commands` so glyphs render with smooth, consistent stems across `1×` and fractional Wayland display scales.
- **Layout fix:** Fixed last-line ellipsis truncation (`ellipsize`).
- **Big files in the editor (`src/edit/syntect.rs`, `editor.rs`):** Highlights only the lines in view (the ones above them a little each call, then on a thread of its own, `highlight_on_thread`), keeps a line's parse state with the line when others are put in or taken out above it, and inserts many lines at once.

### 3. `third_party/cryoglyph`
- **Luminance-aware text shader (`src/shader.wgsl`):** Applies foreground-luminance-driven gamma curves to grayscale coverage masks:
  - `ColorMode::Web` (sRGB framebuffer): `gamma = mix(0.78, 0.72, smoothstep(0.12, 0.88, fg_luma))`.
  - `ColorMode::Accurate` (Linear framebuffer): `gamma = mix(1.0, 0.60, 1.0 - smoothstep(0.0, 0.65, fg_srgb_luma))`.

### 4. `third_party/cosmic-{term,files,player,viewer,edit}` & `cosmic-calculator`
- **Library exposure:** Minimal `src/lib.rs` entry points exposing upstream backend modules (`cosmic-files`, `cosmic-term`, `cosmic-player`, `cosmic-edit`, `cosmic-ext-calculator`) for consumption by `apps/lume-*`.
- **Targeted enhancements:**
  - `cosmic-term`: distinct selection colors, Kitty-style cursor trail and fading blink, click-to-focus in terminal mouse mode.
  - `cosmic-viewer`: AVIF image decoding via system `libheif`.
  - `cosmic-edit`: passes `Ctrl+PageUp` / `Ctrl+PageDown` through to the host window for tab navigation.

### 5. `third_party/iced_video_player`
- **Power & idle efficiency:** Eliminated unnecessary redraws when playback is paused and removed `RedrawRequest::At` high-frequency timers during audio-only playback.
- **Seeking back from the end:** a seek ends the end of the stream, so that playing from the new position does not start the video over.
- **The frame on screen:** `Video::shown` says when it starts and ends, and `Video::frames` how many there were, for stepping from what is seen.

### 6. `third_party/wayland-backend`
- **One lock per connection (`src/sys/client_impl/mod.rs`):** a program has several `Backend`s on one `wl_display` (winit's, `iced/winit`'s, the clipboard's), each with a lock of its own around the user data of the objects. An event of one names the objects of the others (`wl_surface.enter` and `leave` carry every `wl_output` the program bound), and read the user data of one that was being freed: a crash, seen in the bar when a screen went off. `SharedDisplay` is the lock they all take, and upstream's sections are as they were. `set_data` takes it once (upstream `1a1ceac`, not published) and drops the old data after it. The test is `apps/lume-mirror/tests/shared_connection.rs`.

### 7. `third_party/accesskit_unix`
- **Who asks (`src/context.rs`):** `wash2/accesskit` 6c20249 as it is, but for the property it follows: it knew `ScreenReaderEnabled` alone, which `at-spi2-core` 2.62 does not have, so that no window was ever described. It follows the name `org.lumeos.ReadsWindows` too, and not `IsEnabled`, a setting that stays on. An error of the bus no longer panics the thread.
- **The search in a window (`src/atspi/interfaces/collection.rs`):** `Collection.GetMatches` by states and roles, on windows only.

---

## Upstreaming Policy

LumeOS aims to keep `third_party/` patches small, well-isolated, and easy to rebase onto future upstream COSMIC and `iced` releases. Generic bug fixes and non-opinionated improvements (such as `libheif` AVIF decoding, Wayland clipboard persistence, paused-player redraw fixes, and `visible_bounds` fixes) are candidates for upstream PRs to their respective repositories.
