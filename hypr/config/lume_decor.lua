-- lume-decor: optional Hyprland decoration plugin (physical-pixel borders,
-- groupbar app icons, and group menu button).
-- Build: plugins/lume-decor/build.sh -> ~/.local/lib/hyprland/liblume-decor.so
-- Enable by adding `require("config.lume_decor")` to hyprland.lua.

local SO = os.getenv("HOME") .. "/.local/lib/hyprland/liblume-decor.so"

local f = io.open(SO, "r")
if not f then return end
f:close()

hl.plugin.load(SO)

if not (hl.plugin.lume_decor and hl.plugin.lume_decor.menu_anchor) then return end

hl.config({
    plugin = {
        lume_decor = {
            border_physical = true,
            icons = true,
            icon_size = 16,
            icon_padding = 9,
            icon_inactive_opacity = 0.75,
            icon_overrides = "",
            menu_shortcut = "lume:group-menu",
        },
    },
})
