-- Miscellaneous compositor settings

hl.config({
    dwindle = {
        preserve_split = true,
    },
    misc = {
        col = {
            splash = LUME_ACCENT_LIGHT,
        },
        force_default_wallpaper = 0,
        disable_hyprland_logo = true,
        disable_splash_rendering = true,
        background_color = 0xFF000000,
        middle_click_paste = false,
        enable_swallow = true,
        swallow_regex = "(lume-term|kitty|ghostty|[Kk]onsole|Alacritty|gnome-terminal|xfce[0-9]?-terminal|org\\.gnome\\.Ptyxis)",
        vrr = 3,
        allow_session_lock_restore = true,
    },
    render = {
        new_render_scheduling = true,
        -- Prevent automatic HDR mode-switching flashes when entering fullscreen.
        cm_auto_hdr = 0,
    },
    debug = {
        -- Avoid GPU driver DCC/VRAM invalidation artifacts during Kawase blur passes.
        invalidate_buffers = 0,
    },
    xwayland = {
        force_zero_scaling = true,
    },
    ecosystem = {
        no_update_news = true,
        no_donation_nag = true,
    },
})
