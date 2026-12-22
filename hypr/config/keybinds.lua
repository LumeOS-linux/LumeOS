-- LumeOS keybindings

local mainMod = "SUPER"
local HOME = os.getenv("HOME")
local BIN = HOME .. "/.local/bin/"

---------------------------
---- WINDOW MANAGEMENT ----
---------------------------

hl.bind(mainMod .. " + Escape",      hl.dsp.exec_cmd("hyprctl kill"))
hl.bind(mainMod .. " + Q",           hl.dsp.window.close())
hl.bind(mainMod .. " + ALT + Space", FloatToggle)
hl.bind(mainMod .. " + T",           FloatToggle)
hl.bind(mainMod .. " + Y",           Pinned.toggle, { description = "Pin window on every workspace" })
hl.bind(mainMod .. " + D",           MaximizeToggle)
hl.bind(mainMod .. " + F",           hl.dsp.window.fullscreen())
hl.bind(mainMod .. " + V",           hl.dsp.layout("togglesplit"))
hl.bind(mainMod .. " + M",           MinimizeWindow)

-- Window switcher (Alt+Tab / Alt+Shift+Tab) and minimized windows (Super+Shift+M)
hl.bind("ALT + Tab",                 hl.dsp.global("lume:switcher-next"), { description = "Window switcher (hold Alt, Tab steps)" })
hl.bind("ALT + SHIFT + Tab",         hl.dsp.global("lume:switcher-prev"), { description = "Window switcher, backwards" })
hl.bind("ALT + Alt_L",               hl.dsp.global("lume:switcher-commit"), { release = true, transparent = true, ignore_mods = true, non_consuming = true, description = "Window switcher: switch on Alt release" })
hl.bind("ALT + Alt_R",               hl.dsp.global("lume:switcher-commit"), { release = true, transparent = true, ignore_mods = true, non_consuming = true, description = "Window switcher: switch on Right Alt release" })
hl.bind(mainMod .. " + SHIFT + M",   hl.dsp.global("lume:switcher-minimized"), { description = "Minimized windows on this workspace" })
hl.bind(mainMod .. " + B",           hl.dsp.global("lume:display-mode"), { description = "Display mode (internal, mirror, extend, external)" })
hl.bind(mainMod .. " + X",           hl.dsp.global("lume:power-menu"), { description = "Power menu (suspend, hibernate, restart, shut down)" })
hl.bind(mainMod .. " + H",           FocusRaise.toggleHover, { description = "Toggle hover raises window" })

-- Window groups (tabs)
hl.bind(mainMod .. " + U",           hl.dsp.group.toggle(), { description = "Toggle window group (tabs)" })
hl.bind(mainMod .. " + SHIFT + U",   hl.dsp.window.move({ out_of_group = true }), { description = "Move window out of group" })
hl.bind(mainMod .. " + ALT + L",     hl.dsp.group.next(), { description = "Next tab in group" })
hl.bind(mainMod .. " + ALT + J",     hl.dsp.group.prev(), { description = "Previous tab in group" })
hl.bind(mainMod .. " + CONTROL + SHIFT + J", hl.dsp.window.move({ into_group = "l" }))
hl.bind(mainMod .. " + CONTROL + SHIFT + K", hl.dsp.window.move({ into_group = "d" }))
hl.bind(mainMod .. " + CONTROL + SHIFT + I", hl.dsp.window.move({ into_group = "u" }))
hl.bind(mainMod .. " + CONTROL + SHIFT + L", hl.dsp.window.move({ into_group = "r" }))

-- Directional focus and raise (IJKL inverted-T)
hl.bind(mainMod .. " + J",     FocusRaise.focus("left"),  { description = "Focus left and raise" })
hl.bind(mainMod .. " + K",     FocusRaise.focus("down"),  { description = "Focus down and raise" })
hl.bind(mainMod .. " + I",     FocusRaise.focus("up"),    { description = "Focus up and raise" })
hl.bind(mainMod .. " + L",     FocusRaise.focus("right"), { description = "Focus right and raise" })

-- Move workspace to adjacent monitor
hl.bind(mainMod .. " + CONTROL + J", hl.dsp.workspace.move({ monitor = "l" }))
hl.bind(mainMod .. " + CONTROL + K", hl.dsp.workspace.move({ monitor = "d" }))
hl.bind(mainMod .. " + CONTROL + I", hl.dsp.workspace.move({ monitor = "u" }))
hl.bind(mainMod .. " + CONTROL + L", hl.dsp.workspace.move({ monitor = "r" }))

-- Move active window (stepped for floating, swap for tiled)
hl.bind(mainMod .. " + SHIFT + Up",    FocusRaise.move("u"), { repeating = true, description = "Move window up" })
hl.bind(mainMod .. " + SHIFT + Down",  FocusRaise.move("d"), { repeating = true, description = "Move window down" })
hl.bind(mainMod .. " + SHIFT + J",     FocusRaise.move("l"), { repeating = true, description = "Move window left" })
hl.bind(mainMod .. " + SHIFT + K",     FocusRaise.move("d"), { repeating = true, description = "Move window down" })
hl.bind(mainMod .. " + SHIFT + I",     FocusRaise.move("u"), { repeating = true, description = "Move window up" })
hl.bind(mainMod .. " + SHIFT + L",     FocusRaise.move("r"), { repeating = true, description = "Move window right" })

local function neighbor(step, act)
    return function()
        local w = hl.get_active_workspace()
        local id = w and w.id + step
        if id and w.id >= 1 and id >= 1 and id <= IILITE.limit() then hl.dispatch(act(id)) end
    end
end
local function move_to(id) return hl.dsp.window.move({ workspace = id }) end
local function focus_on(id) return hl.dsp.focus({ workspace = id }) end
hl.bind(mainMod .. " + CONTROL + SHIFT + Right", neighbor(1, move_to))
hl.bind(mainMod .. " + CONTROL + SHIFT + Left",  neighbor(-1, move_to))

-- Resize active window (O/P vertical, +Shift horizontal)
local STEP = 20
hl.bind(mainMod .. " + O",           hl.dsp.window.resize({ x = 0, y = -STEP, relative = true }), { repeating = true })
hl.bind(mainMod .. " + P",           hl.dsp.window.resize({ x = 0, y =  STEP, relative = true }), { repeating = true })
hl.bind(mainMod .. " + SHIFT + O",   hl.dsp.window.resize({ x = -STEP, y = 0, relative = true }), { repeating = true })
hl.bind(mainMod .. " + SHIFT + P",   hl.dsp.window.resize({ x =  STEP, y = 0, relative = true }), { repeating = true })

-- Move & resize with mouse
hl.bind(mainMod .. " + mouse:272", hl.dsp.window.drag())
hl.bind(mainMod .. " + mouse:273", hl.dsp.window.resize())

------------------
---- LAUNCHER ----
------------------

hl.bind(mainMod .. " + Return",          hl.dsp.exec_cmd(TERMINAL))
hl.bind(mainMod .. " + E",               hl.dsp.exec_cmd(FILE_MANAGER))
hl.bind(mainMod .. " + SHIFT + Return",  hl.dsp.exec_cmd(TERMINAL .. " -e tmux new-session -A -s main"))
hl.bind(mainMod .. " + C",               hl.dsp.exec_cmd(CALCULATOR))
hl.bind(mainMod .. " + W",               hl.dsp.global("lume:decorations-opaque"), { description = "Toggle active window opacity" })
hl.bind("CONTROL + SHIFT + Escape",      hl.dsp.global("lume:procs-toggle"), { description = "System monitor" })
hl.bind(mainMod .. " + ALT + F",         hl.dsp.global("lume:fps-toggle"), { description = "FPS monitor overlay" })
hl.bind(mainMod .. " + SHIFT + Escape",  hl.dsp.exec_cmd(TERMINAL .. " -e btop"))
hl.bind(mainMod .. " + Space",           hl.dsp.exec_cmd(BIN .. "lume-launcher-ui toggle"), { description = "Launcher" })
hl.bind("XF86LaunchA",                   hl.dsp.exec_cmd(BIN .. "lume-launchpad toggle"),   { description = "Launchpad (All Apps)" })
hl.bind(mainMod .. " + G",               hl.dsp.exec_cmd(BIN .. "lume-launchpad toggle"),   { description = "Launchpad (All Apps)" })
-- Super+Tab / Super+Shift+Tab: second window switcher (or Desktop Overview, configurable in Settings → Window Switcher)
hl.bind(mainMod .. " + Tab",             hl.dsp.global("lume:super-switcher-next"), { description = "Super window switcher (hold Super, Tab steps) or Overview" })
hl.bind(mainMod .. " + SHIFT + Tab",     hl.dsp.global("lume:super-switcher-prev"), { description = "Super window switcher, backwards" })
hl.bind(mainMod .. " + Super_L",         hl.dsp.global("lume:super-switcher-commit"), { release = true, transparent = true, ignore_mods = true, non_consuming = true, description = "Super window switcher: switch on Super release" })
hl.bind(mainMod .. " + Super_R",         hl.dsp.global("lume:super-switcher-commit"), { release = true, transparent = true, ignore_mods = true, non_consuming = true, description = "Super window switcher: switch on Right Super release" })
hl.bind(mainMod .. " + ALT + O",         hl.dsp.global("lume:overview-toggle"), { description = "Workspace overview" })
hl.bind(mainMod .. " + period",          hl.dsp.global("lume:emoji-toggle"), { description = "Emoji picker" })
hl.bind(mainMod .. " + comma",           hl.dsp.global("lume:voice-toggle"), { description = "Voice dictation" })
-- Plume meeting copilot (stealth overlay; replaces old copilot prototype)
hl.bind(mainMod .. " + SHIFT + space", hl.dsp.exec_cmd(BIN .. "plume toggle"), { description = "Plume: show / hide" })
hl.bind(mainMod .. " + ALT + A",       hl.dsp.exec_cmd(BIN .. "plume ask"),    { description = "Plume: what to say?" })
hl.bind(mainMod .. " + ALT + E",       hl.dsp.exec_cmd(BIN .. "plume screen"), { description = "Plume: explain screen" })
hl.bind(mainMod .. " + ALT + G",       hl.dsp.exec_cmd(BIN .. "plume ghost"),  { description = "Plume: toggle click-through (Ghost)" })
hl.bind(mainMod .. " + ALT + R",       hl.dsp.exec_cmd(BIN .. "plume listen"), { description = "Plume: toggle call listening" })
hl.bind(mainMod .. " + ALT + D",       hl.dsp.exec_cmd(BIN .. "lume-dive toggle"), { description = "Lume Dive: show / hide" })
-- off with the voice of the Dive (`voice_enabled` in dive.json):
-- hl.bind(mainMod .. " + ALT + V",       hl.dsp.exec_cmd(BIN .. "lume-dive voice"),  { description = "Lume Dive: toggle ElevenLabs voice" })

---------------------------
---- HARDWARE CONTROLS ----
---------------------------

-- Audio (PipeWire via wpctl)
hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("wpctl set-volume -l 1 @DEFAULT_AUDIO_SINK@ 5%+"), { locked = true, repeating = true })
hl.bind("XF86AudioLowerVolume", hl.dsp.exec_cmd("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-"),      { locked = true, repeating = true })
hl.bind("XF86AudioMute",        hl.dsp.exec_cmd("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"),     { locked = true, repeating = true })
hl.bind("XF86AudioMicMute",     hl.dsp.exec_cmd("wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle"),   { locked = true, repeating = true })

-- Media (MPRIS via playerctl)
hl.bind("XF86AudioPlay",  hl.dsp.exec_cmd("playerctl play-pause"), { locked = true })
hl.bind("XF86AudioPause", hl.dsp.exec_cmd("playerctl pause"),      { locked = true })
hl.bind("XF86AudioNext",  hl.dsp.exec_cmd("playerctl next"),       { locked = true })
hl.bind("XF86AudioPrev",  hl.dsp.exec_cmd("playerctl previous"),   { locked = true })

-- Brightness (via brightnessctl)
hl.bind("XF86MonBrightnessUp",   hl.dsp.exec_cmd("brightnessctl set 5%+"), { repeating = true })
hl.bind("XF86MonBrightnessDown", hl.dsp.exec_cmd("brightnessctl set 5%-"), { repeating = true })

-------------------
---- UTILITIES ----
-------------------

-- Screen capture & color picker
hl.bind("Print",                     hl.dsp.global("lume:shot-region"),    { description = "Region screenshot" })
hl.bind(mainMod .. " + SHIFT + S",   hl.dsp.global("lume:shot-region"),    { description = "Region screenshot" })
hl.bind(mainMod .. " + CONTROL + S", hl.dsp.global("lume:shot-clipboard"), { description = "Annotate clipboard image" })
hl.bind(mainMod .. " + ALT + S",     hl.dsp.global("lume:shot-ocr"),       { description = "Copy text from region (OCR)" })
hl.bind(mainMod .. " + SHIFT + C",   hl.dsp.global("lume:color-pick"),     { description = "Color picker" })
hl.bind(mainMod .. " + SHIFT + X",   hl.dsp.global("lume:shot-annotate"),  { description = "Annotate last screenshot" })

-- Manual session lock (hyprlock)
hl.bind(mainMod .. " + SHIFT + N", hl.dsp.exec_cmd(HOME .. "/.config/hypr/scripts/lock.sh"), { description = "Lock session" })

-- Cast screen
hl.bind(mainMod .. " + ALT + K", hl.dsp.global("lume:cast-toggle"), { description = "Cast screen" })

-- Light / dark theme switch
hl.bind(mainMod .. " + SHIFT + T", hl.dsp.exec_cmd(BIN .. "toggle-theme"), { description = "Toggle light/dark theme" })

-- Clipboard history (cliphist)
hl.bind(mainMod .. " + SHIFT + V", hl.dsp.global("lume:clipboard-toggle"), { description = "Clipboard history" })

--------------------
---- WORKSPACES ----
--------------------

for i = 1, 10 do
    local key = i % 10
    hl.bind(mainMod .. " + " .. key,         hl.dsp.focus({ workspace = i }))
    hl.bind(mainMod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i, follow = true }))
    hl.bind(mainMod .. " + ALT + " .. key,   hl.dsp.window.move({ workspace = i, follow = false }))
end

hl.bind(mainMod .. " + CONTROL + Right", neighbor(1, focus_on))
hl.bind(mainMod .. " + CONTROL + Left",  neighbor(-1, focus_on))
hl.bind(mainMod .. " + CONTROL + Down", function()
    local m = hl.get_active_monitor()
    local id = m and IILITE.first_free(m.name)
    if id then hl.dispatch(hl.dsp.focus({ workspace = id })) end
end)
hl.bind(mainMod .. " + CONTROL + ALT + Right", neighbor(1, move_to))
hl.bind(mainMod .. " + CONTROL + ALT + Left",  neighbor(-1, move_to))

-- Scroll through existing workspaces
hl.bind(mainMod .. " + mouse_down", hl.dsp.focus({ workspace = "e+1" }))
hl.bind(mainMod .. " + mouse_up",   hl.dsp.focus({ workspace = "e-1" }))

-- Special workspace (scratchpad)
hl.bind(mainMod .. " + SHIFT + A", hl.dsp.window.move({ workspace = "special" }))
hl.bind(mainMod .. " + A",         hl.dsp.workspace.toggle_special())

-----------------------
---- NOTIFICATIONS ----
-----------------------

hl.bind(mainMod .. " + N",         hl.dsp.global("lume:notifcenter-toggle"), { description = "Notification center" })
hl.bind(mainMod .. " + SHIFT + D", function() IILITE.toggle_link() end,      { description = "Toggle linked workspace column" })

-- Optional laptop lid switch (uncomment and adjust output name if needed):
-- hl.bind("switch:on:Lid Switch",  hl.dsp.dpms({ action = "off", monitor = "eDP-1" }), { locked = true })
-- hl.bind("switch:off:Lid Switch", hl.dsp.dpms({ action = "on",  monitor = "eDP-1" }), { locked = true })
