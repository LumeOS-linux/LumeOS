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

-- Read Dock split-edge barrier preferences from ~/.config/lumeos/settings.json
-- so a `hyprctl reload` or theme switch never resets the bottom-edge cursor barrier.
local function read_edge_barrier()
    local home = os.getenv("HOME") or ""
    local sf = io.open(home .. "/.config/lumeos/settings.json", "r")
    local raw = sf and sf:read("*a") or ""
    if sf then sf:close() end

    local function json_bool(key, default)
        local v = raw:match('"' .. key .. '"%s*:%s*(%a+)')
        if v == "true" then return true end
        if v == "false" then return false end
        return default
    end
    local function json_num(key, default)
        local v = raw:match('"' .. key .. '"%s*:%s*([%-%d%.]+)')
        return tonumber(v) or default
    end
    local function json_str(key, default)
        return raw:match('"' .. key .. '"%s*:%s*"([^"]*)"') or default
    end

    local dock_enabled = json_bool("dock_enabled", true)
    local split_edge = json_bool("dock_split_edge", true)
    local mode_str = json_str("dock_edge_barrier", "soft")
    local mode = (mode_str == "off" and 0) or (mode_str == "firm" and 2) or 1
    local a = json_num("dock_edge_handle_a", 30.0)
    local b = json_num("dock_edge_handle_b", 70.0)
    if a > b then a, b = b, a end
    local inside = json_bool("dock_edge_dock_inside", true)
    local outputs = json_str("dock_edge_barrier_outputs", "")
    return {
        enabled = dock_enabled and split_edge and mode > 0,
        a = a,
        b = b,
        inside = inside,
        mode = mode,
        outputs = outputs,
    }
end

local eb = read_edge_barrier()

hl.config({
    plugin = {
        lume_winanim = {
            enabled = true,
            duration_ms = 260,
            curve = 0.90,
            grid = 16,
            dock_y_offset = 28.0,
            intercept_native_minimize = true,
            edge_barrier_enabled = eb.enabled,
            edge_barrier_a = eb.a,
            edge_barrier_b = eb.b,
            edge_barrier_inside = eb.inside,
            edge_barrier_mode = eb.mode,
            edge_barrier_outputs = eb.outputs,
        },
    },
})
