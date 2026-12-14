-- Per-app opacity exceptions managed by LumeOS Settings (Window Decorations).
-- Reads `opacity_exceptions` from ~/.config/lumeos/settings.json on load and
-- exposes OpacityException() / OpacityExceptionClear() for live `hyprctl eval` updates.

local SETTINGS = os.getenv("HOME") .. "/.config/lumeos/settings.json"

local function ruleName(cls)
    return "lume-opacity-" .. cls:gsub("[^%w]", "_")
end

local function rx(s)
    return (s:gsub("([%.%+%*%?%^%$%(%)%[%]%{%}%|\\])", "\\%1"))
end

function OpacityException(cls, active, inactive)
    if type(cls) ~= "string" or cls == "" then return end
    local a = math.max(0.5, math.min(1, tonumber(active) or 1))
    local i = math.max(0.5, math.min(1, tonumber(inactive) or 1))
    hl.window_rule({
        name    = ruleName(cls),
        match   = { class = "^(" .. rx(cls) .. ")$" },
        opacity = string.format("%.2f override %.2f override", a, i),
    })
end

function OpacityExceptionClear(cls)
    if type(cls) ~= "string" or cls == "" then return end
    hl.window_rule({ name = ruleName(cls), match = { class = "^$" } })
end

local function readExceptions()
    local f = io.open(SETTINGS, "r")
    if not f then return {} end
    local txt = f:read("a")
    f:close()
    local arr = txt and txt:match('"opacity_exceptions"%s*:%s*(%b[])')
    local out = {}
    if arr then
        for obj in arr:gmatch("%b{}") do
            local cls = obj:match('"class"%s*:%s*"(.-)"')
            if cls then
                out[#out + 1] = {
                    cls      = cls,
                    active   = tonumber(obj:match('"active"%s*:%s*([%d%.eE%+%-]+)')),
                    inactive = tonumber(obj:match('"inactive"%s*:%s*([%d%.eE%+%-]+)')),
                }
            end
        end
    end
    return out
end

for _, e in ipairs(readExceptions()) do
    OpacityException(e.cls, e.active, e.inactive)
end
