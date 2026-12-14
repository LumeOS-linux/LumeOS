#pragma once

#include <string>
#include <string_view>

// Window class -> icon file resolution, matching lume-bar lookup order:
// class override, class-named icon, .desktop Icon=, generic fallback.
namespace Icons {
    // Clear cached icon theme, desktop entries, and overrides ("class=icon;...").
    void        reset(std::string_view overrides);

    // Return the path to an icon (.svg/.png) for `px` physical pixels, or "".
    std::string pathForClass(const std::string& appID, int px);
}
