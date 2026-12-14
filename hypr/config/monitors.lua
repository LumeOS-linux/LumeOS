-- Monitor layout is owned by LumeOS Settings (Displays), which writes
-- ~/.config/hypr/monitors.lua. Loading it here keeps display arrangements
-- intact across `hyprctl reload`.
require("monitors")
