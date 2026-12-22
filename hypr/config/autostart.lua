-- LumeOS session autostart

hl.on("hyprland.start", function ()
    local home = os.getenv("HOME")
    hl.exec_cmd("dbus-update-activation-environment --systemd --all")
    -- Start graphical-session.target so portals and user units (lume-bar, lume-launcherd) activate.
    hl.exec_cmd("systemctl --user start hyprland-session.target")
    hl.exec_cmd("mkdir -p " .. home .. "/.cache/lumeos")
    hl.exec_cmd("hypridle")
    hl.exec_cmd("playerctld daemon")
    -- Reapply persisted wallpaper (hyprpaper 0.8+ is IPC-only).
    hl.exec_cmd(home .. "/.config/hypr/scripts/wallpaper.sh apply")
    -- Warm up scaled hyprlock widget cache in the background.
    hl.exec_cmd(home .. "/.config/hypr/scripts/hyprlock-gen.sh")
    -- Launch LumeOS desktop shell components (if not already started via systemd user units).
    hl.exec_cmd("sh -c 'pgrep -x lume-launcherd >/dev/null || $HOME/.local/bin/lume-launcherd serve >> $HOME/.cache/lumeos/launcherd.log 2>&1'")
    hl.exec_cmd("sh -c 'pgrep -x lume-launcher-ui >/dev/null || $HOME/.local/bin/lume-launcher-ui >> $HOME/.cache/lumeos/launcher-ui.log 2>&1'")
    -- Clipboard history watchers for LumeOS Clipboard Manager (Super+Shift+V).
    hl.exec_cmd([[wl-paste --type text --watch sh -c 'f=$(mktemp -p "$XDG_RUNTIME_DIR") || exec cliphist store; exec 3<>"$f"; rm -f "$f"; f=/proc/self/fd/3; cat >&3; timeout -k 1 3 lume-clip-store < $f || cliphist store < $f']])
    hl.exec_cmd("wl-paste --type image --watch cliphist store")
end)

-- Stop hyprland-session.target on logout so switching to another desktop session works cleanly.
hl.on("hyprland.shutdown", function ()
    hl.exec_cmd("systemd-run --user --collect --no-block systemctl --user stop hyprland-session.target")
end)
