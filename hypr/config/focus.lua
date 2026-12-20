-- Window focus, hover-raise, and keyboard move/raise helpers for LumeOS.
--
-- Exposes `FocusRaise`:
--   * FocusRaise.apply(opts)   : live-update hover-focus / raise / warp flags from Settings
--   * FocusRaise.toggleHover() : toggle hover-to-raise on floating windows (Super+H)
--   * FocusRaise.focus(dir)    : directional focus that also raises the target window
--   * FocusRaise.move(dir)     : stepped move for floating windows, swap for tiled windows

FocusRaise = {}

local HOVER_FOCUS_DELAY_MS = 220
local hoverFocus = true
local ignoreFastPass = true
local keepFocusOnPopovers = true
local warpOnOpen = true
local HOVER_POLL_MS = 25
local ARM_DISTANCE_PX = 10
local SETTLE_STEP_PX = 6
local DOCK_PLATE_H = 82
local DOCK_ENGAGED_H = 340

hl.config({
    input = {
        follow_mouse = 2,
    },
    misc = {
        mouse_move_focuses_monitor = false,
    },
})

FocusRaise.MOVE_STEP = 40

local STATE_FILE = (os.getenv("XDG_STATE_HOME") or (os.getenv("HOME") .. "/.local/state"))
    .. "/hypr-hover-raise"

local function readState()
    local f = io.open(STATE_FILE, "r")
    if not f then return true end
    local v = f:read("l")
    f:close()
    return v ~= "0"
end

local function writeState(on)
    local f = io.open(STATE_FILE, "w")
    if not f then return end
    f:write(on and "1\n" or "0\n")
    f:close()
end

local hoverRaise = readState()

local NO_HYPRBAR_FALLBACK = {
    ["org.lumeos.Files"]         = true,
    ["org.lumeos.Files.Chooser"] = true,
    ["org.lumeos.Settings"]      = true,
    ["org.lumeos.Term"]          = true,
    ["firefox"]                  = true,
}

local function decorationExtents(w)
    if w.fullscreen and w.fullscreen ~= 0 and w.fullscreen ~= false then
        return 0, 0
    end
    local border = tonumber(hl.get_config("general.border_size")) or 0
    local top = border
    local noBarMap = HYPRBARS_NO_BAR or NO_HYPRBAR_FALLBACK
    local cls = w.class or ""
    if hl.get_config("plugin.hyprbars.enabled") ~= false and not noBarMap[cls] then
        top = top + (tonumber(hl.get_config("plugin.hyprbars.bar_height")) or 0)
    end
    if w.group ~= nil and hl.get_config("group.groupbar.enabled") ~= false then
        local gh = tonumber(hl.get_config("group.groupbar.height")) or 0
        local ind = tonumber(hl.get_config("group.groupbar.indicator_height")) or 0
        local gap = tonumber(hl.get_config("group.groupbar.gaps_in")) or 0
        top = top + gh + ind + gap
    end
    return top, border
end

local function topbarCeiling(w, m)
    local resTop = (m.reserved and tonumber(m.reserved.top)) or 0
    local go = hl.get_config("general.gaps_out")
    local gapTop = (type(go) == "table" and tonumber(go.top)) or tonumber(go) or 0
    local topExt = decorationExtents(w)
    return (tonumber(m.y) or 0) + resTop + gapTop + topExt
end

local function cursorInside(c, w)
    local p, s = w.at, w.size
    if not (p and s) then return false end
    local topExt, border = decorationExtents(w)
    return c.x >= p.x - border
       and c.x <  p.x + s.x + border
       and c.y >= p.y - topExt
       and c.y <  p.y + s.y + border
end

-- Interactive/modal layer namespaces that must not lose focus to background hover.
local MODAL_LAYERS = {
    lume_launcher            = true,
    lume_launcher_rs         = true,
    lume_launcher_rs_scrim   = true,
    lume_launchpad           = true,
    lume_display_identify    = true,
    lume_arrange_wizard      = true,
    lume_switcher            = true,
    lume_overview            = true,
    lume_control_centre      = true,
    lume_notification_center = true,
    lume_emoji               = true,
    lume_clipboard           = true,
    lume_powermenu           = true,
    lume_power_osd           = true,
    lume_projection_osd      = true,
    lume_voice               = true,
    lume_procs_island        = true,
    lume_media_island        = true,
    lume_wifi_island         = true,
    lume_bluetooth_island    = true,
    lume_uplink_island       = true,
    lume_vpn_island          = true,
    lume_fan_island          = true,
    lume_aiusage_island      = true,
    lume_phone_island        = true,
    lume_buds_island         = true,
    lume_resources_island    = true,
    lume_devices_island      = true,
    lume_clipsync_island     = true,
    lume_sound_popover       = true,
    lume_battery_popover     = true,
    lume_brightness_popover  = true,
    lume_status_popover      = true,
    lume_tailscale_menu      = true,
    lume_syncthing_menu      = true,
    lume_window_menu         = true,
    lume_system_menu         = true,
    lume_app_menu            = true,
    lume_tray_menu           = true,
    lume_tray_flyout         = true,
    lume_tray_quit           = true,
    lume_ws_list             = true,
    lume_ws_preview          = true,
    lume_popup_scrim         = true,
    lume_decorations         = true,
    lume_shot                = true,
    lume_screenshot          = true,
    rofi                     = true,
    wofi                     = true,
    walker                   = true,
    hyprlock                 = true,
    logout_dialog            = true,
}

local function layerVisible(l)
    return l and (l.w or 0) > 2 and (l.h or 0) > 2
end

local function cursorInLayer(c, l)
    if not (c and layerVisible(l)) then return false end
    local x, y, w, h = l.x, l.y, l.w, l.h
    if not (x and y and w and h) then return false end
    return c.x >= x and c.x < x + w and c.y >= y and c.y < y + h
end

local dockEngaged = false

-- True when any app has an open popover/context menu (xdg_popup), queried from
-- the native lume-winanim plugin since hl.get_windows() does not expose popups.
local popupWasActive = false

local function hasActivePopup(c)
    local fn = hl.plugin and hl.plugin.lume_winanim and hl.plugin.lume_winanim.has_active_popup
    if not fn then return false end
    local ok, res = pcall(fn, c and c.x or nil, c and c.y or nil)
    return ok and res == true
end

local function hasBlockingLayer(c)
    local ok, layers = pcall(hl.get_layers)
    if not (ok and layers) then
        dockEngaged = false
        return false
    end
    local stillInDock = false
    for _, l in ipairs(layers) do
        local ns = l and l.namespace
        if ns then
            if MODAL_LAYERS[ns] and layerVisible(l) then
                return true
            end
            if ns == "lume_dock" and (l.h or 0) > 12 and cursorInLayer(c, l) then
                local bottom = (l.y or 0) + (l.h or 0)
                if c.y >= bottom - DOCK_PLATE_H then
                    dockEngaged = true
                    return true
                elseif dockEngaged and c.y >= bottom - DOCK_ENGAGED_H then
                    stillInDock = true
                    return true
                end
            end
            if ns == "lume_island" and (l.h or 0) > 60 and cursorInLayer(c, l) then
                return true
            end
            if ns == "lume_bar" and cursorInLayer(c, l) then
                return true
            end
        end
    end
    if not stillInDock then
        dockEngaged = false
    end
    return false
end

local function getSpecialWsId(mon)
    local ok, sws = pcall(hl.get_active_special_workspace, mon)
    if ok and sws and sws.id then return sws.id end
    return nil
end

local function windowUnderCursor(c, mon)
    if not (c and mon) then return nil end
    local wins = hl.get_windows()
    if not wins then return nil end

    local activeWsByMon = {}
    local specialWsByMon = {}
    local okMons, mons = pcall(hl.get_monitors)
    if okMons and mons then
        for _, m in ipairs(mons) do
            if m and m.name then
                activeWsByMon[m.name] = m.active_workspace and m.active_workspace.id or nil
                specialWsByMon[m.name] = getSpecialWsId(m)
            end
        end
    else
        activeWsByMon[mon.name] = mon.active_workspace and mon.active_workspace.id or nil
        specialWsByMon[mon.name] = getSpecialWsId(mon)
    end

    local hasFullscreenByMon = {}
    for _, w in ipairs(wins) do
        if w and w.address and w.mapped and not w.hidden and w.visible ~= false
           and w.monitor and w.monitor.name
           and w.workspace and activeWsByMon[w.monitor.name] == w.workspace.id
           and w.fullscreen and w.fullscreen ~= 0 and w.fullscreen ~= false then
            hasFullscreenByMon[w.monitor.name] = true
        end
    end

    local best, bestTier = nil, -1
    for _, w in ipairs(wins) do
        if w and w.address and w.mapped and not w.hidden and w.visible ~= false
           and w.accepts_input ~= false
           and w.monitor and w.monitor.name
           and cursorInside(c, w) then
            local mname = w.monitor.name
            local activeWsId = activeWsByMon[mname]
            local specialWsId = specialWsByMon[mname]
            local hasFullscreen = hasFullscreenByMon[mname] == true
            local wsid = w.workspace and w.workspace.id
            local tier = nil
            if w.pinned then
                if not hasFullscreen or w.allowed_over_fullscreen then
                    tier = 5
                end
            elseif specialWsId and wsid == specialWsId then
                tier = w.floating and 4 or 3
            elseif activeWsId and wsid == activeWsId then
                local isFs = w.fullscreen and w.fullscreen ~= 0 and w.fullscreen ~= false
                if isFs then
                    tier = 2.5
                elseif w.floating then
                    if not hasFullscreen or w.allowed_over_fullscreen then
                        tier = 2
                    end
                elseif not hasFullscreen and mname == mon.name then
                    tier = 1
                end
            end
            if tier and tier >= bestTier then
                best, bestTier = w, tier
            end
        end
    end
    return best
end

local function focusNoWarp(dsp)
    local no_warps = hl.get_config("cursor.no_warps") == true
    if not no_warps then
        hl.config({ cursor = { no_warps = true } })
    end
    hl.dispatch(dsp)
    if not no_warps then
        hl.config({ cursor = { no_warps = false } })
    end
end

local lastCursorX, lastCursorY = nil, nil
local armAnchorX, armAnchorY = nil, nil
local armUnderKey = nil
local hoverArmed = false
local pendingKind = nil
local pendingKey = nil
local pendingMs = 0

local function clearPending()
    pendingKind = nil
    pendingKey = nil
    pendingMs = 0
end

local function currentUnderKey(c)
    if not c then return nil end
    local mon = hl.get_monitor_at_cursor()
    if not mon then return nil end
    local win = windowUnderCursor(c, mon)
    if win then return "w:" .. win.address end
    return "m:" .. mon.name
end

local function disarmHover(syncCursor)
    clearPending()
    hoverArmed = false
    if syncCursor then
        local c = hl.get_cursor_pos()
        if c then
            lastCursorX, lastCursorY = c.x, c.y
            armAnchorX, armAnchorY = c.x, c.y
            armUnderKey = currentUnderKey(c)
        end
    else
        armAnchorX, armAnchorY = lastCursorX, lastCursorY
        armUnderKey = nil
    end
end

local REASON_GROUP_TAB = 10

hl.on("window.active", function(w, reason)
    disarmHover(true)
    if not (w and w.address) then return end
    if reason == REASON_GROUP_TAB then
        hl.dispatch(hl.dsp.window.alter_zorder({ mode = "top", window = "address:" .. w.address }))
        return
    end
end)

hl.on("workspace.active", function() disarmHover(true) end)
hl.on("monitor.focused", function() disarmHover(true) end)
hl.on("layer.opened", function(l)
    if l and MODAL_LAYERS[l.namespace] and layerVisible(l) then disarmHover(true) end
end)

hl.timer(function()
    if not hoverFocus then
        clearPending()
        return
    end
    local c = hl.get_cursor_pos()
    if not c then return end

    local dx = lastCursorX and (c.x - lastCursorX) or 0
    local dy = lastCursorY and (c.y - lastCursorY) or 0
    local stepDist = math.sqrt(dx * dx + dy * dy)
    lastCursorX, lastCursorY = c.x, c.y

    if keepFocusOnPopovers and hasActivePopup(c) then
        -- Active popover/context menu (xdg_popup): never switch focus to the
        -- window behind it, and disarm hover when it closes so clicking an item
        -- overhanging another window never steals focus.
        popupWasActive = true
        clearPending()
        return
    elseif popupWasActive then
        popupWasActive = false
        disarmHover(true)
        return
    end

    if hasBlockingLayer(c) then
        clearPending()
        return
    end

    local mon = hl.get_monitor_at_cursor()
    if not mon then
        clearPending()
        return
    end

    local win = windowUnderCursor(c, mon)
    local underKey = win and ("w:" .. win.address) or ("m:" .. mon.name)

    if not hoverArmed then
        if armAnchorX == nil then
            armAnchorX, armAnchorY, armUnderKey = c.x, c.y, underKey
            return
        end
        local adx, ady = c.x - armAnchorX, c.y - armAnchorY
        local fromAnchor = math.sqrt(adx * adx + ady * ady)
        local crossedTarget = (armUnderKey ~= nil) and (underKey ~= armUnderKey) and (fromAnchor >= 2)
        if fromAnchor >= ARM_DISTANCE_PX or crossedTarget then
            hoverArmed = true
        else
            return
        end
    end

    local activeWin = hl.get_active_window()
    local activeMon = hl.get_active_monitor()

    local kind, key = nil, nil
    if win then
        if not (activeWin and activeWin.address == win.address) then
            kind, key = "window", win.address
        end
    else
        if not (activeMon and activeMon.name == mon.name) then
            kind, key = "monitor", mon.name
        end
    end

    if not kind then
        clearPending()
        return
    end

    if ignoreFastPass and stepDist > SETTLE_STEP_PX then
        pendingKind, pendingKey, pendingMs = kind, key, 0
        return
    end

    if kind == pendingKind and key == pendingKey then
        pendingMs = pendingMs + HOVER_POLL_MS
    else
        pendingKind, pendingKey, pendingMs = kind, key, 0
        return
    end

    if pendingMs < HOVER_FOCUS_DELAY_MS then return end

    local targetKind, targetKey = pendingKind, pendingKey
    disarmHover(true)

    if targetKind == "window" then
        local w = hl.get_window("address:" .. targetKey)
        if not (w and w.mapped and not w.hidden and w.visible ~= false) then return end
        focusNoWarp(hl.dsp.focus({ window = "address:" .. targetKey }))
        if hoverRaise and w.floating then
            hl.dispatch(hl.dsp.window.alter_zorder({ mode = "top", window = "address:" .. targetKey }))
        end
    elseif targetKind == "monitor" then
        focusNoWarp(hl.dsp.focus({ monitor = targetKey }))
    end
end, { timeout = HOVER_POLL_MS, type = "repeat" })

function FocusRaise.apply(opts)
    if type(opts) ~= "table" then return end
    if opts.hover_focus ~= nil then
        hoverFocus = opts.hover_focus == true
        if not hoverFocus then clearPending() end
    end
    if opts.hover_delay_ms ~= nil then
        local ms = tonumber(opts.hover_delay_ms)
        if ms then
            HOVER_FOCUS_DELAY_MS = math.max(0, math.min(2000, math.floor(ms)))
        end
    end
    if opts.hover_raise ~= nil then
        hoverRaise = opts.hover_raise == true
        writeState(hoverRaise)
    end
    if opts.ignore_fast_pass ~= nil then
        ignoreFastPass = opts.ignore_fast_pass == true
    end
    if opts.keep_focus_on_popovers ~= nil then
        keepFocusOnPopovers = opts.keep_focus_on_popovers == true
    end
    if opts.warp_on_open ~= nil then
        warpOnOpen = opts.warp_on_open == true
    end
end

function FocusRaise.toggleHover()
    hoverRaise = not hoverRaise
    writeState(hoverRaise)
    hl.dispatch(hl.dsp.exec_cmd(
        "notify-send -a lume -t 1500 -h string:x-canonical-private-synchronous:lume-hover-raise " ..
        (hoverRaise and "'Hover raises window' 'Enabled'"
                    or  "'Hover raises window' 'Disabled'")))
end

function FocusRaise.focus(dir)
    return function()
        hl.dispatch(hl.dsp.focus({ direction = dir }))
        hl.dispatch(hl.dsp.window.bring_to_top())
    end
end

local DELTA = { l = { -1, 0 }, r = { 1, 0 }, u = { 0, -1 }, d = { 0, 1 } }

local function clampStep(v, delta, lo, span, size)
    local a, b = lo, lo + span - size
    local min, max = math.min(a, b), math.max(a, b)
    local nv = v + delta
    if delta > 0 and nv > max then nv = math.max(v, max) end
    if delta < 0 and nv < min then nv = math.min(v, min) end
    return nv - v
end

local tiledHeld = {}
local MOVE_KEYCODES = { [111] = "u", [31] = "u", [116] = "d", [45] = "d", [44] = "l", [46] = "r" }
local freshPress = {}
local noAnimAddr = nil

local function restoreAnim()
    if not noAnimAddr then return end
    hl.dispatch(hl.dsp.window.set_prop({ prop = "no_anim", value = "unset", window = "address:" .. noAnimAddr }))
    noAnimAddr = nil
end

hl.on("input.keyboard.key", function(keycode, _, state)
    local dir = MOVE_KEYCODES[keycode]
    if not dir then return end
    if state == 0 then
        tiledHeld[dir] = nil
        freshPress[dir] = nil
        if not next(tiledHeld) and not next(freshPress) then restoreAnim() end
    else
        freshPress[dir] = true
    end
end)

function FocusRaise.move(dir)
    local d = DELTA[dir]
    return function()
        local w = hl.get_active_window()
        if w and w.address and w.floating then
            local m, p, s = w.monitor, w.at, w.size
            local dx, dy = d[1] * FocusRaise.MOVE_STEP, d[2] * FocusRaise.MOVE_STEP
            if m and p and s and m.scale and m.scale > 0 then
                local minY = topbarCeiling(w, m)
                local monH = math.floor(m.height / m.scale)
                local usableH = math.max(1, (m.y + monH) - minY)
                dx = clampStep(p.x, dx, m.x, math.floor(m.width / m.scale), s.x)
                dy = clampStep(p.y, dy, minY, usableH, s.y)
            end
            if dx ~= 0 or dy ~= 0 then
                if freshPress[dir] then
                    freshPress[dir] = nil
                elseif noAnimAddr ~= w.address then
                    restoreAnim()
                    noAnimAddr = w.address
                    hl.dispatch(hl.dsp.window.set_prop({ prop = "no_anim", value = "1", window = "address:" .. w.address }))
                end
                hl.dispatch(hl.dsp.window.move({ x = dx, y = dy, relative = true }))
            end
        elseif not tiledHeld[dir] then
            tiledHeld[dir] = true
            hl.dispatch(hl.dsp.window.move({ direction = dir }))
        end
    end
end

-- Warp pointer to the center of newly opened active windows.
local WARP_ON_OPEN_DELAY_MS = 40
local WARP_PENDING_MS = 2000
local pendingWarp = {}

local function warpToCenter(addr)
    if not warpOnOpen then return end
    hl.timer(function()
        local a = hl.get_window("address:" .. addr)
        if not (a and a.mapped and a.visible) or a.hidden then return end
        local active = hl.get_active_window()
        if not (active and active.address == addr) then
            hl.dispatch(hl.dsp.focus({ window = "address:" .. addr }))
        end
        local p, s = a.at, a.size
        if not (p and s) then return end
        hl.dispatch(hl.dsp.cursor.move({
            x = math.floor(p.x + s.x / 2),
            y = math.floor(p.y + s.y / 2),
        }))
        active = hl.get_active_window()
        if not (active and active.address == addr) then
            hl.dispatch(hl.dsp.focus({ window = "address:" .. addr }))
        end
    end, { timeout = WARP_ON_OPEN_DELAY_MS, type = "oneshot" })
end

local RECENT_OPEN_MS = 2000
local LAUNCHER_NS = { lume_launcher = true, lume_launcher_rs = true, lume_launchpad = true }
local lastOpened = nil

hl.on("layer.closed", function(l)
    if not (l and LAUNCHER_NS[l.namespace]) then return end
    local addr = lastOpened
    if not addr then return end
    lastOpened = nil
    local a = hl.get_active_window()
    if a and a.address == addr then return end
    pendingWarp[addr] = nil
    warpToCenter(addr)
end)

hl.on("window.open", function(w)
    if not (w and w.address) then return end
    local addr = w.address
    lastOpened = addr
    hl.timer(function() if lastOpened == addr then lastOpened = nil end end,
        { timeout = RECENT_OPEN_MS, type = "oneshot" })
    pendingWarp[addr] = true
    hl.timer(function() pendingWarp[addr] = nil end, { timeout = WARP_PENDING_MS, type = "oneshot" })
    local a = hl.get_active_window()
    if a and a.address == addr then
        pendingWarp[addr] = nil
        warpToCenter(addr)
    end
end)

hl.on("window.active", function(w)
    if not (w and w.address) then return end
    if not pendingWarp[w.address] then return end
    pendingWarp[w.address] = nil
    warpToCenter(w.address)
end)
