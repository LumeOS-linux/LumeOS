# Configuration Guide

LumeOS keeps user configuration transparent, atomic, and cleanly separated between two places:

1. **`~/.config/lumeos/settings.json`** — Shared JSON state managed by **Lume Settings** (`lume-settings`) and live-watched by `lume-bar` and theme helpers.
2. **`hypr/lume.lua`** (and `hypr/config/*.lua`) — Modular Lua configuration loaded by Hyprland.

---

## 1. `~/.config/lumeos/settings.json`

Every writer in LumeOS reads `settings.json` before writing, preserves unknown keys, and writes via an atomic temp-file rename (`lume-settings-core::store`). Changes made in **Settings** or by hand take effect live.

### Key Reference

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `accent` | `string` (hex) | `"#0A84FF"` | System accent color synchronized across `libcosmic`, GTK3/4, Qt6/Kvantum, and Hyprland |
| `shell_opacity` | `number` (`0.5`–`1.0`) | `1.0` | Base surface opacity for shell panels and popovers |
| `blur_enabled` | `boolean` | `true` | Enable compositor backdrop blur on shell glass surfaces |
| `blur_windows` | `boolean` | `false` | Extend translucent backdrop blur to supported application windows |
| `blur_intensity` | `integer` (`1`–`10`) | `5` | Blur strength level |
| `popup_transparency` | `number` (`0.2`–`1.0`) | `0.335` (written by `lume-bar` when missing, once `lume-comp` answers `popup_tones`) | Opacity of the popups' cards (Control Center, popovers, notifications, OSDs, menus), of the top bar in the `glass` style and of the desktop's widgets on the popups' glass material; Settings shows it as a transparency. Each one turns light or dark with the tone `lume-comp` measures behind it (`popup_tone`). Without the key, or under a `lume-comp` without the material (it refuses `popup_tones`) or another compositor, the material is off and they look as before |
| `popup_blur_strength` | `integer` (`1`–`10`) | `3` | Blur strength behind the popups' glass (read by `lume-comp`) |
| `shell_animations` | `boolean` | `true` | Toggle bar, Control Center, launcher, and popover motion transitions |
| `theme_toggle_cmd` | `string[]` | `["toggle-theme"]` | Command executed when toggling Light/Dark mode from Control Center |
| `dock_enabled` | `boolean` | `true` | Show or hide the bottom Dock |
| `dock_autohide` | `boolean` | `true` | Auto-hide the Dock when obstructed or unused |
| `dock_autohide_tiled_only` | `boolean` | `false` | Restrict Dock auto-hide to workspaces with tiled windows |
| `dock_autohide_tiled_rule` | `string` | `"at_least_1"` | Rule for tiled-only auto-hide (`"at_least_1"`, `"at_least_2"`, etc.) |
| `dock_click_minimize` | `boolean` | `true` | Clicking an active app's Dock icon minimizes it |
| `dock_icon_size` | `number` (`36`–`64`) | `48` | Base Dock icon size in logical pixels |
| `dock_magnify` | `boolean` | `true` | Enable parabolic hover magnification on Dock icons |
| `dock_magnify_scale` | `number` (`0.1`–`1.0`) | `0.7` | Magnification intensity factor |
| `gapsIn` | `integer` | `5` | Inner window gap (`general:gaps_in`) |
| `gapsOut` | `integer` | `10` | Outer screen gap (`general:gaps_out`) |
| `rounding` | `integer` | `12` | Window corner radius (`decoration:rounding`) |
| `opacity_exceptions` | `array` | `[]` | Window classes with an opacity of their own (`class`, `active`, `inactive`). In `lume-comp`, how opaque the sidebars of `org.lumeos.Files` and `org.lumeos.Settings` and the toolbar of `org.lumeos.Monitor` are over the compositor blur (needs `blur_enabled`) |
| `idle_lock` | `integer` (minutes) | `5` | Inactivity timeout before locking the session (`0` disables) |
| `idle_dpms` | `integer` (minutes) | `6` | Inactivity timeout before turning displays off (`0` disables) |
| `idle_suspend_battery` | `integer` (minutes) | `15` | Auto-suspend timeout on battery (`0` disables) |
| `idle_suspend_ac` | `integer` (minutes) | `0` | Auto-suspend timeout on AC power (`0` disables) |
| `wallpaper_folder` | `string` | `""` | Custom directory scanned by **Settings → Wallpapers** |
| `cc_tile_order` | `string[]` | *(built-in)* | Ordering of Control Center quick-setting cards |
| `cc_hidden_tiles` | `string[]` | `[]` | Control Center cards hidden by the user |
| `cc_tile_pos` / `cc_tile_spans` | `object` | `{}` | Custom grid placement and column/row spans for Control Center tiles |

### The Bluetooth helper

`phone_bt_cmd` and `tablet_bt_cmd` (`string[]`, a program and its first arguments) name the program that moves headphones between the phone, the tablet and this PC. LumeOS does not ship one; without it the phone's Bluetooth list is not shown and the Buds cannot be brought over.

It is run with these arguments after its own, and its answer is the last line it writes to standard output, a JSON object:

| Arguments | Run for | Fields read when `ok` is `true` | Time limit |
| :--- | :--- | :--- | :--- |
| `list` | the phone's Bluetooth list | `devices`: `mac`, `name`, `kind`, `with`, `withName`, `battery`, `charging`, `batteryAt`, `pcPaired`, `connected` | 60 s |
| `pc <mac>` / `phone <mac>` | Move to PC / Move to Phone | none | 110 s |
| `onde` | where the Buds are | `with`, `battery` | 45 s |
| `para pc` | Bring Here | none | 110 s |

When something fails, `ok` is `false`. For `para pc`, an optional `code` says why, and the Buds' card shows it in words:

| `code` | Meaning |
| :--- | :--- |
| `buds_off` | The Buds are off |
| `out_of_reach` | The Buds are out of reach |
| `holder_silent` | The device they are on did not answer |

Any other `code`, or none, shows only that the swap failed. For `para pc`, `error` is free text that goes to the log and is never shown.

```json
{"ok": false, "code": "out_of_reach", "error": "page timeout"}
```

### Minimal Example

```json
{
  "accent": "#0A84FF",
  "blur_enabled": true,
  "blur_intensity": 5,
  "shell_animations": true,
  "dock_enabled": true,
  "dock_autohide": true,
  "dock_icon_size": 48,
  "dock_magnify": true,
  "gapsIn": 5,
  "gapsOut": 10,
  "rounding": 12,
  "idle_lock": 5,
  "idle_dpms": 6,
  "idle_suspend_battery": 15,
  "idle_suspend_ac": 0
}
```

---

## 2. Hyprland Lua Integration (`hypr/lume.lua`)

LumeOS structures its Hyprland configuration as modular Lua files under `hypr/config/`:

| Module | Responsibility |
| :--- | :--- |
| `hypr/lume.lua` | Top-level entry point loading LumeOS defaults, monitors, and user overrides |
| `hypr/config/defaults.lua` | Default terminal, file manager, calculator, and launch prefixes |
| `hypr/config/environment.lua` | Wayland, Qt6, GTK, cursor, and XDG portal environment variables |
| `hypr/config/autostart.lua` | Launches `lume-bar`, `lume-launcherd`, wallpaper daemon, and idle/polkit agents |
| `hypr/config/decorations.lua` | Borders, rounding, shadows, and blur presets |
| `hypr/config/animations.lua` | Window curves, float/maximize transitions, and Genie minimize hooks |
| `hypr/config/focus.lua` | Directional focus-and-raise and floating window movement helpers |
| `hypr/config/keybinds.lua` | Default keyboard and mouse bindings |
| `hypr/config/windowrules.lua` | Floating dialogs, portal windows, PIP rules, and layer-shell blur rules |
| `hypr/config/input.lua` | Keyboard layout, repeat rate, and touchpad settings |
| `hypr/config/monitors.lua` | Monitor layout (also editable visually via **Settings → Displays**) |
| `hypr/config/lume_winanim.lua` / `lume_decor.lua` / `hyprbars.lua` | Optional C++ plugin configuration |

To add personal overrides without creating merge conflicts on updates, place them in `~/.config/hypr/user.lua` (loaded at the end of `hypr/lume.lua` when present).

---

## 3. Default Keybinds

`Super` is the primary modifier (`mainMod`). Most bindings can also be inspected and customized in **Settings → Keyboard Shortcuts**.

### Shell & System

| Shortcut | Action |
| :--- | :--- |
| `Super + Space` | Toggle Lume Launcher (`lume-launcher-ui`) |
| `Super + Tab` | Toggle Workspace & Window Overview |
| `Alt + Tab` / `Alt + Shift + Tab` | Cycle open windows (hold `Alt`, release to commit) |
| `Super + Shift + M` | Switcher for minimized windows on the current workspace |
| `Super + B` | Display Mode picker (Laptop / Duplicate / Extend / External) |
| `Super + X` | Power Menu (Lock, Suspend, Hibernate, Restart, Shut Down) |
| `Super + .` | Emoji Picker |
| `Ctrl + Shift + Esc` | Toggle Process / System Monitor (`lume-monitor`) |
| `Super + Alt + F` | Toggle live FPS overlay |
| `Super + W` | Toggle opaque window decorations |

### Applications

| Shortcut | Action |
| :--- | :--- |
| `Super + Return` | Open Terminal (`lume-term`) |
| `Super + E` | Open Files (`lume-files`) |
| `Super + C` | Open Calculator (`lume-calc`) |

### Window Management

| Shortcut | Action |
| :--- | :--- |
| `Super + Q` | Close active window |
| `Super + Esc` | Force-kill clicked window (`hyprctl kill`) |
| `Super + M` | Minimize window (Genie animation into Dock when `lume-winanim` is loaded) |
| `Super + T` or `Super + Alt + Space` | Toggle floating / tiled |
| `Super + R` (lume-comp) · `Super + D` (this Hyprland preset) | Toggle maximize |
| `Super + F` | Toggle fullscreen |
| `Super + Y` | Pin floating window across all workspaces |
| `Super + V` | Toggle split orientation |
| `Super + U` / `Super + Shift + U` | Toggle window group (tabs) / move window out of group |
| `Super + Alt + J` / `Super + Alt + L` | Previous / next tab in window group |
| `Super + H` | Open native keyboard hint navigation (`lume-hints`) |
| `Super + Shift + H` | Open native keyboard grid navigation (`lume-hints`) |
| `Super + Left-Drag` / `Super + Right-Drag` | Move / resize window with mouse |

### Directional Focus, Movement & Workspaces

LumeOS maps directional focus to the right-hand home cluster (`I`/`J`/`K`/`L` — inverted-T ergonomic layout) so arrow keys stay free for applications:

| Shortcut | Action |
| :--- | :--- |
| `Super + I / J / K / L` | Focus Up / Left / Down / Right (and raise floating windows) |
| `Super + Shift + I / J / K / L` (or arrows) | Move window Up / Left / Down / Right, past the edge to the monitor there |
| `Super + -` / `Super + +` (lume-comp) · `Super + O` / `Super + P` (this Hyprland preset) | Shrink / grow window height (`Shift` for width). In lume-comp: the `-`/`_` and `=`/`+` keys or keypad `-` / `+`; hold to repeat |
| `Super + Ctrl + I / J / K / L` | Swap current workspace with adjacent monitor |
| `Super + Up` / `Super + Down` | Move current workspace to previous / next monitor |
| `Super + Ctrl + Left` / `Right` (lume-comp; also `Up` / `Down` with a vertical workspace layout) | Previous / next workspace; with wraparound on, the arrows along the layout go from the last to the first and back |
| `Super + Ctrl + Shift + Left` / `Right` | Move active window to neighbor workspace |

### Media & Hardware Keys

- `XF86AudioRaiseVolume` / `XF86AudioLowerVolume` / `XF86AudioMute` / `XF86AudioMicMute` — PipeWire (`wpctl`) volume & mic controls.
- `XF86AudioPlay` / `XF86AudioPause` / `XF86AudioNext` / `XF86AudioPrev` — MPRIS media transport (`playerctl`).

---

## 4. Theme Switching (`toggle-theme`)

Switch between Light and Dark mode at any time from the Control Center or a terminal:

```bash
toggle-theme            # toggle between light and dark
toggle-theme dark       # switch explicitly to dark mode
toggle-theme light      # switch explicitly to light mode
```

Running `toggle-theme` updates in one atomic pass:
1. XDG Desktop Portal `color-scheme` (`gsettings` / portal preference) — instantly switches all `libcosmic` / `lume-*` apps and GTK4/`libadwaita` apps.
2. `lume-cosmic-theme` — regenerates COSMIC theme files with the active accent hex.
3. GTK3 (`settings.ini`), Qt6 (`qt6ct` + Kvantum `KvLibadwaita`), and `xsettingsd` for XWayland apps.
4. Hyprland border and decoration colors (`hypr/config/colors.lua`).

Changing your accent color in **Settings → Appearance** triggers `lume-accent-sync.path` (a systemd user path unit watching `~/.config/lumeos/settings.json`) to propagate the new accent across all toolkits automatically.

In a build with the `nevoa` look, `lume-accent-sync` writes GTK's and Qt's whole look, generated by `lume-cosmic-theme` from `crates/lume-tokens/tokens.toml`: `~/.config/gtk-4.0/accent.css`, the GTK theme `LumeOS` (`~/.local/share/themes/LumeOS`) and the Kvantum theme `LumeOS` (`~/.config/Kvantum/LumeOS`). What was there before is kept in `~/.local/state/lumeos/look-before`, and `lume-accent-sync --undo` puts it back, theme names included. In your own `~/.config/gtk-4.0/gtk.css` it only adds one last line that imports `accent.css`, and `--undo` only takes that line out. The undo lasts until the next change in Settings, which writes the look again while the build has it. When one of those files, or its folder, is a link to outside `~/.config` (a repository of dotfiles, say), nothing of the look is written, and `lume-accent-sync` says which link it is; `~/.local/share/lumeos` is LumeOS's own and may be linked to.

---

## 5. Enabling Optional Integrations

LumeOS detects optional tools at runtime and hides controls when a backend is not installed:

| Feature | Optional Backend | How to Enable |
| :--- | :--- | :--- |
| **External Monitor Brightness** | `ddcutil` + `i2c-dev` kernel module | Install `ddcutil`, load `i2c-dev`, and add your user to the `i2c` group. Brightness sliders appear automatically in Control Center. |
| **Bluetooth Earbuds Battery** | BlueZ experimental battery reporting | Enable `Experimental = true` in `/etc/bluetooth/main.conf` and restart `bluetooth.service`. |
| **Power Profiles** | `power-profiles-daemon` | Enable `power-profiles-daemon.service` to unlock Performance / Balanced / Power Saver toggles. |
| **Night Light (Blue-Light Filter)** | `hyprsunset` or `wlsunset` | Install `hyprsunset`; the Night Light tile in Control Center activates automatically. |
| **Screen Recording HUD** | `wf-recorder` or `gpu-screen-recorder` | Install either tool; the record mode unlocks inside the Screenshot/Capture HUD. |
| **VPN / Tailscale Indicator** | NetworkManager VPN plugins / `tailscale` | Appears automatically when a VPN profile or `tailscaled` is active. |
| **Wireless Screen Cast** | `gnome-network-displays` | Optional tool surfaced only when present in `$PATH`. |
| **Phone Mirroring** | `adb` | Install the Android platform tools and connect the phone with USB debugging; the one that goes by the name in Settings > Devices opens by itself. Otherwise the window lists those connected, and the one you pick is kept in `~/.local/state/lumeos/phone-mirror.json`; with it unplugged, **Use Another Phone** picks a different one. `lume-mirror --serial <serial>` opens one without asking. |
| **Voice Dictation Overlay** | Local Whisper / speech-to-text helper | Bound to `Super + ,` (`lume:voice-toggle`) when a configured speech backend is installed. |
