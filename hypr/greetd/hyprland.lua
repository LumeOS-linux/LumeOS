-- Minimal Hyprland configuration for the greetd login screen.
-- Runs as the `greeter` user; when Quickshell exits, Hyprland exits and greetd
-- launches the selected user session.
--
-- Installed to /usr/share/lume-greeter/ by install.sh.

local D = os.getenv("LUME_GREETER_DIR") or "/usr/share/lume-greeter"

-- Optional copy of monitors.lua placed by install.sh.
pcall(dofile, D .. "/monitors.lua")

hl.config({
    input = {
        kb_layout = "us",
        accel_profile = "flat",
        touchpad = { natural_scroll = true },
    },
    general = { border_size = 0, gaps_in = 0, gaps_out = 0 },
    decoration = { rounding = 0, shadow = { enabled = false }, blur = { enabled = false } },
    animations = { enabled = false },
    misc = {
        disable_hyprland_logo = true,
        disable_splash_rendering = true,
        force_default_wallpaper = 0,
        background_color = 0xFF000000,
        disable_watchdog_warning = true,
    },
    render = { cm_auto_hdr = 0 },
    ecosystem = { no_update_news = true, no_donation_nag = true },
})

hl.env("XCURSOR_THEME", "Adwaita")
hl.env("XCURSOR_SIZE", "24")

hl.on("hyprland.start", function ()
    hl.exec_cmd("sh -c 'qs -p " .. D .. [[/qs > "$XDG_STATE_HOME/qs.log" 2>&1; ]]
        .. [[hyprctl dispatch "hl.dsp.exit()" || kill "$(head -1 "$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/hyprland.lock")"']])
end)
