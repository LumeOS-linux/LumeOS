# lume-files

File manager for lume on libcosmic, backed by `cosmic-files`.

## Desktop & D-Bus integration

Install the binary and integration files into your user directories:

```sh
# Binary
install -Dm755 .out/lume-files ~/.local/bin/lume-files

# Desktop entry
install -Dm644 apps/lume-files/data/org.lumeos.Files.desktop \
    ~/.local/share/applications/org.lumeos.Files.desktop

# Session D-Bus activation services
install -Dm644 apps/lume-files/data/org.lumeos.Files.service \
    ~/.local/share/dbus-1/services/org.lumeos.Files.service
install -Dm644 apps/lume-files/data/org.freedesktop.FileManager1.service \
    ~/.local/share/dbus-1/services/org.freedesktop.FileManager1.service

# XDG Desktop Portal FileChooser backend (lume-files --portal)
install -Dm644 apps/lume-files/data/lume-files.portal \
    ~/.local/share/xdg-desktop-portal/portals/lume-files.portal
ln -sfn ~/.config/xdg-desktop-portal/hyprland-portals.conf \
    ~/.local/share/xdg-desktop-portal/portals/hyprland-portals.conf
ln -sfn ~/.config/xdg-desktop-portal/portals.conf \
    ~/.local/share/xdg-desktop-portal/portals/portals.conf
install -Dm644 apps/lume-files/data/org.freedesktop.impl.portal.desktop.lume-files.service \
    ~/.local/share/dbus-1/services/org.freedesktop.impl.portal.desktop.lume-files.service
install -Dm644 apps/lume-files/data/xdg-desktop-portal-lume-files.service \
    ~/.config/systemd/user/xdg-desktop-portal-lume-files.service
```

To make `lume-files` the default handler for folders:

```sh
xdg-mime default org.lumeos.Files.desktop inode/directory
```

### Routing the FileChooser to lume-files

Both `hyprland-portals.conf` and `portals.conf` need
`org.freedesktop.impl.portal.FileChooser=lume-files` under `[preferred]`.
`xdg-desktop-portal` gets a drop-in
(`~/.config/systemd/user/xdg-desktop-portal.service.d/lume-files-portal.conf`):

```ini
[Service]
Environment=XDG_DESKTOP_PORTAL_DIR=%h/.local/share/xdg-desktop-portal/portals
Environment=XDG_CURRENT_DESKTOP=Hyprland
```

With `XDG_DESKTOP_PORTAL_DIR` set, the portal reads `*.conf` **only from that
directory**. That is why both configs are symlinked into it. If the portal
starts before Hyprland exports `XDG_CURRENT_DESKTOP` (for example, when an
RDP/weston session wakes it at boot), it looks for `portals.conf`. When that
file is missing, the FileChooser falls back to GTK ("last-resort fallback" in
`journalctl --user -u xdg-desktop-portal`).

Firefox outside flatpak ignores the portal unless you set
`user_pref("widget.use-xdg-desktop-portal.file-picker", 1);` in `user.js`.
Without it, Firefox opens the GTK dialog directly.

### Notes

- `org.lumeos.Files` enforces a single instance: launching `lume-files [PATH...]`
  while a window is already running forwards the paths to `org.lumeos.Files.Open`
  and exits with status 0.
- `org.freedesktop.FileManager1` (`ShowFolders`, `ShowItems`, `ShowItemProperties`)
  is claimed only if no other file manager currently owns it (Nautilus is not
  replaced). Installing `org.freedesktop.FileManager1.service` lets D-Bus
  activate `lume-files` on "Show in Folder" requests when nothing owns the name.
- `Ctrl+Shift+P` sends the selected regular files to the phone through
  lume-bar's socket (the line `lume-bar msg phone send` writes).
