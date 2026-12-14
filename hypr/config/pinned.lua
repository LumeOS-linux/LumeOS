-- Pin windows across all workspaces on their monitor (Super+Y) and auto-pin
-- classes listed under `pinned_apps` in ~/.config/lumeos/settings.json.

Pinned = {}

local SETTINGS = os.getenv("HOME") .. "/.config/lumeos/settings.json"

local function readPinnedApps()
    local f = io.open(SETTINGS, "r")
    if not f then return {} end
    local txt = f:read("a")
    f:close()
    local arr = txt and txt:match('"pinned_apps"%s*:%s*%[(.-)%]')
    local out = {}
    if arr then
        for cls in arr:gmatch('"(.-)"') do out[#out + 1] = cls end
    end
    return out
end

local function rx(s)
    return (s:gsub("([%.%+%*%?%^%$%(%)%[%]%{%}%|\\])", "\\%1"))
end

for i, cls in ipairs(readPinnedApps()) do
    hl.window_rule({
        name  = "lume-pinned-" .. i,
        match = { class = "^(" .. rx(cls) .. ")$" },
        float = true,
        pin   = true,
    })
end

local function sq(t) return "'" .. tostring(t):gsub("'", "'\\''") .. "'" end

function Pinned.toggle()
    local w = hl.get_active_window()
    if not (w and w.address) then return end
    local sel = "address:" .. w.address
    local wasPinned = w.pinned
    if not w.floating then
        hl.dispatch(hl.dsp.window.float({ action = "enable", window = sel }))
    end
    hl.dispatch(hl.dsp.window.pin({ window = sel }))
    local name = (w.title and w.title ~= "") and w.title or (w.class or "")
    hl.dispatch(hl.dsp.exec_cmd(
        "notify-send -a lume -e -t 1500 -i " .. (wasPinned and "pin-off" or "pin") ..
        " -h boolean:x-lume-pierce:true" ..
        " -h string:x-canonical-private-synchronous:lume-pin " ..
        sq(wasPinned and "Unpinned" or "Pinned on all workspaces") .. " " .. sq(name)))
end
