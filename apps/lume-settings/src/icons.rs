//! Icons: WhiteSur's symbolic SVGs (the tiles without an SF Symbol), the
//! apps' themed icons and the embedded glyphs.

pub const WHITESUR: &str = "/usr/share/icons/WhiteSur/";

/// A WhiteSur symbolic icon by path (relative to the theme), drawn in the
/// widget's color: the app's icon theme may not have it.
pub fn whitesur(relative: &str) -> cosmic::widget::icon::Handle {
    let mut h = cosmic::widget::icon::from_path(format!("{WHITESUR}{relative}").into());
    h.symbolic = true;
    h
}

/// The program's own glyph for a WhiteSur one, which is not always installed:
/// what the new look draws. They are Framework7's and are not in [`F7`]: WhiteSur's
/// fill their box, and so do these, in the same one.
pub fn own_glyph(relative: &str) -> &'static str {
    match relative.rsplit('/').next().unwrap_or(relative) {
        "network-wireless-signal-good-symbolic.svg" => "wifi_2",
        "network-wireless-signal-weak-symbolic.svg" => "wifi_1",
        "changes-prevent-symbolic.svg" => "lock_fill",
        "view-reveal-symbolic.svg" => "eye",
        "view-conceal-symbolic.svg" => "eye_slash",
        "go-up-symbolic.svg" => "chevron_up",
        "go-down-symbolic.svg" => "chevron_down",
        "content-loading-symbolic.svg" => "search",
        "dialog-error-symbolic.svg" => "exclamationmark_circle_fill",
        "network-wireless-symbolic.svg" | "network-wireless-signal-excellent-symbolic.svg" => "wifi",
        name => {
            log::warn!("no glyph of its own for {name:?}");
            "wifi"
        }
    }
}

/// The glyph of a section with no SF Symbol: in the new look one of the
/// program's own, and today WhiteSur's, which has to be installed.
pub fn section_glyph(info: &crate::sections::Info) -> cosmic::widget::icon::Handle {
    if crate::widgets::nevoa() { glyph_handle(info.glyph()) } else { whitesur(info.symbolic) }
}

/// Resolves an application icon name or path to its file on disk using the
/// shell's icon theme. Performs blocking filesystem lookups — call inside
/// `spawn_blocking`, never on the UI thread.
pub fn resolve_app_icon_path(name: &str) -> Option<std::path::PathBuf> {
    use lume_shell_core::icons::lookup;
    if name.is_empty() {
        return lookup("application-x-executable");
    }
    lookup(name).or_else(|| lookup("application-x-executable"))
}

/// Converts a pre-resolved icon path into a `Handle` without filesystem I/O.
pub fn handle_from_path(path: Option<std::path::PathBuf>) -> cosmic::widget::icon::Handle {
    match path {
        Some(p) => cosmic::widget::icon::from_path(p),
        None => cosmic::widget::icon::from_name("application-x-executable").handle(),
    }
}

/// An application's icon from its Icon= value (a path or a theme name),
/// looked up in the shell's icon theme as AppIcon.qml does, not in
/// COSMIC's; the generic executable when there is none.
pub fn app_icon(name: &str) -> cosmic::widget::icon::Handle {
    handle_from_path(resolve_app_icon_path(name))
}

/// The glyphs the QML draws with its icon fonts (SymbolicIcon), as SVGs
/// made by lume-bar's tools/glyph2svg.py: Framework7 Icons (MIT, see
/// assets) and Material Symbols Rounded (Apache-2.0; weight 300, no fill).
fn glyph_bytes(name: &str) -> Option<&'static [u8]> {
    include!(concat!(env!("OUT_DIR"), "/symbols_table.rs"))
}

/// Framework7's glyphs among them: drawn at 90 % (Theme.macIconScale).
const F7: &[&str] = &[
    "globe",
    "music_note",
    "camera_fill",
    "folder_fill",
    "chevron_left_slash_chevron_right",
    "doc_on_doc",
    "speaker_3_fill",
    "speaker_slash_fill",
    "bell",
    "bell_slash",
    "checkmark_alt",
    "mic_fill",
    "mic_slash_fill",
    "headphones",
    "leaf_arrow_circlepath",
    "speedometer",
    "bolt_fill",
    "exclamationmark_triangle_fill",
    "search",
    "chevron_left",
    "chevron_right",
    "xmark",
    "repeat",
    "arrow_up_right_square",
    "keyboard",
    "device_phone_portrait",
    "device_tablet_portrait",
    "stop_fill",
    "play_fill",
    "sun_max_fill",
    "moon_fill",
];

/// The glyph `name` for a button of `lume_ui`, which draws it in its own ink
/// and at its own size.
pub fn glyph_handle(name: &str) -> cosmic::widget::icon::Handle {
    let bytes = glyph_bytes(name).unwrap_or_else(|| {
        log::warn!("no glyph {name:?}");
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"
    });
    let mut handle = cosmic::widget::icon::from_svg_bytes(bytes);
    handle.symbolic = true;
    handle
}

/// SymbolicIcon: the glyph `name` in a `size` box, in `color`.
pub fn glyph<'a, M: 'a>(name: &str, size: f32, color: cosmic::iced::Color) -> cosmic::Element<'a, M> {
    use cosmic::widget::{self, svg};
    let bytes = glyph_bytes(name).unwrap_or_else(|| {
        log::warn!("no glyph {name:?}");
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"
    });
    let drawn = if F7.contains(&name) { (size * 0.9).round() } else { size };
    let icon = widget::svg(svg::Handle::from_memory(bytes))
        .width(drawn)
        .height(drawn)
        .class(cosmic::theme::Svg::custom(move |_| cosmic::iced::widget::svg::Style { color: Some(color) }));
    widget::container(icon).center(size).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_asked_for_is_embedded() {
        let mime = lume_settings_core::apps::MIME_TYPES.iter().map(|&(_, _, g)| g);
        for g in mime.chain(F7.iter().copied()).chain([
            "computer",
            "memory",
            "airpods",
            "tv",
            "laptop",
            "devices",
            "folder_open",
            "speaker",
            "bluetooth_audio",
            "storage",
            "usb",
            "settings_ethernet",
            "vpn_key",
            "file_download",
            "wifi",
            "wifi_1",
            "wifi_2",
            "lock_fill",
            "eye",
            "eye_slash",
            "chevron_up",
            "chevron_down",
            "exclamationmark_circle_fill",
        ])
        .chain(crate::sections::ALL.iter().filter(|i| i.sf.is_empty()).map(|i| i.glyph()))
        {
            assert!(glyph_bytes(g).is_some(), "{g}");
        }
    }
}

/// The dropdown lists' check: SettingsSelect's SymbolicIcon "check"
/// (Framework7 checkmark_alt, 15 px box drawn at 0.9).
pub fn set_dropdown_check() {
    if let Some(bytes) = glyph_bytes("checkmark_alt") {
        cosmic::widget::dropdown::menu::lume_set_check(cosmic::iced::advanced::svg::Handle::from_memory(bytes), (15.0f32 * 0.9).round());
    }
}
