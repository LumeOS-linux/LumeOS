-- Input and touchpad gesture configuration

hl.config({
    input = {
        accel_profile = "flat",
        kb_layout  = "us",
        -- kb_variant = "",
        -- Keep high-resolution scroll events intact for GTK4 and browsers.
        emulate_discrete_scroll = 0,
        touchpad = {
            natural_scroll = true,
        },
    },
})

hl.gesture({ fingers = 4, direction = "horizontal", action = "workspace" })
hl.gesture({ fingers = 3, direction = "down",       action = "close" })
hl.gesture({ fingers = 3, direction = "up",         action = "fullscreen" })
hl.gesture({ fingers = 3, direction = "left",       action = "float" })
