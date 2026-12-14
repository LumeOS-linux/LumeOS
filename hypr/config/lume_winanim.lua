-- lume-winanim: optional native GPU Genie minimize/restore plugin (16x16 mesh).
-- Build: plugins/lume-winanim/build.sh -> ~/.local/lib/hyprland/liblume-winanim.so
-- Skipped cleanly when the compiled plugin is not installed.

local SO = os.getenv("HOME") .. "/.local/lib/hyprland/liblume-winanim.so"

local f = io.open(SO, "r")
if not f then return end
f:close()

hl.plugin.load(SO)

-- On the first pass plugin load is async; Hyprland reloads once options register.
if hl.get_config("plugin.lume_winanim.enabled") == nil then return end

hl.config({
    plugin = {
        lume_winanim = {
            enabled = true,
            duration_ms = 260,
            curve = 0.90,
            grid = 16,
            dock_y_offset = 28.0,
            intercept_native_minimize = true,
        },
    },
})
