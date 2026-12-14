#!/usr/bin/env bash
# lock.sh — regenerate scaled hyprlock widgets for active displays and lock.
# Use this instead of raw `hyprlock` (keybind, hypridle, Control Center).
# Falls back to the last generated hyprlock-widgets.conf if generation fails.
"${HOME}/.config/hypr/scripts/hyprlock-gen.sh" || true
exec hyprlock "$@"
