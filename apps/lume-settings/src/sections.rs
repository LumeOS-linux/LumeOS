//! The sections of the sidebar: id (the deep-link name), label, group,
//! search keywords, the glyph of its tile (an SF Symbol, else a WhiteSur
//! symbolic) and the tile's color.

use crate::pages::decorations::{Unread, shown};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    /// Wi-Fi, Bluetooth, Network, Power (Tahoe's first block).
    Connect,
    /// General, Appearance, Desktop, Dock, Displays, Wallpapers.
    System,
    /// Notifications, Sound.
    Alerts,
    /// Keyboard, Mouse & Touchpad.
    Input,
    /// lume's own pages, with no Tahoe pane: Window Decorations, Shortcuts.
    Lume,
    /// General's pages (About, Storage, Date & Time, Applications, Default
    /// Apps): not in the sidebar, only in General and in search results.
    InGeneral,
}

impl Group {
    pub const ORDER: [Group; 6] = [Group::Connect, Group::System, Group::Alerts, Group::Input, Group::Lume, Group::InGeneral];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    General,
    Updates,
    Appearance,
    Wallpapers,
    Motion,
    Decorations,
    Shortcuts,
    Multitasking,
    Dock,
    DesktopWidgets,
    Switcher,
    Island,
    Displays,
    Audio,
    Keyboard,
    Mouse,
    Wifi,
    Network,
    Devices,
    Bluetooth,
    Storage,
    Power,
    DateTime,
    Applications,
    Defaults,
    Notifications,
    About,
}

pub struct Info {
    pub section: Section,
    pub id: &'static str,
    pub label: &'static str,
    pub group: Group,
    pub keywords: &'static [&'static str],
    /// Relative to /usr/share/icons/WhiteSur/: the tile's glyph when there
    /// is no SF Symbol for it (Bluetooth, Window Decorations, Shortcuts).
    pub symbolic: &'static str,
    /// The SF Symbol on its tile (lume_ui::symbol), as the Tahoe's pane;
    /// empty: `symbolic`.
    pub sf: &'static str,
    /// The tile's color (its gradient's foot), the Tahoe pane's.
    pub tint: u32,
}

impl Info {
    /// [`Info::tint`], as a colour.
    pub fn color(&self) -> cosmic::iced::Color {
        crate::look::rgb(self.tint)
    }
}

use Group::*;
use Section::*;

/// In the Tahoe's order (System Settings), lume's own pages last; the
/// sidebar shows them by group, in this order within each group.
pub const ALL: &[Info] = &[
    Info { section: Wifi, id: "wifi", label: "Wi-Fi", group: Connect, keywords: &["network", "wireless", "internet"], symbolic: "devices/symbolic/network-wireless-symbolic.svg", sf: "wifi", tint: 0x2F7CF6 },
    Info { section: Bluetooth, id: "bluetooth", label: "Bluetooth", group: Connect, keywords: &["devices", "pair", "wireless"], symbolic: "apps/symbolic/org.gnome.Settings-bluetooth-symbolic.svg", sf: "", tint: 0x2F7CF6 },
    Info { section: Network, id: "network", label: "Network", group: Connect, keywords: &["ethernet", "wired", "vpn", "proxy", "internet"], symbolic: "apps/symbolic/org.gnome.Settings-network-symbolic.svg", sf: "network", tint: 0x0EA5E9 },
    Info { section: Devices, id: "devices", label: "Connected Devices", group: Connect, keywords: &["devices", "lume connect", "phone", "tablet", "android", "clipsync", "syncthing", "earbuds", "continuity", "sync"], symbolic: "devices/symbolic/phone-symbolic.svg", sf: "iphone", tint: 0x14B8A6 },
    Info { section: Power, id: "power", label: "Power", group: Connect, keywords: &["battery", "suspend", "sleep", "idle", "screen off", "energy"], symbolic: "apps/symbolic/org.gnome.Settings-power-symbolic.svg", sf: "battery.100percent", tint: 0x22C55E },
    Info { section: General, id: "general", label: "General", group: System, keywords: &["system", "about", "storage", "date", "time", "applications", "default apps", "login"], symbolic: "apps/symbolic/preferences-system-details-symbolic.svg", sf: "gearshape.fill", tint: 0x64748B },
    Info { section: Updates, id: "updates", label: "Software Update", group: System, keywords: &["update", "updates", "upgrade", "software", "pacman", "flatpak", "firmware", "snapper", "reboot", "packages"], symbolic: "apps/symbolic/system-software-update-symbolic.svg", sf: "arrow.down.circle", tint: 0x0284C7 },
    Info { section: Appearance, id: "appearance", label: "Appearance", group: System, keywords: &["theme", "color", "font", "icon", "cursor", "dark", "accent", "animations", "spotlight"], symbolic: "apps/symbolic/org.gnome.Settings-appearance-symbolic.svg", sf: "circle.lefthalf.filled", tint: 0x6366F1 },
    Info { section: Multitasking, id: "multitasking", label: "Desktop", group: System, keywords: &["desktop", "topbar", "bar", "workspaces", "dwindle", "split", "layout", "virtual desktops", "pinned", "direction", "horizontal", "vertical", "wrap around", "slide"], symbolic: "apps/symbolic/org.gnome.Settings-multitasking-symbolic.svg", sf: "desktopcomputer", tint: 0x5E5CE6 },
    Info { section: Dock, id: "dock", label: "Dock", group: System, keywords: &["dock", "launchpad", "app grid", "all apps", "autohide", "magnification", "minimize", "icon size", "preview", "favorites"], symbolic: "apps/symbolic/org.gnome.Settings-multitasking-symbolic.svg", sf: "menubar.dock.rectangle", tint: 0x3B82F6 },
    Info { section: DesktopWidgets, id: "desktop-widgets", label: "Desktop & Widgets", group: System, keywords: &["desktop", "widgets", "widget", "icons", "files", "desktop folder", "clock", "calendar", "system monitor", "area de trabalho", "área de trabalho", "mesa"], symbolic: "places/symbolic/user-desktop-symbolic.svg", sf: "display", tint: 0x8B5CF6 },
    Info { section: Switcher, id: "switcher", label: "Window Switcher", group: System, keywords: &["alt-tab", "super-tab", "switcher", "window switcher", "cycle", "windows", "app switcher", "cards", "cover", "spotlight"], symbolic: "actions/symbolic/window-symbolic.svg", sf: "rectangle.stack", tint: 0x0EA5E9 },
    Info { section: Island, id: "island", label: "Dynamic Island", group: System, keywords: &["island", "dynamic island", "notch", "obsidian", "orbs", "media", "whisper", "focus", "shelf", "topbar"], symbolic: "apps/symbolic/org.gnome.Settings-multitasking-symbolic.svg", sf: "star.fill", tint: 0x111319 },
    Info { section: Displays, id: "displays", label: "Displays", group: System, keywords: &["monitor", "screen", "resolution", "scale", "brightness", "night light", "refresh", "dock", "edge", "shared edge", "sidebar", "pass-through", "stacked"], symbolic: "apps/symbolic/org.gnome.Settings-display-symbolic.svg", sf: "sun.max.fill", tint: 0x2563EB },
    Info { section: Wallpapers, id: "wallpapers", label: "Wallpapers", group: System, keywords: &["wallpaper", "background", "desktop", "image", "picture", "folder"], symbolic: "places/symbolic/folder-pictures-symbolic.svg", sf: "photo.on.rectangle", tint: 0x06B6D4 },
    Info { section: Notifications, id: "notifications", label: "Notifications", group: Alerts, keywords: &["dnd", "do not disturb", "popups", "alerts", "suppress", "width", "size", "largura", "tamanho"], symbolic: "apps/symbolic/org.gnome.Settings-notifications-symbolic.svg", sf: "bell.badge.fill", tint: 0xEF4444 },
    Info { section: Audio, id: "audio", label: "Sound", group: Alerts, keywords: &["volume", "speaker", "microphone", "input", "output", "mic"], symbolic: "apps/symbolic/org.gnome.Settings-sound-symbolic.svg", sf: "speaker.wave.3.fill", tint: 0xF43F5E },
    Info { section: Keyboard, id: "keyboard", label: "Keyboard", group: Input, keywords: &["layout", "repeat", "numlock", "input", "language"], symbolic: "apps/symbolic/org.gnome.Settings-keyboard-symbolic.svg", sf: "keyboard", tint: 0x64748B },
    Info { section: Mouse, id: "mouse", label: "Mouse & Touchpad", group: Input, keywords: &["pointer", "sensitivity", "touchpad", "trackpad", "click", "scroll"], symbolic: "apps/symbolic/org.gnome.Settings-mouse-symbolic.svg", sf: "computermouse.fill", tint: 0x64748B },
    Info { section: Motion, id: "motion", label: "Motion & Animations", group: Lume, keywords: &["motion", "animations", "bezier", "spring", "genie", "speed", "curve", "overshoot", "hyprland"], symbolic: "actions/symbolic/window-symbolic.svg", sf: "hare", tint: 0x0EA5E9 },
    Info { section: Decorations, id: "decorations", label: "Windows & Focus", group: Lume, keywords: &["windows", "focus", "hover", "raise", "delay", "warp", "floating", "tiling", "gaps", "rounding", "opacity", "border", "corners", "blur"], symbolic: "actions/symbolic/window-symbolic.svg", sf: "", tint: 0x7C3AED },
    Info { section: Shortcuts, id: "shortcuts", label: "Keyboard Shortcuts", group: Lume, keywords: &["keybinds", "hotkeys", "shortcuts", "bindings", "hyprland"], symbolic: "apps/symbolic/preferences-desktop-keyboard-shortcuts-symbolic.svg", sf: "", tint: 0x475569 },
    Info { section: About, id: "about", label: "About", group: InGeneral, keywords: &["system", "kernel", "hardware", "cpu", "gpu", "memory", "version"], symbolic: "apps/symbolic/org.gnome.Settings-about-symbolic.svg", sf: "info.circle", tint: 0x64748B },
    Info { section: Storage, id: "storage", label: "Storage", group: InGeneral, keywords: &["disk", "drive", "mount", "space"], symbolic: "devices/symbolic/drive-harddisk-symbolic.svg", sf: "externaldrive.fill", tint: 0x64748B },
    Info { section: DateTime, id: "datetime", label: "Date & Time", group: InGeneral, keywords: &["timezone", "clock", "ntp", "24 hour", "calendar"], symbolic: "apps/symbolic/org.gnome.Settings-time-symbolic.svg", sf: "clock.fill", tint: 0x2F7CF6 },
    Info { section: Applications, id: "applications", label: "Applications", group: InGeneral, keywords: &["apps", "installed", "programs", "launch", "software", "default apps"], symbolic: "apps/symbolic/org.gnome.Settings-applications-symbolic.svg", sf: "square.grid.2x2", tint: 0xF59E0B },
    Info { section: Defaults, id: "defaults", label: "Default Apps", group: InGeneral, keywords: &["browser", "mail", "pdf", "file manager", "mime", "associations"], symbolic: "apps/symbolic/org.gnome.Settings-default-apps-symbolic.svg", sf: "app", tint: 0x64748B },
];

impl Section {
    pub fn info(self) -> &'static Info {
        ALL.iter().find(|i| i.section == self).expect("every section is in ALL")
    }

    pub fn from_id(id: &str) -> Option<Section> {
        let id = match id {
            "default-apps" => "defaults",
            "date-time" => "datetime",
            "sound" => "audio",
            "animations" => "motion",
            "alt-tab" | "alttab" | "window-switcher" => "switcher",
            "windows" | "focus" => "decorations",
            "lume-connect" | "syncthing" | "cross-device" => "devices",
            "desktop" => "multitasking",
            "widgets" | "desktop-items" | "area-de-trabalho" => "desktop-widgets",
            "software-update" | "software-updates" | "update" => "updates",
            other => other,
        };
        ALL.iter().find(|i| i.id == id).map(|i| i.section)
    }

    /// The page this one lives in (General's pages), if any.
    pub fn parent(self) -> Option<Section> {
        (self.info().group == Group::InGeneral).then_some(Section::General)
    }

    /// The sidebar row that stands for this page: itself, or its parent.
    pub fn sidebar_row(self) -> Section {
        self.parent().unwrap_or(self)
    }
}

/// The sections as the sidebar lists them.
#[cfg(test)]
fn sidebar_order() -> impl Iterator<Item = Section> {
    Group::ORDER
        .into_iter()
        .filter(|&g| g != Group::InGeneral)
        .flat_map(|g| ALL.iter().filter(move |i| i.group == g).map(|i| i.section))
}

impl Info {
    /// Its glyph among the program's own (`icons::glyph_handle`), for the
    /// sections without an SF Symbol.
    pub fn glyph(&self) -> &'static str {
        match self.section {
            Bluetooth => "bluetooth",
            Decorations => "window",
            Shortcuts => "keyboard_shortcuts",
            _ => "",
        }
    }

    /// Search by label or keyword, case-insensitive substring.
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty() || self.label.to_lowercase().contains(&q) || self.keywords.iter().any(|k| k.contains(&q) && found_by(k, shown))
    }
}

/// Whether the search goes by `keyword`: not by one of a control that no page
/// shows, by `shown`.
fn found_by(keyword: &str, shown: impl Fn(Unread) -> bool) -> bool {
    match keyword {
        "hover" | "raise" => shown(Unread::Focus),
        "numlock" => shown(Unread::NumLock),
        "night light" => shown(Unread::NightLight),
        _ => true,
    }
}

/// The sections matching `query`, by group, groups in order (empty groups
/// left out). General's pages show only while searching.
pub fn filtered(query: &str) -> Vec<(Group, Vec<&'static Info>)> {
    let searching = !query.trim().is_empty();
    Group::ORDER
        .into_iter()
        .filter(|&g| searching || g != Group::InGeneral)
        .map(|g| (g, ALL.iter().filter(|i| i.group == g && i.matches(query)).collect::<Vec<_>>()))
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the compositor does nothing with a control, its page is not found
    /// by it; the words are of the pages all the same.
    #[test]
    fn a_control_that_is_not_shown_is_not_found() {
        for (word, control) in [("hover", Unread::Focus), ("raise", Unread::Focus), ("numlock", Unread::NumLock), ("night light", Unread::NightLight)] {
            assert!(ALL.iter().any(|i| i.keywords.contains(&word)), "{word}");
            assert!(found_by(word, |_| true));
            assert!(!found_by(word, |asked| asked != control), "{word}");
        }
        assert!(found_by("border", |_| false));
    }

    #[test]
    fn search_by_keyword_and_label() {
        let hits: Vec<_> = filtered("volume").into_iter().flat_map(|(_, v)| v).map(|i| i.id).collect();
        assert_eq!(hits, ["audio"]);
        assert!(filtered("zzz").is_empty());
        // General's pages are left out of the plain sidebar, found by name.
        let sub = ALL.iter().filter(|i| i.group == Group::InGeneral).count();
        assert_eq!(sub, 5);
        assert_eq!(filtered("").iter().map(|(_, v)| v.len()).sum::<usize>(), ALL.len() - sub);
        let hits: Vec<_> = filtered("storage").into_iter().flat_map(|(_, v)| v).map(|i| i.id).collect();
        assert!(hits.contains(&"storage"));
        assert_eq!(Section::from_id("about"), Some(Section::About));
        assert_eq!(Section::from_id("default-apps"), Some(Section::Defaults));
        assert_eq!(Section::from_id("desktop"), Some(Section::Multitasking));
        assert_eq!(Section::from_id("dock"), Some(Section::Dock));
        assert_eq!(Section::from_id("widgets"), Some(Section::DesktopWidgets));
        let hits: Vec<_> = filtered("widgets").into_iter().flat_map(|(_, v)| v).map(|i| i.id).collect();
        assert_eq!(hits, ["desktop-widgets"]);
        let hits: Vec<_> = filtered("área de trabalho").into_iter().flat_map(|(_, v)| v).map(|i| i.id).collect();
        assert_eq!(hits, ["desktop-widgets"]);
        // By its old name too: the search's blur, and the switcher's list.
        let hits: Vec<_> = filtered("Spotlight").into_iter().flat_map(|(_, v)| v).map(|i| i.id).collect();
        assert_eq!(hits, ["appearance", "switcher"]);
        assert_eq!(Section::from_id("updates"), Some(Section::Updates));
        assert_eq!(Section::from_id("software-update"), Some(Section::Updates));
    }

    #[test]
    fn every_sf_symbol_is_mapped() {
        for i in ALL.iter().filter(|i| !i.sf.is_empty()) {
            assert!(lume_ui::symbol::Symbol::named(i.sf).is_some(), "{} has no symbol {}", i.id, i.sf);
        }
    }

    #[test]
    fn general_pages_sit_under_general() {
        for s in [Section::About, Section::Storage, Section::DateTime, Section::Applications, Section::Defaults] {
            assert_eq!(s.parent(), Some(Section::General));
            assert_eq!(s.sidebar_row(), Section::General);
        }
        let order: Vec<_> = sidebar_order().map(|s| s.info().id).collect();
        assert_eq!(&order[..5], ["wifi", "bluetooth", "network", "devices", "power"]);
        assert_eq!(&order[order.len() - 3..], ["motion", "decorations", "shortcuts"]);
    }
}
