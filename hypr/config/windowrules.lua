-- Window and layer rules for LumeOS

-- Picture-in-Picture
hl.window_rule({
    match             = { title = "^([Pp]icture[-\\s]?[Ii]n[-\\s]?[Pp]icture)(.*)$" },
    float             = true,
    keep_aspect_ratio = true,
    move              = "73% 72%",
    size              = "25% 25%",
    pin               = true,
})

-- Gaming
local gamingApps = "^(steam_app.*|gamescope)$"
local gamingWorkspace = "name:gaming"

hl.window_rule({ match = { content = "game" }, workspace = gamingWorkspace })
hl.window_rule({ match = { class = gamingApps }, workspace = gamingWorkspace })
hl.window_rule({ match = { class = "^(steam)$", title = "^(Friends List)$" }, float = true })
hl.window_rule({
    match = {
        class = "^(steam)$",
        title = "^(Launching\\.{3})$",
    },
    float     = true,
    center    = true,
    workspace = gamingWorkspace,
})
hl.window_rule({
    match = {
        class         = gamingApps,
        title         = "^(.+)$",
        initial_title = "negative:^(.*\\\\home\\\\.*)$",
    },
    size             = "monitor_w monitor_h",
    fullscreen_state = 2,
    content          = "game",
})
hl.window_rule({
    match = {
        class         = "^(steam_app.*)$",
        initial_title = "^$",
    },
    float            = true,
    center           = true,
    fullscreen       = false,
    fullscreen_state = 0,
})

-- LumeOS native apps & common desktop utilities
hl.window_rule({ match = { class = "^(.*[Cc]alculator.*)$" },    float = true, size = "380 616" })
hl.window_rule({ match = { class = "^(org\\.lumeos\\.Calc)$" },  float = true })
hl.window_rule({ match = { class = "^(org\\.lumeos\\.Settings)$" }, float = true, size = "960 680" })
hl.window_rule({ match = { class = "^(virt-manager)$" },         no_shortcuts_inhibit = true })
hl.window_rule({ match = { class = "^(org\\.kde\\.keditfiletype)$" }, float = true })
hl.window_rule({ match = { class = "^(org\\.kde\\.ark)$" },      size = "(monitor_w*0.40) (monitor_h*0.40)" })

local floatApps = {
    { class = "^(kvantummanager|qt[56]ct|nwg-look)$" },
    { class = "^(org\\.pulseaudio\\.pavucontrol|blueman-manager|nm-applet|nm-connection-editor)$" },
    { title = "^(Winetricks.*|Protontricks.*)$" },
}
for _, m in ipairs(floatApps) do hl.window_rule({ match = m, float = true }) end

-- Float all new windows by default (Super+T toggles tiling per window) and center them.
hl.window_rule({ name = "float-by-default", match = { class = ".*" }, float = true })
hl.window_rule({ name = "center-floating", match = { float = true, pin = false }, center = true })

-- Common dialogs and portal pickers
local modalMatches = {
    { title = "^(Open|Authentication Required|Add Folder to Workspace|Choose Files|Save As|Confirm to replace files|File Operation Progress)$" },
    { initial_title = "^(Open File)$" },
    { class = "^([Xx]dg-desktop-portal-gtk)$" },
    { title = "^(File Upload|Choose wallpaper|Library)(.*)$" },
    { class = "^(.*dialog.*)$" },
    { title = "^(.*dialog.*)$" },
    { class = "^(hyprland-share-picker)$" },
}
for _, m in ipairs(modalMatches) do hl.window_rule({ match = m, float = true }) end

-- LumeOS Files portal file chooser
hl.window_rule({
    name  = "lume-files-chooser",
    match = { class = "^(org\\.lumeos\\.Files\\.Chooser)$" },
    float = true,
    size  = "1040 680",
})

-- Ignore unsolicited maximize requests from client apps
hl.window_rule({
    name           = "suppress-maximize-events",
    match          = { class = ".*" },
    suppress_event = "maximize",
})

-- Fix invisible XWayland drag popups
hl.window_rule({
    name  = "fix-xwayland-drags",
    match = {
        class      = "^$",
        title      = "^$",
        xwayland   = true,
        float      = true,
        fullscreen = false,
        pin        = false,
    },
    no_focus = true,
})

-- LumeOS shell layer blur rules (activated when master decoration.blur.enabled is true)
local shellBlurLayers = {
    "lume_bar",
    "lume_control_centre",
    "lume_notification_center",
    "lume_sound_popover",
    "lume_battery_popover",
    "lume_brightness_popover",
    "lume_launcher",
    "lume_launcher_rs",
    "lume_emoji",
    "lume_clipboard",
    "lume_procs_island",
    "lume_voice",
    "lume_notification_popup",
    "lume_media_island",
    "lume_wifi_island",
    "lume_bluetooth_island",
    "lume_uplink_island",
    "lume_powermenu",
    "lume_ws_preview",
    "lume_tailscale_menu",
    "lume_tailscale_tip",
    "lume_syncthing_menu",
    "lume_syncthing_tip",
    "lume_vpn_island",
    "lume_fan_island",
    "lume_aiusage_island",
    "lume_dock",
    "lume_switcher",
    "lume_phone_island",
    "lume_buds_island",
    "lume_resources_island",
    "lume_status_popover",
    "lume_projection_osd",
    "lume_power_osd",
    "lume_calendar",
    "lume_clipsync_island",
    "lume_ws_list",
    "lume_devices_island",
    "lume_tray_menu",
    "lume_window_menu",
    "lume_app_menu",
    "lume_system_menu",
    "lume_tray_flyout",
    "lume_tray_quit",
    "lume_plume",
    "lume_plume_visible",
}

function ShellBlurLayers()
    for _, ns in ipairs(shellBlurLayers) do
        hl.layer_rule({
            name         = "shell-blur-" .. ns,
            match        = { namespace = "^(" .. ns .. ")$" },
            blur         = true,
            ignore_alpha = 0.4,
            xray         = (ns == "lume_bar"),
            blur_popups  = true,
        })
    end
end
ShellBlurLayers()

-- Default: disable compositor blur behind regular windows (overridden by LumeOS Settings).
hl.window_rule({ name = "shell-only-blur", match = { class = ".*" }, no_blur = true })
hl.window_rule({ name = "lume-apps-no-blur", match = { class = "^(org\\.lumeos\\.Settings|org\\.lumeos\\.Term)$" }, no_blur = true })

-- Suppress compositor slide/fade animations on persistent and screenshot shell layers.
hl.layer_rule({
    match   = { namespace = "^(lume_screenshot|lume_shot_preview|lume_bar|lume_top_scrim|lume_island|lume_island_banner|lume_clip_toast|lume_volume_osd|lume_brightness_osd|lume_popup_scrim|lume_launcher_rs|lume_launcher_rs_scrim|lume_launcher_rs_warm|lume_dock|lume_corner_frame|lume_control_centre|lume_notification_center|lume_sound_popover|lume_battery_popover|lume_brightness_popover|lume_media_island|lume_wifi_island|lume_bluetooth_island|lume_uplink_island|lume_vpn_island|lume_fan_island|lume_resources_island|lume_clipsync_island|lume_ws_list|lume_devices_island|lume_tray_flyout|lume_tray_quit|lume_app_menu|lume_system_menu|lume_tray_menu|lume_window_menu)$" },
    no_anim = true,
})

-- Keep Dynamic Island and opaque OSD surfaces free of GPU blur.
hl.layer_rule({
    match = { namespace = "^(lume_island|lume_island_banner|lume_clip_toast|lume_volume_osd|lume_brightness_osd)$" },
    blur  = false,
})

-- Plume meeting copilot: excluded from screenshare/screenshots (paired with lume-invisishare
-- for true invisible exclusion without black rectangles) and instant show/hide without anim.
hl.layer_rule({
    name            = "lume-plume-stealth",
    match           = { namespace = "^(lume_plume)$" },
    no_screen_share = true,
    no_anim         = true,
})

-- Plume visible (dev/screenshot mode): same instant glass, captureable by grim/OBS.
hl.layer_rule({
    name    = "lume-plume-visible",
    match   = { namespace = "^(lume_plume_visible)$" },
    no_anim = true,
})

-- Fullscreen Launchpad grid overlay (low alpha threshold preserves translucent backdrop blur).
hl.layer_rule({
    name         = "lume-launchpad",
    match        = { namespace = "^(lume_launchpad)$" },
    blur         = true,
    ignore_alpha = 0.05,
    no_anim      = true,
})

-- Display identify badges and multi-monitor arrange wizard overlays.
hl.layer_rule({
    name         = "lume-display-identify",
    match        = { namespace = "^(lume_display_identify)$" },
    blur         = true,
    ignore_alpha = 0.1,
    no_anim      = true,
})

hl.layer_rule({
    name         = "lume-arrange-wizard",
    match        = { namespace = "^(lume_arrange_wizard)$" },
    blur         = true,
    ignore_alpha = 0.1,
    no_anim      = true,
})
