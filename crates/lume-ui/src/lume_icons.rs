// SPDX-License-Identifier: GPL-3.0-or-later
//! Bespoke LumeOS Squircle SVG icon family (matches `oneUiIcon` in
//! `docs/topbar-tahoe.html`).
//!
//! Each icon renders on a continuous One UI / LumeOS superellipse squircle
//! canvas (`0 0 100 100`) with top specular sheen and a subtle 1 px machined
//! rim, ensuring uniform visual weight across Dock, Topbar, and Spotlight.

use std::sync::LazyLock;

use cosmic::iced::widget::svg;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BespokeIcon {
    Files,
    Settings,
    Ghostty,
    Editor,
    Monitor,
    Calc,
    Calendar,
    Launchpad,
    Mirror,
}

fn classify(class: &str) -> Option<BespokeIcon> {
    let key = normalize(class);
    match key.as_str() {
        "org.lumeos.files"
        | "org.lumeos.files.chooser"
        | "lume-files"
        | "lume_files"
        | "files"
        | "nautilus"
        | "org.gnome.nautilus"
        | "thunar"
        | "dolphin"
        | "nemo"
        | "finder" => Some(BespokeIcon::Files),

        "org.lumeos.settings"
        | "lume-settings"
        | "lume_settings"
        | "settings"
        | "gnome-control-center"
        | "org.gnome.settings"
        | "systemsettings" => Some(BespokeIcon::Settings),

        "com.mitchellh.ghostty"
        | "ghostty"
        | "org.lumeos.term"
        | "lume-term"
        | "kitty"
        | "alacritty"
        | "foot"
        | "org.wezfurlong.wezterm" => Some(BespokeIcon::Ghostty),

        "org.lumeos.edit"
        | "lume-edit"
        | "org.lumeos.notes"
        | "lume-notes"
        | "org.gnome.texteditor"
        | "notes"
        | "editor" => Some(BespokeIcon::Editor),

        "org.lumeos.monitor"
        | "lume-monitor"
        | "gnome-system-monitor"
        | "org.gnome.systemmonitor"
        | "monitor" => Some(BespokeIcon::Monitor),

        "org.lumeos.calc"
        | "lume-calc"
        | "org.gnome.calculator"
        | "calculator"
        | "calc" => Some(BespokeIcon::Calc),

        "org.lumeos.calendar"
        | "lume-calendar"
        | "org.gnome.calendar"
        | "calendar" => Some(BespokeIcon::Calendar),

        "org.lumeos.launchpad"
        | "lume-launchpad"
        | "lume_launchpad"
        | "launchpad" => Some(BespokeIcon::Launchpad),

        "org.lumeos.mirror" | "lume-mirror" => Some(BespokeIcon::Mirror),

        _ => None,
    }
}

/// Returns bespoke LumeOS Squircle SVG bytes for native/core desktop classes
/// (`lume-files`, `lume-settings`, `ghostty`, `lume-edit`, `lume-monitor`,
/// `lume-calc`, `lume-calendar`, etc.). Returns `None` for third-party apps so
/// callers keep their official desktop icon.
pub fn svg_for_class(class: &str) -> Option<&'static [u8]> {
    Some(match classify(class)? {
        BespokeIcon::Files => ICON_FILES,
        BespokeIcon::Settings => ICON_SETTINGS,
        BespokeIcon::Ghostty => ICON_GHOSTTY,
        BespokeIcon::Editor => ICON_EDITOR,
        BespokeIcon::Monitor => ICON_MONITOR,
        BespokeIcon::Calc => ICON_CALC,
        BespokeIcon::Calendar => ICON_CALENDAR,
        BespokeIcon::Launchpad => ICON_LAUNCHPAD,
        BespokeIcon::Mirror => ICON_MIRROR,
    })
}

static HANDLE_FILES: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_FILES));
static HANDLE_SETTINGS: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_SETTINGS));
static HANDLE_GHOSTTY: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_GHOSTTY));
static HANDLE_EDITOR: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_EDITOR));
static HANDLE_MONITOR: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_MONITOR));
static HANDLE_CALC: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_CALC));
static HANDLE_CALENDAR: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_CALENDAR));
static HANDLE_LAUNCHPAD: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_LAUNCHPAD));
static HANDLE_MIRROR: LazyLock<svg::Handle> = LazyLock::new(|| svg::Handle::from_memory(ICON_MIRROR));

/// The one its package installs too.
const ICON_MIRROR: &[u8] = include_bytes!("../../../apps/lume-mirror/data/org.lumeos.Mirror.svg");

/// Returns a process-wide cached [`svg::Handle`] for bespoke LumeOS Squircle
/// icons so callers never re-hash SVG bytes or allocate fresh `Arc` handles in
/// `view()`.
pub fn svg_handle_for_class(class: &str) -> Option<svg::Handle> {
    Some(match classify(class)? {
        BespokeIcon::Files => HANDLE_FILES.clone(),
        BespokeIcon::Settings => HANDLE_SETTINGS.clone(),
        BespokeIcon::Ghostty => HANDLE_GHOSTTY.clone(),
        BespokeIcon::Editor => HANDLE_EDITOR.clone(),
        BespokeIcon::Monitor => HANDLE_MONITOR.clone(),
        BespokeIcon::Calc => HANDLE_CALC.clone(),
        BespokeIcon::Calendar => HANDLE_CALENDAR.clone(),
        BespokeIcon::Launchpad => HANDLE_LAUNCHPAD.clone(),
        BespokeIcon::Mirror => HANDLE_MIRROR.clone(),
    })
}

fn normalize(raw: &str) -> String {
    raw.trim()
        .trim_end_matches(".desktop")
        .to_ascii_lowercase()
}

/// LumeOS Files — sculpted 3-layer diagonal amber/terracotta ribbon folder on
/// warm espresso squircle.
const ICON_FILES: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <defs>
    <clipPath id="sq"><path d="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"/></clipPath>
    <linearGradient id="bg" x1="15%" y1="6%" x2="85%" y2="96%"><stop offset="0%" stop-color="#30231e"/><stop offset="100%" stop-color="#18110e"/></linearGradient>
    <linearGradient id="sh" x1="0%" y1="0%" x2="0%" y2="55%"><stop offset="0%" stop-color="#ffffff" stop-opacity="0.14"/><stop offset="100%" stop-color="#ffffff" stop-opacity="0"/></linearGradient>
    <linearGradient id="fBack" x1="20%" y1="0%" x2="90%" y2="100%"><stop offset="0%" stop-color="#b8460d"/><stop offset="100%" stop-color="#872603"/></linearGradient>
    <linearGradient id="fMid" x1="30%" y1="15%" x2="80%" y2="95%"><stop offset="0%" stop-color="#f79e3d"/><stop offset="55%" stop-color="#de6b24"/><stop offset="100%" stop-color="#d4420a"/></linearGradient>
    <linearGradient id="fFront" x1="15%" y1="10%" x2="65%" y2="95%"><stop offset="0%" stop-color="#ffd59c"/><stop offset="52%" stop-color="#ffb356"/><stop offset="100%" stop-color="#ea8842"/></linearGradient>
    <clipPath id="fShape"><path d="M 27 21 L 34 21 C 39.2 21 41.8 23.8 44 28.5 L 44.8 30 L 73 30 C 79.6 30 84 34.4 84 41 L 84 65 C 84 74 77 80 68 80 L 32 80 C 23 80 16 74 16 65 L 16 31 C 16 24.8 20.8 21 27 21 Z"/></clipPath>
  </defs>
  <g clip-path="url(#sq)">
    <rect width="100" height="100" fill="url(#bg)"/>
    <rect width="100" height="54" fill="url(#sh)"/>
    <path d="M 27 23 L 34 23 C 39.2 23 41.8 25.8 44 30.5 L 44.8 32 L 73 32 C 79.6 32 84 36.4 84 43 L 84 67 C 84 76 77 82 68 82 L 32 82 C 23 82 16 76 16 67 L 16 33 C 16 26.8 20.8 23 27 23 Z" fill="#000000" opacity="0.34"/>
    <g clip-path="url(#fShape)">
      <rect x="16" y="21" width="68" height="59" fill="url(#fBack)"/>
      <path d="M 38 30 L 51 30 C 57.5 30 61 34.5 64 42.5 L 70.5 60 C 74 68 80.5 67.5 84 62 L 84 80 L 16 80 L 16 30 Z" fill="url(#fMid)"/>
      <path d="M 70.5 60 C 74 68 80.5 67.5 84 62" fill="none" stroke="#ffbe78" stroke-opacity="0.72" stroke-width="1.2"/>
      <path d="M 16 21 L 34 21 C 39.2 21 41.8 23.8 44.8 31 L 60 69.5 C 63 76.8 67.2 79.6 72.5 80 L 16 80 Z" fill="url(#fFront)"/>
      <path d="M 16 31 C 16 24.8 20.8 21 27 21 L 34 21 C 39.2 21 41.8 23.8 44.8 31 L 60 69.5 C 63 76.8 67.2 79.6 72.5 80" fill="none" stroke="#ffe7c4" stroke-opacity="0.62" stroke-width="1.1"/>
    </g>
  </g>
  <path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.16" stroke-width="1.4"/>
</svg>"##;

/// LumeOS Settings — precision 12-tooth scalloped clockwork gear + 4-spoke hub
/// on dark slate squircle.
const ICON_SETTINGS: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <defs>
    <clipPath id="sq"><path d="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"/></clipPath>
    <linearGradient id="bg" x1="15%" y1="6%" x2="85%" y2="96%"><stop offset="0%" stop-color="#31303e"/><stop offset="100%" stop-color="#14141c"/></linearGradient>
    <linearGradient id="sh" x1="0%" y1="0%" x2="0%" y2="55%"><stop offset="0%" stop-color="#ffffff" stop-opacity="0.14"/><stop offset="100%" stop-color="#ffffff" stop-opacity="0"/></linearGradient>
    <mask id="gearOuter">
      <circle cx="50" cy="50" r="34.6" fill="#fff"/>
      <circle cx="83.04" cy="58.85" r="5.1" fill="#000"/>
      <circle cx="74.18" cy="74.18" r="5.1" fill="#000"/>
      <circle cx="58.85" cy="83.04" r="5.1" fill="#000"/>
      <circle cx="41.15" cy="83.04" r="5.1" fill="#000"/>
      <circle cx="25.82" cy="74.18" r="5.1" fill="#000"/>
      <circle cx="16.96" cy="58.85" r="5.1" fill="#000"/>
      <circle cx="16.96" cy="41.15" r="5.1" fill="#000"/>
      <circle cx="25.82" cy="25.82" r="5.1" fill="#000"/>
      <circle cx="41.15" cy="16.96" r="5.1" fill="#000"/>
      <circle cx="58.85" cy="16.96" r="5.1" fill="#000"/>
      <circle cx="74.18" cy="25.82" r="5.1" fill="#000"/>
      <circle cx="83.04" cy="41.15" r="5.1" fill="#000"/>
      <circle cx="50" cy="50" r="21.8" fill="#000"/>
    </mask>
    <clipPath id="hubHole"><circle cx="50" cy="50" r="15.0"/></clipPath>
    <mask id="hubMask">
      <circle cx="50" cy="50" r="21.9" fill="#fff"/>
      <g clip-path="url(#hubHole)">
        <circle cx="50" cy="34.0" r="9.6" fill="#000"/>
        <circle cx="66.0" cy="50" r="9.6" fill="#000"/>
        <circle cx="50" cy="66.0" r="9.6" fill="#000"/>
        <circle cx="34.0" cy="50" r="9.6" fill="#000"/>
      </g>
      <circle cx="50" cy="50" r="3.5" fill="#000"/>
    </mask>
  </defs>
  <g clip-path="url(#sq)">
    <rect width="100" height="100" fill="url(#bg)"/>
    <rect width="100" height="54" fill="url(#sh)"/>
    <circle cx="50" cy="50" r="35" fill="#e7e9e4" mask="url(#gearOuter)"/>
    <circle cx="50" cy="50" r="22" fill="#a6a5ac" mask="url(#hubMask)"/>
  </g>
  <path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.16" stroke-width="1.4"/>
</svg>"##;

/// Ghostty / LumeOS Terminal — crisp official Ghostty ghost glyph centered on
/// deep navy squircle.
const ICON_GHOSTTY: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <defs>
    <clipPath id="sq"><path d="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"/></clipPath>
    <linearGradient id="bg" x1="15%" y1="6%" x2="85%" y2="96%"><stop offset="0%" stop-color="#223e6b"/><stop offset="100%" stop-color="#101e38"/></linearGradient>
    <linearGradient id="sh" x1="0%" y1="0%" x2="0%" y2="55%"><stop offset="0%" stop-color="#ffffff" stop-opacity="0.14"/><stop offset="100%" stop-color="#ffffff" stop-opacity="0"/></linearGradient>
  </defs>
  <g clip-path="url(#sq)">
    <rect width="100" height="100" fill="url(#bg)"/>
    <rect width="100" height="54" fill="url(#sh)"/>
    <g transform="translate(50 50) scale(10.2) translate(-5.422 -5.90)">
      <path d="M5.422 3.257a2.116 2.116 0 0 0-2.116 2.117v2.458c0 .39.32.72.71.717a.7.7 0 0 0 .431-.15.43.43 0 0 1 .539 0 .7.7 0 0 0 .872 0 .43.43 0 0 1 .534-.005c.13.105.299.164.481.154a.71.71 0 0 0 .666-.715V5.374a2.117 2.117 0 0 0-2.117-2.117M4.09 4.581a.27.27 0 0 1 .157.044l.794.53a.265.265 0 0 1 0 .44l-.794.529a.265.265 0 0 1-.366-.073.265.265 0 0 1 .073-.367l.463-.31-.463-.308a.265.265 0 0 1-.073-.367.27.27 0 0 1 .209-.118m1.863.53h.793a.265.265 0 0 1 .265.264.265.265 0 0 1-.265.264h-.793a.265.265 0 0 1-.265-.264.265.265 0 0 1 .265-.265" fill="#edf2fa"/>
    </g>
  </g>
  <path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.16" stroke-width="1.4"/>
</svg>"##;

/// LumeOS Text Editor — sculpted layered pearl sheet + coral-amber stylus pen
/// on deep warm charcoal squircle.
const ICON_EDITOR: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <defs>
    <clipPath id="sq"><path d="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"/></clipPath>
    <linearGradient id="bg" x1="15%" y1="6%" x2="85%" y2="96%"><stop offset="0%" stop-color="#282632"/><stop offset="100%" stop-color="#14131a"/></linearGradient>
    <linearGradient id="sh" x1="0%" y1="0%" x2="0%" y2="55%"><stop offset="0%" stop-color="#ffffff" stop-opacity="0.14"/><stop offset="100%" stop-color="#ffffff" stop-opacity="0"/></linearGradient>
    <linearGradient id="edSheet" x1="15%" y1="0%" x2="85%" y2="100%"><stop offset="0%" stop-color="#f7f7f5"/><stop offset="100%" stop-color="#dcdde2"/></linearGradient>
    <linearGradient id="edBack" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#a2a4b2"/><stop offset="100%" stop-color="#6e7080"/></linearGradient>
    <linearGradient id="edPen" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#ff9955"/><stop offset="55%" stop-color="#f26035"/><stop offset="100%" stop-color="#c93518"/></linearGradient>
  </defs>
  <g clip-path="url(#sq)">
    <rect width="100" height="100" fill="url(#bg)"/>
    <rect width="100" height="54" fill="url(#sh)"/>
    <rect x="27" y="17" width="49" height="60" rx="12" transform="rotate(6 52 47)" fill="url(#edBack)" opacity="0.72"/>
    <rect x="22" y="19" width="51" height="62" rx="12" fill="url(#edSheet)"/>
    <rect x="31" y="31" width="22" height="4.4" rx="2.2" fill="#f06438"/>
    <rect x="31" y="42" width="33" height="3.6" rx="1.8" fill="#8b8e9c" opacity="0.62"/>
    <rect x="31" y="51.5" width="29" height="3.6" rx="1.8" fill="#8b8e9c" opacity="0.48"/>
    <rect x="31" y="61" width="19" height="3.6" rx="1.8" fill="#8b8e9c" opacity="0.36"/>
    <g transform="translate(69 61) rotate(36)">
      <rect x="-5.5" y="-21" width="11" height="31" rx="5.5" fill="url(#edPen)"/>
      <rect x="-5.5" y="-13" width="11" height="3.2" fill="#ffd4a8" opacity="0.88"/>
      <path d="M -5.2 9 L 5.2 9 L 1.4 18.2 C 0.8 19.6 -0.8 19.6 -1.4 18.2 Z" fill="#f7e7d8"/>
      <path d="M -1.8 15.2 L 1.8 15.2 L 0.6 18.4 C 0.3 19.2 -0.3 19.2 -0.6 18.4 Z" fill="#2c242b"/>
    </g>
  </g>
  <path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.16" stroke-width="1.4"/>
</svg>"##;

/// LumeOS Monitor — teal-cyan squircle + crisp live pulse wave.
const ICON_MONITOR: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <defs>
    <clipPath id="sq"><path d="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"/></clipPath>
    <linearGradient id="bg" x1="15%" y1="6%" x2="85%" y2="96%"><stop offset="0%" stop-color="#14d4b0"/><stop offset="100%" stop-color="#00877a"/></linearGradient>
    <linearGradient id="sh" x1="0%" y1="0%" x2="0%" y2="55%"><stop offset="0%" stop-color="#ffffff" stop-opacity="0.22"/><stop offset="100%" stop-color="#ffffff" stop-opacity="0"/></linearGradient>
  </defs>
  <g clip-path="url(#sq)">
    <rect width="100" height="100" fill="url(#bg)"/>
    <rect width="100" height="54" fill="url(#sh)"/>
    <path d="M18 55 L34 55 L43 32 L54 68 L63 46 L70 55 L82 55" fill="none" stroke="#ffffff" stroke-width="6" stroke-linecap="round" stroke-linejoin="round"/>
  </g>
  <path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.20" stroke-width="1.4"/>
</svg>"##;

/// LumeOS Calculator — graphite squircle + 4 tactile operator pills.
const ICON_CALC: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <defs>
    <clipPath id="sq"><path d="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"/></clipPath>
    <linearGradient id="bg" x1="15%" y1="6%" x2="85%" y2="96%"><stop offset="0%" stop-color="#343a46"/><stop offset="100%" stop-color="#1d2129"/></linearGradient>
    <linearGradient id="sh" x1="0%" y1="0%" x2="0%" y2="55%"><stop offset="0%" stop-color="#ffffff" stop-opacity="0.14"/><stop offset="100%" stop-color="#ffffff" stop-opacity="0"/></linearGradient>
  </defs>
  <g clip-path="url(#sq)">
    <rect width="100" height="100" fill="url(#bg)"/>
    <rect width="100" height="54" fill="url(#sh)"/>
    <rect x="20" y="20" width="26" height="26" rx="8" fill="#ffffff" fill-opacity="0.16"/>
    <rect x="54" y="20" width="26" height="26" rx="8" fill="#ffffff" fill-opacity="0.16"/>
    <rect x="20" y="54" width="26" height="26" rx="8" fill="#ffffff" fill-opacity="0.16"/>
    <rect x="54" y="54" width="26" height="26" rx="8" fill="#ff9500"/>
    <path d="M33 27 V39 M27 33 H39 M61 33 H73 M28 62 L38 72 M38 62 L28 72 M61 64 H73 M61 70 H73" stroke="#ffffff" stroke-width="3.6" stroke-linecap="round"/>
  </g>
  <path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.16" stroke-width="1.4"/>
</svg>"##;

/// LumeOS Calendar — clean slate squircle + coral-red header bar + crisp dots.
const ICON_CALENDAR: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <defs>
    <clipPath id="sq"><path d="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"/></clipPath>
    <linearGradient id="bg" x1="15%" y1="6%" x2="85%" y2="96%"><stop offset="0%" stop-color="#282c38"/><stop offset="100%" stop-color="#191c25"/></linearGradient>
  </defs>
  <g clip-path="url(#sq)">
    <rect width="100" height="100" fill="url(#bg)"/>
    <rect x="0" y="0" width="100" height="31" fill="#ff3b30"/>
    <rect x="24" y="45" width="14" height="12" rx="4" fill="#ffffff" fill-opacity="0.22"/>
    <rect x="43" y="45" width="14" height="12" rx="4" fill="#ffffff" fill-opacity="0.22"/>
    <rect x="62" y="45" width="14" height="12" rx="4" fill="#0a84ff"/>
    <rect x="24" y="63" width="14" height="12" rx="4" fill="#ffffff" fill-opacity="0.22"/>
    <rect x="43" y="63" width="14" height="12" rx="4" fill="#ffffff" fill-opacity="0.88"/>
    <rect x="62" y="63" width="14" height="12" rx="4" fill="#ffffff" fill-opacity="0.22"/>
  </g>
  <path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.16" stroke-width="1.4"/>
</svg>"##;

/// LumeOS Launchpad — Tahoe squircle with 3×3 vibrant rounded app tiles and
/// machined specular sheen.
const ICON_LAUNCHPAD: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <defs>
    <clipPath id="sq"><path d="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"/></clipPath>
    <linearGradient id="bg" x1="12%" y1="4%" x2="88%" y2="96%"><stop offset="0%" stop-color="#2e3342"/><stop offset="100%" stop-color="#141720"/></linearGradient>
    <linearGradient id="sh" x1="0%" y1="0%" x2="0%" y2="58%"><stop offset="0%" stop-color="#ffffff" stop-opacity="0.18"/><stop offset="100%" stop-color="#ffffff" stop-opacity="0"/></linearGradient>
    <linearGradient id="t0" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#ff6b6b"/><stop offset="100%" stop-color="#ee3b54"/></linearGradient>
    <linearGradient id="t1" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#ffb84d"/><stop offset="100%" stop-color="#f77f1e"/></linearGradient>
    <linearGradient id="t2" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#ffe066"/><stop offset="100%" stop-color="#f5b800"/></linearGradient>
    <linearGradient id="t3" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#4ee38b"/><stop offset="100%" stop-color="#18b865"/></linearGradient>
    <linearGradient id="t4" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#45d9ff"/><stop offset="100%" stop-color="#0b9be8"/></linearGradient>
    <linearGradient id="t5" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#5c9dff"/><stop offset="100%" stop-color="#2563eb"/></linearGradient>
    <linearGradient id="t6" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#8b7dff"/><stop offset="100%" stop-color="#5b46e8"/></linearGradient>
    <linearGradient id="t7" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#d27aff"/><stop offset="100%" stop-color="#9e3ae8"/></linearGradient>
    <linearGradient id="t8" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="#ff78b8"/><stop offset="100%" stop-color="#e63984"/></linearGradient>
  </defs>
  <g clip-path="url(#sq)">
    <rect width="100" height="100" fill="url(#bg)"/>
    <rect width="100" height="56" fill="url(#sh)"/>
    <g opacity="0.28" fill="#000000" transform="translate(0 1.6)">
      <rect x="19" y="19" width="17" height="17" rx="5.2"/>
      <rect x="41.5" y="19" width="17" height="17" rx="5.2"/>
      <rect x="64" y="19" width="17" height="17" rx="5.2"/>
      <rect x="19" y="41.5" width="17" height="17" rx="5.2"/>
      <rect x="41.5" y="41.5" width="17" height="17" rx="5.2"/>
      <rect x="64" y="41.5" width="17" height="17" rx="5.2"/>
      <rect x="19" y="64" width="17" height="17" rx="5.2"/>
      <rect x="41.5" y="64" width="17" height="17" rx="5.2"/>
      <rect x="64" y="64" width="17" height="17" rx="5.2"/>
    </g>
    <rect x="19" y="19" width="17" height="17" rx="5.2" fill="url(#t0)"/>
    <rect x="41.5" y="19" width="17" height="17" rx="5.2" fill="url(#t1)"/>
    <rect x="64" y="19" width="17" height="17" rx="5.2" fill="url(#t2)"/>
    <rect x="19" y="41.5" width="17" height="17" rx="5.2" fill="url(#t3)"/>
    <rect x="41.5" y="41.5" width="17" height="17" rx="5.2" fill="url(#t4)"/>
    <rect x="64" y="41.5" width="17" height="17" rx="5.2" fill="url(#t5)"/>
    <rect x="19" y="64" width="17" height="17" rx="5.2" fill="url(#t6)"/>
    <rect x="41.5" y="64" width="17" height="17" rx="5.2" fill="url(#t7)"/>
    <rect x="64" y="64" width="17" height="17" rx="5.2" fill="url(#t8)"/>
  </g>
  <path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#ffffff" stroke-opacity="0.18" stroke-width="1.4"/>
</svg>"##;

/// Crops transparent icon padding and masks a straight-alpha RGBA image into
/// the exact One UI / LumeOS superellipse squircle silhouette (matching
/// `M 50 0 C 87 0 100 13 100 50 ...`, superellipse exponent `p = 2.754`) with
/// smooth 1 px anti-aliasing and a subtle top-edge machined rim so third-party
/// app icons share the exact silhouette of our native LumeOS SVG icons.
pub fn squircle_mask_rgba(src: &[u8], w: u32, h: u32, dst_px: u32) -> Vec<u8> {
    if w == 0 || h == 0 || dst_px == 0 || src.len() < (w * h * 4) as usize {
        return src.to_vec();
    }
    let (wf, hf, df) = (w as f32, h as f32, dst_px as f32);

    // Find tight non-transparent bounding box so icons shipped with generous
    // outer padding (MacTahoe / WhiteSur / hicolor) fill the squircle evenly.
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0u32, 0u32);
    for y in 0..h {
        for x in 0..w {
            let a = src[((y * w + x) * 4 + 3) as usize];
            if a > 12 {
                if x < min_x { min_x = x; }
                if y < min_y { min_y = y; }
                if x > max_x { max_x = x; }
                if y > max_y { max_y = y; }
            }
        }
    }
    let (cx_src, cy_src, half_span) = if max_x > min_x && max_y > min_y {
        let bw = (max_x - min_x + 1) as f32;
        let bh = (max_y - min_y + 1) as f32;
        // Slight 1.06x bleed inside the tight bbox trims away any existing
        // rounded-square corners so the One UI squircle edge is crisp.
        let span = bw.max(bh) / 1.06;
        (min_x as f32 + bw * 0.5, min_y as f32 + bh * 0.5, span * 0.5)
    } else {
        (wf * 0.5, hf * 0.5, wf.min(hf) * 0.5)
    };

    const P: f32 = 2.7542;
    let inv_p = 1.0 / P;
    let px_scale = df * 0.5;
    let mut out = vec![0u8; (dst_px * dst_px * 4) as usize];

    let sample = |sx: f32, sy: f32| -> [f32; 4] {
        let sx = sx.clamp(0.0, wf - 1.0);
        let sy = sy.clamp(0.0, hf - 1.0);
        let x0 = sx.floor() as u32;
        let y0 = sy.floor() as u32;
        let x1 = (x0 + 1).min(w - 1);
        let y1 = (y0 + 1).min(h - 1);
        let fx = sx - x0 as f32;
        let fy = sy - y0 as f32;
        let at = |x: u32, y: u32| -> [f32; 4] {
            let i = ((y * w + x) * 4) as usize;
            let a = src[i + 3] as f32 / 255.0;
            // Premultiply before bilinear filtering to avoid dark fringes.
            [src[i] as f32 * a, src[i + 1] as f32 * a, src[i + 2] as f32 * a, a]
        };
        let p00 = at(x0, y0);
        let p10 = at(x1, y0);
        let p01 = at(x0, y1);
        let p11 = at(x1, y1);
        let mut res = [0.0f32; 4];
        for c in 0..4 {
            let top = p00[c] + (p10[c] - p00[c]) * fx;
            let bot = p01[c] + (p11[c] - p01[c]) * fx;
            res[c] = top + (bot - top) * fy;
        }
        if res[3] > 1e-4 {
            [res[0] / res[3], res[1] / res[3], res[2] / res[3], res[3]]
        } else {
            [0.0, 0.0, 0.0, 0.0]
        }
    };

    for y in 0..dst_px {
        let v = ((y as f32 + 0.5) / df) * 2.0 - 1.0;
        let av = v.abs().powf(P);
        for x in 0..dst_px {
            let u = ((x as f32 + 0.5) / df) * 2.0 - 1.0;
            let r = (u.abs().powf(P) + av).powf(inv_p);
            let edge_px = (1.0 - r) * px_scale;
            if edge_px <= -0.5 {
                continue;
            }
            let mask = (edge_px + 0.5).clamp(0.0, 1.0);
            let sx = cx_src + u * half_span - 0.5;
            let sy = cy_src + v * half_span - 0.5;
            let [mut rr, mut gg, mut bb, sa] = sample(sx, sy);
            // If a corner inside the squircle is transparent (e.g. a circular
            // icon like Chrome/Spotify), back it with a clean light plate so
            // the One UI squircle silhouette stays 100% uniform.
            let back = [242.0f32, 245.0, 250.0];
            if sa < 0.999 {
                let a = sa.clamp(0.0, 1.0);
                rr = rr * a + back[0] * (1.0 - a);
                gg = gg * a + back[1] * (1.0 - a);
                bb = bb * a + back[2] * (1.0 - a);
            }
            // Subtle 1.2 px machined specular rim along the perimeter.
            let rim = if edge_px >= 0.0 && edge_px <= 1.4 {
                (1.0 - (edge_px - 0.7).abs() / 0.7).clamp(0.0, 1.0) * 0.14
            } else {
                0.0
            };
            if rim > 0.0 {
                rr = rr + (255.0 - rr) * rim;
                gg = gg + (255.0 - gg) * rim;
                bb = bb + (255.0 - bb) * rim;
            }
            let i = ((y * dst_px + x) * 4) as usize;
            out[i] = rr.clamp(0.0, 255.0).round() as u8;
            out[i + 1] = gg.clamp(0.0, 255.0).round() as u8;
            out[i + 2] = bb.clamp(0.0, 255.0).round() as u8;
            out[i + 3] = (mask * 255.0).round() as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_core_lumeos_apps() {
        assert!(svg_for_class("org.lumeos.Files").is_some());
        assert!(svg_for_class("org.lumeos.Settings").is_some());
        assert!(svg_for_class("com.mitchellh.ghostty").is_some());
        assert!(svg_for_class("lume-edit.desktop").is_some());
        assert!(svg_for_class("lume-monitor").is_some());
        assert!(svg_for_class("lume-calc").is_some());
        assert!(svg_for_class("lume-launchpad").is_some());
        assert!(svg_for_class("org.lumeos.Launchpad").is_some());
        assert!(svg_for_class("org.lumeos.Mirror").is_some());
        assert!(svg_for_class("google-chrome").is_none());
    }

    #[test]
    fn cached_svg_handles_reuse_same_id() {
        let a = svg_handle_for_class("org.lumeos.Files").expect("files handle");
        let b = svg_handle_for_class("lume-files.desktop").expect("files handle alias");
        assert_eq!(a.id(), b.id());
        assert!(svg_handle_for_class("google-chrome").is_none());
    }

    #[test]
    fn squircle_mask_clears_outer_corners_and_keeps_center() {
        let src = vec![200u8; 32 * 32 * 4];
        let masked = squircle_mask_rgba(&src, 32, 32, 32);
        // Outer corner (0, 0) must be fully transparent.
        assert_eq!(masked[3], 0);
        // Center pixel (16, 16) must be fully opaque.
        assert_eq!(masked[(16 * 32 + 16) * 4 + 3], 255);
    }
}
