-- LumeOS compositor animation curves, leaves, and helpers

-- Bezier curves
hl.curve("easeOutQuint",   { type = "bezier", points = { {0.23, 1},    {0.32, 1}    } })
hl.curve("easeInOutCubic", { type = "bezier", points = { {0.65, 0.05}, {0.36, 1}    } })
hl.curve("linear",         { type = "bezier", points = { {0, 0},       {1, 1}       } })
hl.curve("almostLinear",   { type = "bezier", points = { {0.5, 0.5},   {0.75, 1}    } })
hl.curve("quick",          { type = "bezier", points = { {0.15, 0},    {0.1, 1}     } })
hl.curve("emphasized",     { type = "bezier", points = { {0.05, 0.7},  {0.1, 1}     } })
hl.curve("emphasizedAccel",{ type = "bezier", points = { {0.3, 0},     {0.8, 0.15}  } })
hl.curve("overshoot",      { type = "bezier", points = { {0.5, 0.9},   {0.1, 1.16}  } })
hl.curve("fluidOut",       { type = "bezier", points = { {0.33, 1},    {0.68, 1}    } })
hl.curve("fluidAccel",     { type = "bezier", points = { {0.3, 0},     {1, 1}       } })
hl.curve("standard",       { type = "bezier", points = { {0.2, 0},     {0, 1}       } })
hl.curve("smoothMove",     { type = "bezier", points = { {0.4, 0},     {0.2, 1}     } })
hl.curve("lumeDissolve",   { type = "bezier", points = { {0.22, 1},    {0.36, 1}    } })

-- Springs
hl.curve("bounce",         { type = "spring", mass = 1, stiffness = 1008,    dampening = 44        })
hl.curve("settle",         { type = "spring", mass = 1, stiffness = 3330,    dampening = 115.4     })
hl.curve("gentle",         { type = "spring", mass = 1, stiffness = 1143,    dampening = 57        })
hl.curve("brisk",          { type = "spring", mass = 1, stiffness = 5644,    dampening = 127       })
hl.curve("fluid",          { type = "spring", mass = 1, stiffness = 996,     dampening = 53.4      })
hl.curve("easy",           { type = "spring", mass = 1, stiffness = 71.2633, dampening = 15.8273644})
hl.curve("rubber",         { type = "spring", mass = 1, stiffness = 70,      dampening = 10        })
hl.curve("snappy",         { type = "spring", mass = 1, stiffness = 6000,    dampening = 160       })
hl.curve("elasticMax",     { type = "spring", mass = 1, stiffness = 576,     dampening = 32.0      })

-- Global baseline
hl.animation({ leaf = "global",        enabled = true,  speed = 1.0, bezier = "fluidOut" })

-- Wayland layer popups: disable slide/scale, use native GPU cross-dissolve.
hl.animation({ leaf = "layers",        enabled = false })
hl.animation({ leaf = "layersIn",      enabled = false })
hl.animation({ leaf = "layersOut",     enabled = false })
hl.animation({ leaf = "fadeLayers",    enabled = true,  speed = 2.0, bezier = "lumeDissolve" })
hl.animation({ leaf = "fadeLayersIn",  enabled = true,  speed = 2.2, bezier = "lumeDissolve" })
hl.animation({ leaf = "fadeLayersOut", enabled = true,  speed = 1.6, bezier = "almostLinear" })

-- Window open / close
hl.animation({ leaf = "windows",       enabled = true,  speed = 1.0, bezier = "fluidOut",     style = "popin 98%" })
hl.animation({ leaf = "windowsIn",     enabled = true,  speed = 1.8, bezier = "easeOutQuint", style = "popin 94%" })
hl.animation({ leaf = "windowsOut",    enabled = true,  speed = 1.4, bezier = "fluidAccel",   style = "popin 96%" })

-- Window move / retile (globals shared with FloatToggle, MaximizeToggle, and SetReducedAnimations)
local WINDOWS_MOVE = { leaf = "windowsMove", enabled = true, speed = 1.8, bezier = "smoothMove" }
HyprAnimMove = WINDOWS_MOVE
hl.animation(WINDOWS_MOVE)

-- Float / tile toggle helper
local FLOAT_TOGGLE_MOVE = { leaf = "windowsMove", enabled = true, speed = 1.3, bezier = "standard" }
HyprAnimFloat = FLOAT_TOGGLE_MOVE
local floatToggleGen = 0
function FloatToggle()
    floatToggleGen = floatToggleGen + 1
    local gen = floatToggleGen
    hl.animation(HyprAnimFloat)
    hl.dispatch(hl.dsp.window.float({ action = "toggle" }))
    hl.timer(function()
        if gen ~= floatToggleGen then return end
        hl.animation(HyprAnimMove)
    end, { timeout = 190, type = "oneshot" })
end

-- Elastic spring maximize toggle (Super+D, titlebar '+' button, double-click)
local MAXIMIZE_TOGGLE_MOVE = { leaf = "windowsMove", enabled = true, speed = 1.0, spring = "elasticMax" }
HyprAnimMax = MAXIMIZE_TOGGLE_MOVE
local maxToggleGen = 0
function MaximizeToggle()
    maxToggleGen = maxToggleGen + 1
    local gen = maxToggleGen
    hl.animation(HyprAnimMax)
    hl.dispatch(hl.dsp.window.fullscreen({ mode = "maximized", action = "toggle" }))
    hl.timer(function()
        if gen ~= maxToggleGen then return end
        hl.animation(HyprAnimMove)
    end, { timeout = 340, type = "oneshot" })
end

-- Look up exact dock icon coordinates published by lume-bar for GPU Genie minimize.
local function lookup_dock_target(mon, class_name)
    if not mon or not class_name or class_name == "" then return nil, nil end
    local runtime = os.getenv("XDG_RUNTIME_DIR")
    if not runtime or runtime == "" then return nil, nil end
    local f = io.open(runtime .. "/lume-dock-targets.tsv", "r")
    if not f then return nil, nil end
    local want_mon = tostring(mon.name or "")
    local want_cls = string.lower(tostring(class_name))
    local gx, gy = nil, nil
    for line in f:lines() do
        local m, c, lx, ly = line:match("^([^\t]+)\t([^\t]+)\t([^\t]+)\t([^\t]+)$")
        if m == want_mon and c == want_cls then
            local x, y = tonumber(lx), tonumber(ly)
            if x and y then
                gx = (tonumber(mon.x) or 0) + x
                gy = (tonumber(mon.y) or 0) + y
                break
            end
        end
    end
    f:close()
    return gx, gy
end

-- Minimize via lume-winanim GPU Genie mesh (falls back to special:min<ws> when plugin is absent).
function MinimizeWindow(addr, dock_x, dock_y)
    local w = addr and hl.get_window(addr) or hl.get_active_window()
    if hl.plugin and hl.plugin.lume_winanim and hl.plugin.lume_winanim.minimize then
        if w and (not dock_x or not dock_y) then
            local gx, gy = lookup_dock_target(w.monitor, w.class)
            if gx and gy then
                dock_x, dock_y = gx, gy
            end
        end
        local sel = addr or (w and w.address and ("address:" .. tostring(w.address))) or nil
        if sel and dock_x and dock_y then
            hl.plugin.lume_winanim.minimize(sel, dock_x, dock_y)
        elseif sel then
            hl.plugin.lume_winanim.minimize(sel)
        else
            hl.plugin.lume_winanim.minimize()
        end
        return
    end
    if not w or not w.workspace or not w.workspace.id or w.workspace.id < 1 then return end
    local opts = { workspace = "special:min" .. tostring(w.workspace.id), follow = false }
    if addr then opts.window = addr end
    hl.dispatch(hl.dsp.window.move(opts))
end

-- Window opacity & focus transitions
hl.animation({ leaf = "fadeIn",              enabled = true,  speed = 1.4, bezier = "almostLinear" })
hl.animation({ leaf = "fadeOut",             enabled = true,  speed = 1.4, bezier = "almostLinear" })
hl.animation({ leaf = "fadeSwitch",          enabled = false })
hl.animation({ leaf = "fadeShadow",          enabled = true,  speed = 2.8, bezier = "smoothMove"   })
hl.animation({ leaf = "border",              enabled = false })
hl.animation({ leaf = "borderangle",         enabled = false })

-- Workspaces & scratchpad
local WORKSPACES = { leaf = "workspaces", enabled = true, speed = 1.8, bezier = "easeOutQuint", style = "slidefade 20%" }
HyprAnimWorkspaces = WORKSPACES
hl.animation(WORKSPACES)

-- Temporarily suppress workspace slide during cross-workspace window switches (Alt+Tab).
local wsInstantGen = 0
function WithoutWorkspaceAnim(fn)
    wsInstantGen = wsInstantGen + 1
    local gen = wsInstantGen
    hl.animation({ leaf = "workspaces", enabled = false })
    pcall(fn)
    hl.timer(function()
        if gen ~= wsInstantGen then return end
        hl.animation(HyprAnimWorkspaces)
    end, { timeout = 60, type = "oneshot" })
end

hl.animation({ leaf = "specialWorkspaceIn",  enabled = true, speed = 1.0, bezier = "fluidOut",   style = "slidefadevert 4%" })
hl.animation({ leaf = "specialWorkspaceOut", enabled = true, speed = 0.7, bezier = "fluidAccel", style = "slidefadevert 4%" })

-- Reduced motion toggle invoked by LumeOS Settings via `hyprctl eval "SetReducedAnimations(<bool>)"`.
local REDUCED_MOVE     = { leaf = "windowsMove", enabled = false }
local REDUCED_FLOAT    = { leaf = "windowsMove", enabled = false }
local REDUCED_FADE_IN  = { leaf = "fadeIn",      enabled = false }
local REDUCED_FADE_OUT = { leaf = "fadeOut",     enabled = true, speed = 1.0, bezier = "almostLinear" }
local REDUCED_OFF = {
    "global", "windows", "windowsIn", "windowsOut",
    "fadeSwitch", "border", "borderangle", "workspaces",
    "specialWorkspaceIn", "specialWorkspaceOut",
    "layers", "layersIn", "layersOut",
}
local reduced = false

function SetReducedAnimations(on)
    hl.config({ animations = { enabled = true } })
    if on then
        for _, leaf in ipairs(REDUCED_OFF) do
            hl.animation({ leaf = leaf, enabled = false })
        end
        HyprAnimMove, HyprAnimFloat, HyprAnimMax = REDUCED_MOVE, REDUCED_FLOAT, REDUCED_MOVE
        HyprAnimWorkspaces = { leaf = "workspaces", enabled = false }
        if hl.get_config("plugin.lume_winanim.enabled") ~= nil then
            hl.config({ plugin = { lume_winanim = { enabled = false } } })
        end
        hl.animation(REDUCED_MOVE)
        hl.animation(REDUCED_FADE_IN)
        hl.animation(REDUCED_FADE_OUT)
        reduced = true
    elseif reduced then
        package.loaded["config.animations"] = nil
        require("config.animations")
        if hl.get_config("plugin.lume_winanim.enabled") ~= nil then
            hl.config({ plugin = { lume_winanim = { enabled = true } } })
        end
    end
end
