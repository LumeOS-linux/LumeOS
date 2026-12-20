-- hyprbars: optional titlebar plugin with LumeOS traffic-light buttons and window menu.
-- Build: plugins/build-hyprbars.sh -> ~/.local/lib/hyprland/libhyprbars.so
-- Skipped cleanly when the compiled plugin is not installed.

-- Classes that draw their own headerbar (shared with focus.lua for hover hit-testing).
HYPRBARS_NO_BAR = {
    ["org.lumeos.Files"]         = true,
    ["org.lumeos.Files.Chooser"] = true,
    ["org.lumeos.Settings"]      = true,
    ["org.lumeos.Term"]          = true,
    ["firefox"]                  = true,
}

local SO = os.getenv("HOME") .. "/.local/lib/hyprland/libhyprbars.so"

local f = io.open(SO, "r")
if not f then return end
f:close()

hl.plugin.load(SO)

-- On the first pass plugin load is async; wait for the follow-up reload.
if not (hl.plugin.hyprbars and hl.plugin.hyprbars.add_button) then return end

local dark = (THEME_MODE == "dark")

hl.config({
    plugin = {
        hyprbars = {
            bar_height = 32,
            bar_blur = false,
            bar_color = dark and "rgba(16181eff)" or "rgba(f4f7fcff)",
            ["col.text"] = dark and "rgba(ffffffd9)" or "rgba(000000d9)",
            bar_text_font = "Inter",
            bar_text_size = 13,
            bar_text_weight = "semibold",
            bar_text_align = "center",
            bar_buttons_alignment = "left",
            bar_padding = 9,
            bar_button_padding = 8,
            bar_part_of_window = true,
            bar_precedence_over_border = true,
            icon_on_hover = true,
            inactive_button_color = dark and "rgba(4a4a4dff)" or "rgba(c7c7ccff)",
            on_double_click = [[hyprctl eval 'MaximizeToggle()']],
        },
    },
})

if hl.get_config("plugin.hyprbars.button_gradient") ~= nil then
    hl.config({
        plugin = {
            hyprbars = {
                button_gradient = 0.0,
                button_highlight = 0.0,
                button_rim = 0.25,
                button_shadow = 0.0,
            },
        },
    })
end

local MINIMIZE = [[hyprctl eval 'MinimizeWindow()']]

hl.plugin.hyprbars.add_button({
    bg_color = "rgb(f4726a)",
    fg_color = "rgb(4a1210)",
    size = 14,
    icon = "×",
    action = "hyprctl dispatch 'hl.dsp.window.close()'",
})

hl.plugin.hyprbars.add_button({
    bg_color = "rgb(f6b26b)",
    fg_color = "rgb(4f2f08)",
    size = 14,
    icon = "−",
    action = MINIMIZE,
})

hl.plugin.hyprbars.add_button({
    bg_color = "rgb(8163d9)",
    fg_color = "rgb(1d1140)",
    size = 14,
    icon = "+",
    action = [[hyprctl eval 'MaximizeToggle()']],
})

-- Window actions menu on the opposite side of the titlebar.
hl.plugin.hyprbars.add_button({
    bg_color = "rgba(00000000)",
    fg_color = dark and "rgb(c7c7cc)" or "rgb(6e6e73)",
    size = 20,
    icon = "⌄",
    action = [[hyprctl dispatch 'hl.dsp.global("lume:window-menu")']],
    opposite = true,
    icon_always = true,
})

hl.window_rule({ name = "lume-files-no-bar",    match = { class = "^(org\\.lumeos\\.Files(\\.Chooser)?)$" }, ["hyprbars:no_bar"] = "1" })
hl.window_rule({ name = "lume-settings-no-bar", match = { class = "^(org\\.lumeos\\.Settings)$" },           ["hyprbars:no_bar"] = "1" })
hl.window_rule({ name = "lume-term-no-bar",     match = { class = "^(org\\.lumeos\\.Term)$" },               ["hyprbars:no_bar"] = "1" })
-- These draw their frame in their own strip (lume_ui::header_bar_framed): lights and the window menu's ⌄.
hl.window_rule({ name = "lume-framed-no-bar",   match = { class = "^(org\\.lumeos\\.(Viewer|Edit|Calc|Player|Monitor))$" }, ["hyprbars:no_bar"] = "1" })
hl.window_rule({ name = "firefox-no-bar",       match = { class = "^(firefox)$" },                           ["hyprbars:no_bar"] = "1" })
