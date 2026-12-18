-- Session environment variables and cursor behavior

local HOME = os.getenv("HOME")

hl.env("TERMINAL", HOME .. "/.local/bin/lume-term")
hl.env("COSMIC_SCALE", "0.9")

hl.env("XCURSOR_SIZE", "24")
hl.env("XCURSOR_THEME", "Adwaita")

-- Qt6 integration via GTK3 platform theme + Kvantum style.
hl.env("QT_QPA_PLATFORMTHEME", "gtk3")
hl.env("QT_STYLE_OVERRIDE", "kvantum")

-- Default icon theme for LumeOS shell and launcher.
hl.env("QS_ICON_THEME", "lume-tahoe-dark")

hl.config({
    cursor = {
        enable_hyprcursor        = false,
        no_hardware_cursors      = false,
        no_warps                 = false,
        persistent_warps         = true,
        warp_on_change_workspace = 2,
        warp_on_toggle_special   = 2,
    },
})

-- Use GTK's built-in dead-key composition table when no external IME (fcitx5/ibus) is running.
-- Change this if you use fcitx5 or ibus.
hl.env("GTK_IM_MODULE", "simple")

-- Avoid exporting global GTK_USE_PORTAL=1 / GDK_DEBUG=portals into the session
-- (leaks into xdg-desktop-portal-gtk and can deadlock D-Bus on theme switches).

-- Snappier GTK3/GTK4 transitions without triggering prefers-reduced-motion.
hl.env("GTK_SLOWDOWN", "0.5")

-- Optional libadwaita frame-clock accelerator (build from themes/adw-speed/build.sh).
local adw_so = HOME .. "/.local/lib/adw-speed.so"
local f = io.open(adw_so, "r")
if f then
    f:close()
    hl.env("LD_PRELOAD", adw_so)
    hl.env("ADW_SPEED", "2")
end

-- FreeType stem darkening for crisp font rendering in light and dark modes.
hl.env("FREETYPE_PROPERTIES", "cff:no-stem-darkening=0 autofitter:no-stem-darkening=0 truetype:interpreter-version=40")
