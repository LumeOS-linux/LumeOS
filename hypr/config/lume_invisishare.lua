-- lume-invisishare: optional Hyprland plugin that removes `no_screen_share`
-- windows and layer-shell surfaces (such as Plume's `lume_plume`) cleanly from
-- screenshare/screencopy frames instead of painting opaque black rectangles.
-- Build: plugins/lume-invisishare/build.sh -> ~/.local/lib/hyprland/liblume-invisishare.so
-- Skipped cleanly when the compiled plugin is not installed.

local SO = os.getenv("HOME") .. "/.local/lib/hyprland/liblume-invisishare.so"

local f = io.open(SO, "r")
if not f then return end
f:close()

hl.plugin.load(SO)
