# LumeOS Themes

GTK (GTK3 / GTK4 / libadwaita) and Qt (Kvantum / qt6ct) styling for LumeOS, shared across Hyprland and Wayland sessions.

## Structure

| Path | Target | Purpose |
| --- | --- | --- |
| `gtk-4.0/` | `~/.config/gtk-4.0` | Custom libadwaita overrides (`gtk.css`), border generator (`gerar-bordas-libadwaita.py` + `bordas-libadwaita.css`), `accent.css`, `settings.ini` |
| `gtk-3.0/` | `~/.config/gtk-3.0` | `gtk.css` (imports `accent.css`), `accent.css`, `settings.ini` |
| `xsettingsd/` | `~/.config/xsettingsd` | `xsettingsd.conf` (theme, cursor, and Xft settings for XWayland) |
| `Kvantum/` | `~/.config/Kvantum` | `kvantum.kvconfig` and `KvLibadwaita` light/dark theme with synced accent color |
| `qt6ct/` | `~/.config/qt6ct` | `qt6ct.conf` |
| `environment.d/` | `~/.config/environment.d/*.conf` | Session environment variables (`cursor`, `font-rendering`, `gtk-animations`, `portal`, `qt-theme`) |
| `adw-speed/` | builds `~/.local/lib/adw-speed.so` | Optional `LD_PRELOAD` helper to accelerate libadwaita animations (`ADW_SPEED=2`) |
| `kvantum-lume/` | builds `~/.local/lib/qt6/plugins/styles/` | Optional Qt6 proxy style wrapping Kvantum with item-view/tooltip polish |

Theme switching (`toggle-theme`) and accent synchronization (`lume-accent-sync`) live in `../scripts/`, and their user systemd units live in `../systemd/`.

## Install

```sh
./install-themes.sh
```
