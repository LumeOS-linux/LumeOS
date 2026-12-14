-- Window decorations, borders, groupbar, blur, and shadows

local TAB_DARK = (THEME_MODE == "dark")
local TAB = TAB_DARK and {
    active = "rgba(48484aff)", inactive = "rgba(1c1c1eff)",
    text = "rgba(f5f5f7ff)", text_inactive = "rgba(aeaeb2ff)",
} or {
    active = "rgba(ffffffff)", inactive = "rgba(e5e5eaff)",
    text = "rgba(1d1d1fff)", text_inactive = "rgba(6e6e73ff)",
}

hl.config({
    general = {
        gaps_in = 3,
        gaps_out = 8,
        border_size = 2,
        extend_border_grab_area = 10,
        resize_on_border = true,
        col = {
            -- BORDER_* values come from the toggle-theme managed block in colors.lua.
            active_border = {
                colors = { BORDER_ACTIVE_1 or LUME_ACCENT_LIGHT, BORDER_ACTIVE_2 or LUME_ACCENT_DARK },
                angle = BORDER_ANGLE or 45,
            },
            inactive_border = BORDER_INACTIVE or LUME_GRAY,
        },
    },
    group = {
        auto_group = false,
        drag_into_group = true,
        col = {
            border_active = LUME_BLUE_LIGHT,
            border_inactive = LUME_GRAY,
            border_locked_active = LUME_BLUE_DARK,
            border_locked_inactive = LUME_GRAY,
        },
        groupbar = {
            font_size = 11,
            height = 28,
            font_weight_active = "bold",
            font_weight_inactive = "bold",
            gradients = true,
            indicator_height = 0,
            gradient_rounding = 14,
            gradient_rounding_power = 2.0,
            gradient_round_only_edges = false,
            gaps_in = 3,
            blur = false,
            text_color = TAB.text,
            text_color_inactive = TAB.text_inactive,
            col = {
                active = TAB.active,
                inactive = TAB.inactive,
                locked_active = TAB.active,
                locked_inactive = TAB.inactive,
            },
        },
    },
    decoration = {
        dim_special = 0.3,
        rounding = 14,
        rounding_power = 3.0,
        active_opacity = 1,
        inactive_opacity = 1,
        fullscreen_opacity = 1,
        -- Blur defaults; overridden live by LumeOS Settings (Appearance -> Transparency).
        blur = {
            enabled = false,
            size = 6,
            passes = 3,
            special = false,
            new_optimizations = true,
            xray = false,
            ignore_opacity = false,
            popups = true,
            -- Keep low-alpha browser menu shadows unblurred while blurring LumeOS popups.
            popups_ignorealpha = 0.65,
        },
        -- Shadow defaults; overridden live by LumeOS Settings (Window Decorations).
        shadow = {
            enabled = false,
            range = 22,
            render_power = 3,
            offset = { 0, 7 },
            color = "rgba(00000055)",
            color_inactive = "rgba(00000022)",
        },
    },
})
