-- LumeOS Hyprland Configuration

require("config.animations")
require("config.autostart")
require("config.colors")
require("config.hyprbars")      -- after colors: uses THEME_MODE; loads optional plugin
require("config.lume_winanim")  -- optional GPU Genie 16x16 minimize/restore plugin
-- require("config.lume_invisishare") -- disabled pending Hyprland 0.57.2 hook fix
require("config.decorations")
require("config.defaults")
require("config.environment")
require("config.focus")         -- before keybinds: defines FocusRaise used by binds
require("config.input")
require("config.pinned")        -- before keybinds: defines Pinned (Super+Y)
require("iilite-desk")          -- before keybinds: defines IILITE (linked workspace columns)
require("config.keybinds")
require("config.misc")
require("config.monitors")
require("config.windowrules")
require("config.opacity_exceptions") -- after windowrules: per-app opacity overrides
pcall(require, "config.gui_overrides")
