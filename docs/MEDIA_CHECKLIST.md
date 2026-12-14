# LumeOS Media & Showcase Checklist

Use this checklist before flipping the repository public or publishing a release announcement on GitHub, r/unixporn, r/hyprland, r/rust, or Hacker News.

All showcase media should live under `docs/assets/` and be uncommented in the **Showcase** section of [`README.md`](../README.md) once captured and verified.

---

## 1. Required Assets

| File | Format | Recommended Resolution | Aspect / Size Target | What to Capture |
| :--- | :--- | :--- | :--- | :--- |
| `docs/assets/hero.gif` *(or `.webp` / GitHub-hosted `.mp4`)* | Animated GIF / WebP | `1920×1080` (scaled to `1280×720` @ 24–30 fps for GIF size) | 16:9 · **12–15 s** · `< 10 MB` | Short, smooth desktop tour: Dock hover magnification → Genie minimize/restore → `Super + Space` Launcher → `Super + Tab` Overview → Light ↔ Dark toggle. |
| `docs/assets/desktop-dark.png` | PNG | `2560×1440` or `1920×1080` | 16:9 | Clean **Dark Mode** desktop showing top bar, magnifying Dock, Control Center open, and 2 tiled native apps (`lume-term` + `lume-files` or `lume-edit`). |
| `docs/assets/desktop-light.png` | PNG | `2560×1440` or `1920×1080` | 16:9 | Matching **Light Mode** desktop with the **exact same layout & wallpaper variant** so Dark/Light side-by-side comparison looks cohesive. |
| `docs/assets/apps-suite.png` | PNG | `2560×1440` or `1920×1080` | 16:9 | Clean tiled showcase of the native Rust app suite (`lume-files`, `lume-term`, `lume-edit`, `lume-viewer`, `lume-calc`) highlighting glass sidebars and crisp typography. |
| `docs/assets/settings-and-cc.png` | PNG | `2560×1440` or `1920×1080` | 16:9 | `lume-settings` (Appearance or Multitasking/Dock page) alongside the expanded Control Center & Notification Center. |
| `docs/assets/launcher-overview.png` | PNG | `2560×1440` or `1920×1080` | 16:9 | `lume-launcher-ui` (Spotlight search with app/file/calc results) or `Super + Tab` Overview with 3–4 clean windows. |
| `docs/assets/typography-closeup.png` *(optional)* | PNG | `1280×720` (2× crop) | 16:9 | Tight comparison crop showing crisp CoreText-inspired `cryoglyph` rendering on both Light and Dark surfaces at fractional scale (`1.25×` or `1.5×`). |

---

## 2. Visual Composition Tips

- **Consistent Dark/Light Pairing:** Capture `desktop-dark.png` and `desktop-light.png` back-to-back using `toggle-theme` without moving windows.
- **Neutral, High-Contrast Wallpaper:** Pick an open-licensed / attribution-free scenic or abstract wallpaper with clean tones that makes translucent blur and top-bar legibility stand out in both modes.
- **Fractional Scale Consistency:** Capture every screenshot at the same display scale (e.g., `1.25×` or `1.5×`) with crisp PNG compression (`oxipng -o 4` or `pngquant` only if lossless stays too large).
- **Clean Demo Content in Apps:**
  - `lume-term`: run `lume-doctor` or a clean `fastfetch` / `cargo check` output in a generic `~/Projects/lumeos` directory.
  - `lume-files`: browse a tidy sample folder (`Documents`, `Pictures`, `Projects`) with generic filenames.
  - `lume-edit`: display a clean Rust source file from LumeOS itself (e.g. `shader.wgsl` or `palette.rs`).
  - `lume-viewer`: display an open-licensed landscape photograph.
  - `lume-calc`: show a neat unit/scientific expression (`2560 / 1.5` or `120 km/h to m/s`).

---

## 3. Privacy & Sanitization Checklist (MANDATORY Before Committing)

Verify **every single frame** (including GIF frames and launcher suggestions!) before committing media to `docs/assets/`:

- [ ] **Clean workspace & generic user/host:** Terminal prompt shows a generic user/host (e.g., `user@lumeos`) — no real full name, personal machine hostname, or home path with personal folders.
- [ ] **Do Not Disturb enabled:** Turn on DND before recording so zero personal emails, chat pings, or calendar reminders pop up mid-capture.
- [ ] **No personal notifications in Notification Center:** Clear notification history completely before opening Notification Center.
- [ ] **No private network or IP details:** Hide personal SSIDs, Tailscale/VPN IPs, MAC addresses, or internal domain names in Control Center, Wi-Fi lists, and terminal output.
- [ ] **No personal Bluetooth device names:** Ensure paired device names shown in Control Center/Settings do not reveal personal names or phone models if undesired.
- [ ] **No private tabs, bookmarks, or files:** Close personal browsers, messaging apps, work repos, and private notes; check recent files in `lume-files` and `lume-launcher-ui` before capturing.
- [ ] **Clean metadata:** Strip EXIF / XMP / ICC / software tags from PNGs before committing:
  ```bash
  exiftool -all= docs/assets/*.png
  ```

---

## 4. Enabling Media in `README.md`

Once the files above are placed in `docs/assets/` and pass the privacy checklist:

1. Remove the HTML comment markers around the `hero.gif` and Dark/Light comparison table in [`README.md`](../README.md).
2. Remove the temporary placeholder callout below it.
3. Preview `README.md` in both GitHub Light and GitHub Dark mode to verify contrast and layout.
