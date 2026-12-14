# lume-viewer

Image viewer for lume on libcosmic, backed by the COSMIC Image Viewer libraries (`viewer-core`, `viewer-canvas`, `viewer-config` from `third_party/cosmic-viewer`, branch `lume-lib`): decoding (PNG, JPEG, WebP, animated GIF/WebP, SVG, AVIF, HEIF/HEIC, BMP, TIFF, QOI, JXL, ...), EXIF metadata, natural folder ordering, and canvas rendering.

## Shortcuts

- `Left` / `Right` or `PageUp` / `PageDown`: previous / next image
- `Home` / `End`: first / last image
- `Ctrl+=` / `Ctrl+-` (or `+` / `-`): zoom in / out
- `Ctrl+0` or `0`: best fit
- `1` / `2`: 100 % / 200 %
- `Ctrl+R` / `Ctrl+Shift+R`: rotate clockwise / counter-clockwise
- `F11` or `F`: toggle fullscreen (`Escape` leaves fullscreen)
- `Ctrl+C`: copy image
- `Delete`: move to trash
- `Alt+Return` or `F9`: properties pane
- `Ctrl+W` / `Ctrl+Q`: close window

## Desktop & D-Bus integration

Install the binary and integration files into your user directories (nothing is installed automatically, and installing the `.desktop` file does **not** change your default image viewer):

```sh
# Binary
install -Dm755 .out/lume-viewer ~/.local/bin/lume-viewer

# Desktop entry
install -Dm644 apps/lume-viewer/data/org.lumeos.Viewer.desktop \
    ~/.local/share/applications/org.lumeos.Viewer.desktop

# Session D-Bus activation service
install -Dm644 apps/lume-viewer/data/org.lumeos.Viewer.service \
    ~/.local/share/dbus-1/services/org.lumeos.Viewer.service
```

### Notes

- `org.lumeos.Viewer` enforces a single instance: launching `lume-viewer [PATH|URI]` while a window is already running forwards the argument to `org.lumeos.Viewer.Open(s path_or_uri)` (or raises the existing window when called without arguments) and exits with status 0.
- Installing the desktop entry only makes `lume Viewer` available in launchers and "Open With" menus; it does not change the default application for image MIME types.
