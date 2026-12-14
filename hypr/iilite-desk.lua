-- Linked workspace columns across connected monitors.
-- Distributes up to MAX_ID (10) workspaces across active displays dynamically
-- (1 display: 1-10; 2 displays: 1-5 | 6-10; 3 displays: 1-3 | 4-7 | 8-10; etc.).
-- Exposes the global `IILITE` table (state, go, show, first_free, toggle_link,
-- limit, relayout) for LumeOS shell integration and keybinds (Super+Shift+D).

local MAX_ID = 10
local LAST_ID = 20

local BASE_STATE_FILE = (os.getenv("XDG_STATE_HOME") or (os.getenv("HOME") .. "/.local/state"))
    .. "/lume-desk-linked"

local OUTPUTS, HOMES, COLUMNS, EDGES, STATE_FILE, LIMIT = {}, {}, 0, 0, BASE_STATE_FILE, MAX_ID
local HOME_OF, COLUMN_OF, MEMBERS = {}, {}, {}

-- Active monitors sorted left-to-right (then top-to-bottom, then by name).
local function connected_outputs()
    local list = {}
    for _, m in ipairs(hl.get_monitors()) do
        if m.active_workspace and m.name then
            list[#list + 1] = m
        end
    end
    table.sort(list, function(a, b)
        local ax, bx = tonumber(a.x) or 0, tonumber(b.x) or 0
        if ax ~= bx then return ax < bx end
        local ay, by = tonumber(a.y) or 0, tonumber(b.y) or 0
        if ay ~= by then return ay < by end
        return tostring(a.name) < tostring(b.name)
    end)
    local out = {}
    for _, m in ipairs(list) do out[#out + 1] = m.name end
    return out
end

local function range(from, to)
    local t = {}
    for id = from, to do t[#t + 1] = id end
    return t
end

-- Partition MAX_ID workspaces evenly across the active outputs.
local function pick_layout()
    local on = connected_outputs()
    LIMIT = MAX_ID
    OUTPUTS = on
    HOMES = {}
    COLUMNS = 0

    local n = #on
    if n == 0 then
        EDGES = 0
        STATE_FILE = BASE_STATE_FILE
        HOME_OF, COLUMN_OF, MEMBERS = {}, {}, {}
        return
    end

    local base = math.floor(MAX_ID / n)
    local extra = MAX_ID % n
    local next_id = 1
    for idx, output in ipairs(on) do
        -- Give any remainder workspace to the middle monitor when n == 3, else first monitors.
        local count = base
        if n == 3 and extra == 1 then
            if idx == 2 then count = count + 1 end
        elseif idx <= extra then
            count = count + 1
        end
        if count > 0 and next_id <= MAX_ID then
            HOMES[output] = range(next_id, math.min(MAX_ID, next_id + count - 1))
            next_id = next_id + count
            if #HOMES[output] > COLUMNS then COLUMNS = #HOMES[output] end
        else
            HOMES[output] = {}
        end
    end

    STATE_FILE = BASE_STATE_FILE .. "-" .. tostring(n)
    EDGES = math.max(0, n - 1)
    HOME_OF, COLUMN_OF, MEMBERS = {}, {}, {}
    for c = 1, COLUMNS do MEMBERS[c] = {} end

    for _, output in ipairs(OUTPUTS) do
        for i, id in ipairs(HOMES[output]) do
            HOME_OF[id], COLUMN_OF[id] = output, i
            table.insert(MEMBERS[i], id)
            hl.workspace_rule({ workspace = tostring(id), monitor = output, default = i == 1 })
        end
    end
    for id = LIMIT + 1, LAST_ID do
        hl.workspace_rule({ workspace = tostring(id), monitor = "", default = false })
    end
end

pick_layout()

local function read_links()
    local f = io.open(STATE_FILE, "r")
    local v = f and f:read("*l") or "0"
    if f then f:close() end
    local whole = EDGES > 0 and #v == COLUMNS * EDGES
    local links = {}
    for c = 1, COLUMNS do
        links[c] = {}
        for e = 1, EDGES do
            local ch = whole and v:sub((c - 1) * EDGES + e, (c - 1) * EDGES + e) or v:sub(1, 1)
            links[c][e] = ch == "1"
        end
    end
    return links
end

local function write_links(links)
    local f = io.open(STATE_FILE, "w")
    if not f then return end
    local out = {}
    for c = 1, COLUMNS do
        for e = 1, EDGES do out[#out + 1] = links[c][e] and "1" or "0" end
    end
    f:write(table.concat(out) .. "\n")
    f:close()
end

local function enabled(output)
    local m = hl.get_monitor(output)
    return m and m.active_workspace and m or nil
end

local function notify_shell(name)
    hl.dispatch(hl.dsp.global("lume:" .. name))
end

IILITE = { links = read_links() }

local syncing = false

local function stay_put(fn)
    local active = hl.get_active_monitor()
    local active_name = active and active.name
    local no_warps = hl.get_config("cursor.no_warps") == true
    local warp_ws = hl.get_config("cursor.warp_on_change_workspace")
    hl.config({ cursor = { no_warps = true, warp_on_change_workspace = 0 } })
    local ok, err = pcall(function()
        fn()
        local now = hl.get_active_monitor()
        if active_name and now and now.name ~= active_name then
            hl.dispatch(hl.dsp.focus({ monitor = active_name }))
        end
    end)
    hl.config({ cursor = { no_warps = no_warps, warp_on_change_workspace = warp_ws } })
    if not ok then error(err, 0) end
end

local function show_on(monitor, workspace)
    local id = tonumber(workspace)
    if id and not hl.get_workspace(tostring(id)) then
        hl.dispatch(hl.dsp.focus({ monitor = monitor.name }))
        hl.dispatch(hl.dsp.focus({ workspace = id }))
    else
        if monitor.enabled == nil then
            monitor:set_workspace({ workspace = tostring(workspace) })
        else
            monitor:set_workspace(tostring(workspace))
        end
    end
end

local function linked_to(id)
    local c = COLUMN_OF[id]
    if not c or not MEMBERS[c] or not IILITE.links[c] then return {} end
    local at
    for i, other in ipairs(MEMBERS[c]) do
        if other == id then at = i end
    end
    if not at then return {} end
    local found = {}
    for i = at - 1, 1, -1 do
        if not IILITE.links[c][i] then break end
        found[#found + 1] = MEMBERS[c][i]
    end
    for i = at + 1, #MEMBERS[c] do
        if not IILITE.links[c][i - 1] then break end
        found[#found + 1] = MEMBERS[c][i]
    end
    return found
end

local function sync(id)
    if syncing or not id then return end
    local here = hl.get_workspace(tostring(id))
    if not (here and here.monitor and here.monitor.name == HOME_OF[id]) then return end
    local todo = {}
    for _, other in ipairs(linked_to(id)) do
        local target = enabled(HOME_OF[other])
        if target then
            local there = hl.get_workspace(tostring(other))
            local misplaced = there and there.monitor and there.monitor.name ~= target.name
            local shown = target.active_workspace
            if not misplaced and not (shown and shown.id == other) then
                todo[#todo + 1] = { target, other }
            end
        end
    end
    if #todo == 0 then return end
    syncing = true
    local ok, err = pcall(stay_put, function()
        for _, t in ipairs(todo) do show_on(t[1], t[2]) end
    end)
    syncing = false
    if not ok then error(err, 0) end
    notify_shell("deskSynced")
end

local last_valid = {}
for _, m in ipairs(hl.get_monitors()) do
    local id = m.active_workspace and m.active_workspace.id
    if id and HOME_OF[id] == m.name then last_valid[m.name] = id end
end

local function over_limit(id)
    return id ~= nil and id > LIMIT
end

local function landing_for(output)
    local free = IILITE.first_free(output)
    if free then return free end
    local homes = HOMES[output]
    return homes and homes[#homes] or LIMIT
end

local function enforce_limit()
    if #OUTPUTS == 0 then return end
    local windows, screens = {}, {}
    for _, w in ipairs(hl.get_windows()) do
        local id = w.workspace and w.workspace.id
        if over_limit(id) then windows[#windows + 1] = { w.address, id } end
    end
    for _, m in ipairs(hl.get_monitors()) do
        local shown = m.active_workspace and m.active_workspace.id
        if over_limit(shown) then screens[#screens + 1] = { m, shown } end
    end
    if #windows == 0 and #screens == 0 then return end
    syncing = true
    local ok, err = pcall(stay_put, function()
        local went = {}
        for _, t in ipairs(windows) do
            local address, id = t[1], t[2]
            if not went[id] then
                local ws = hl.get_workspace(tostring(id))
                local out = ws and ws.monitor and HOMES[ws.monitor.name] and ws.monitor.name
                    or OUTPUTS[#OUTPUTS]
                went[id] = landing_for(out)
            end
            hl.dispatch(hl.dsp.window.move({ window = "address:" .. address, workspace = went[id], follow = false }))
        end
        for _, t in ipairs(screens) do
            local m, shown = t[1], t[2]
            local back = last_valid[m.name]
            if over_limit(back) or HOME_OF[back] ~= m.name then back = nil end
            show_on(m, went[shown] or back or landing_for(m.name))
        end
    end)
    syncing = false
    if not ok then error(err, 0) end
    notify_shell("deskSynced")
end

local limit_gen = 0
local function check_limit()
    limit_gen = limit_gen + 1
    local gen = limit_gen
    hl.timer(function()
        if gen == limit_gen then enforce_limit() end
    end, { timeout = 60, type = "oneshot" })
end
hl.on("window.open", check_limit)
hl.on("window.move_to_workspace", check_limit)

hl.on("workspace.active", function(ws)
    if not ws then return end
    if over_limit(ws.id) then
        check_limit()
        return
    end
    local here = ws.id and ws.id >= 1 and hl.get_workspace(tostring(ws.id))
    if here and here.monitor and HOME_OF[ws.id] == here.monitor.name then
        last_valid[here.monitor.name] = ws.id
    end
    sync(ws.id)
end)

function IILITE.state()
    local outs, cols, links = {}, {}, {}
    for _, o in ipairs(OUTPUTS) do
        if enabled(o) then outs[#outs + 1] = '"' .. o .. '"' end
    end
    for c = 1, COLUMNS do
        cols[c] = "[" .. table.concat(MEMBERS[c], ",") .. "]"
        local edges = {}
        for e = 1, EDGES do edges[e] = IILITE.links[c][e] and "true" or "false" end
        links[c] = "[" .. table.concat(edges, ",") .. "]"
    end
    if #OUTPUTS <= 1 then cols, links = {}, {} end
    return string.format('{"outputs":[%s],"columns":[%s],"links":[%s],"limit":%d}',
        table.concat(outs, ","), table.concat(cols, ","), table.concat(links, ","), LIMIT)
end

function IILITE.toggle_link(c, e)
    if EDGES == 0 then return end
    local ws = hl.get_active_workspace()
    if c and e then
        if not (MEMBERS[c] and IILITE.links[c] and IILITE.links[c][e] ~= nil) then return end
        IILITE.links[c][e] = not IILITE.links[c][e]
    else
        c = ws and COLUMN_OF[ws.id]
        if not c or not IILITE.links[c] then return end
        local all = true
        for i = 1, EDGES do all = all and IILITE.links[c][i] end
        for i = 1, EDGES do IILITE.links[c][i] = not all end
    end
    write_links(IILITE.links)
    notify_shell("deskLinksChanged")
    if ws then sync(ws.id) end
end

function IILITE.limit()
    return LIMIT
end

function IILITE.first_free(output)
    local used = {}
    for _, w in ipairs(hl.get_workspaces()) do
        if w.id then used[w.id] = true end
        local min = tostring(w.name):match("^special:min(%d+)$")
        if min then used[tonumber(min)] = true end
    end
    for _, id in ipairs(HOMES[output] or {}) do
        if not used[id] then return id end
    end
end

function IILITE.go(id)
    hl.dispatch(hl.dsp.focus({ workspace = id }))
    sync(id)
end

function IILITE.show(monitor, workspace, follow)
    local m = hl.get_monitor(monitor)
    if not m then return end
    syncing = true
    local ok, err = pcall(stay_put, function() show_on(m, workspace) end)
    syncing = false
    if not ok then error(err, 0) end
    if follow then
        m = hl.get_monitor(monitor)
        local ws = m and m.active_workspace
        if ws then sync(ws.id) end
    end
end

local function fold_overflow()
    if #OUTPUTS == 0 then return end
    for _, w in ipairs(hl.get_windows()) do
        local id = w.workspace and w.workspace.id
        if id and id > LIMIT and id <= LAST_ID then
            local target = IILITE.first_free(OUTPUTS[#OUTPUTS])
            if target then
                hl.dispatch(hl.dsp.window.move({ window = "address:" .. w.address, workspace = target, follow = false }))
            end
        end
    end
end

local function relocate()
    syncing = true
    local ok, err = pcall(stay_put, function()
        fold_overflow()
        for _, ws in ipairs(hl.get_workspaces()) do
            local home = ws.id and ws.id >= 1 and HOME_OF[ws.id]
            if home and enabled(home) and ws.monitor and ws.monitor.name ~= home then
                hl.dispatch(hl.dsp.workspace.move({ workspace = ws.id, monitor = home }))
            end
        end
    end)
    syncing = false
    if not ok then error(err, 0) end
    notify_shell("deskLinksChanged")
end

local layout_gen = 0
local function layout_changed()
    layout_gen = layout_gen + 1
    local gen = layout_gen
    hl.timer(function()
        if gen ~= layout_gen then return end
        pick_layout()
        IILITE.links = read_links()
        relocate()
    end, { timeout = 200, type = "oneshot" })
end
hl.on("monitor.added", layout_changed)
hl.on("monitor.removed", layout_changed)
IILITE.relayout = layout_changed
layout_changed()
