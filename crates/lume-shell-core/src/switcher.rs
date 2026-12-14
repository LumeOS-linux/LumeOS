// SPDX-License-Identifier: GPL-3.0-or-later
//! Dual window switcher configuration (`Alt+Tab` and `Super+Tab`) shared
//! between `lume-bar` (live overlay) and `lume-settings` (Window Switcher
//! studio page).

use std::path::Path;

use lume_settings_core::store::{self, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Which shortcut invoked the switcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SwitcherSlot {
    #[default]
    AltTab,
    SuperTab,
}

impl SwitcherSlot {
    pub fn store_key(self) -> &'static str {
        match self {
            Self::AltTab => "switcher_alt_tab",
            Self::SuperTab => "switcher_super_tab",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AltTab => "Alt + Tab",
            Self::SuperTab => "Super + Tab",
        }
    }
}

/// Visual layout for a window switcher profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitcherStyle {
    /// Live window thumbnails with workspace pills and hover quick actions.
    #[default]
    TahoeCards,
    /// Minimal frosted-glass app icon capsule (macOS Cmd+Tab feel).
    MacosIcons,
    /// Vertical Spotlight-like list with full titles and a side preview card.
    SpotlightList,
    /// Horizontal strip enlarging the focused window in the center.
    CoverStrip,
}

impl SwitcherStyle {
    pub const ALL: [Self; 4] = [
        Self::TahoeCards,
        Self::MacosIcons,
        Self::SpotlightList,
        Self::CoverStrip,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::TahoeCards => "Tahoe Cards",
            Self::MacosIcons => "macOS Icons",
            Self::SpotlightList => "Spotlight List",
            Self::CoverStrip => "Cover Strip",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::TahoeCards => "Live thumbs + actions",
            Self::MacosIcons => "Minimal app capsule",
            Self::SpotlightList => "Titles + side preview",
            Self::CoverStrip => "Hero focused center",
        }
    }
}

/// Which windows are included when cycling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitcherScope {
    #[default]
    CurrentWorkspace,
    AllWorkspaces,
    FocusedMonitor,
}

impl SwitcherScope {
    pub const ALL: [Self; 3] = [Self::CurrentWorkspace, Self::AllWorkspaces, Self::FocusedMonitor];
    pub const LABELS: [&'static str; 3] = [
        "Current Workspace",
        "All Workspaces (with WS badge)",
        "Focused Monitor Only",
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&s| s == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::CurrentWorkspace)
    }
}

/// Which display renders the switcher overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitcherMonitor {
    #[default]
    Active,
    Primary,
    All,
}

impl SwitcherMonitor {
    pub const ALL: [Self; 3] = [Self::Active, Self::Primary, Self::All];
    pub const LABELS: [&'static str; 3] = [
        "Active Display (where cursor is)",
        "Primary Display",
        "All Displays",
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&m| m == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Active)
    }
}

/// What `Super + Tab` triggers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuperTabAction {
    #[default]
    Switcher,
    Overview,
}

impl SuperTabAction {
    pub const ALL: [Self; 2] = [Self::Switcher, Self::Overview];
    pub const LABELS: [&'static str; 2] = ["Window Switcher (Super + Tab)", "Desktop Overview"];

    pub fn from_key(s: &str) -> Self {
        match s {
            "overview" => Self::Overview,
            _ => Self::Switcher,
        }
    }

    pub fn as_key(self) -> &'static str {
        match self {
            Self::Switcher => "switcher",
            Self::Overview => "overview",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&a| a == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Switcher)
    }
}

/// Per-shortcut switcher profile (independent for `Alt+Tab` and `Super+Tab`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SwitcherProfile {
    pub style: SwitcherStyle,
    pub scope: SwitcherScope,
    pub group_by_app: bool,
    pub include_minimized: bool,
    pub quick_actions: bool,
    pub monitor: SwitcherMonitor,
    /// Backdrop scrim opacity percentage (`0..=60`).
    pub scrim_pct: u8,
    /// Quick-tap delay (ms, `0..=250`) before rendering the overlay.
    pub tap_delay_ms: u16,
}

impl Default for SwitcherProfile {
    fn default() -> Self {
        Self::default_alt_tab()
    }
}

impl SwitcherProfile {
    /// Default for `Alt + Tab`: Tahoe live cards of the current workspace.
    pub fn default_alt_tab() -> Self {
        Self {
            style: SwitcherStyle::TahoeCards,
            scope: SwitcherScope::CurrentWorkspace,
            group_by_app: false,
            include_minimized: true,
            quick_actions: true,
            monitor: SwitcherMonitor::Active,
            scrim_pct: 28,
            tap_delay_ms: 110,
        }
    }

    /// Default for `Super + Tab`: macOS icon capsule across all workspaces, grouped by app.
    pub fn default_super_tab() -> Self {
        Self {
            style: SwitcherStyle::MacosIcons,
            scope: SwitcherScope::AllWorkspaces,
            group_by_app: true,
            include_minimized: false,
            quick_actions: true,
            monitor: SwitcherMonitor::Active,
            scrim_pct: 24,
            tap_delay_ms: 90,
        }
    }

    pub fn clamped(mut self) -> Self {
        self.scrim_pct = self.scrim_pct.min(60);
        self.tap_delay_ms = self.tap_delay_ms.min(250);
        self
    }

    pub fn scrim_alpha(&self) -> f32 {
        (f32::from(self.scrim_pct.min(60)) / 100.0).clamp(0.0, 0.60)
    }
}

/// Complete switcher configuration for both `Alt+Tab` and `Super+Tab`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitcherConfig {
    pub alt_tab: SwitcherProfile,
    pub super_tab: SwitcherProfile,
    pub super_tab_action: SuperTabAction,
}

impl Default for SwitcherConfig {
    fn default() -> Self {
        Self {
            alt_tab: SwitcherProfile::default_alt_tab(),
            super_tab: SwitcherProfile::default_super_tab(),
            super_tab_action: SuperTabAction::Switcher,
        }
    }
}

impl SwitcherConfig {
    pub fn read() -> Self {
        Self::read_at(&store::default_path())
    }

    pub fn read_at(path: &Path) -> Self {
        let s = Store::open(path);
        Self::from_store(&s)
    }

    pub fn from_store(s: &Store) -> Self {
        let alt_tab = s
            .get(SwitcherSlot::AltTab.store_key())
            .and_then(|v| serde_json::from_value::<SwitcherProfile>(v.clone()).ok())
            .unwrap_or_else(SwitcherProfile::default_alt_tab)
            .clamped();
        let super_tab = s
            .get(SwitcherSlot::SuperTab.store_key())
            .and_then(|v| serde_json::from_value::<SwitcherProfile>(v.clone()).ok())
            .unwrap_or_else(SwitcherProfile::default_super_tab)
            .clamped();
        let super_tab_action = SuperTabAction::from_key(s.str("super_tab_action", "switcher"));
        Self { alt_tab, super_tab, super_tab_action }
    }

    pub fn profile(&self, slot: SwitcherSlot) -> &SwitcherProfile {
        match slot {
            SwitcherSlot::AltTab => &self.alt_tab,
            SwitcherSlot::SuperTab => &self.super_tab,
        }
    }

    pub fn profile_mut(&mut self, slot: SwitcherSlot) -> &mut SwitcherProfile {
        match slot {
            SwitcherSlot::AltTab => &mut self.alt_tab,
            SwitcherSlot::SuperTab => &mut self.super_tab,
        }
    }

    pub fn save_profile(store: &mut Store, slot: SwitcherSlot, profile: &SwitcherProfile) {
        if let Ok(val) = serde_json::to_value(profile.clone().clamped()) {
            let _ = store.set(slot.store_key(), val);
        }
    }

    pub fn save_super_tab_action(store: &mut Store, action: SuperTabAction) {
        let _ = store.set("super_tab_action", Value::String(action.as_key().to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn defaults_differentiate_alt_tab_and_super_tab() {
        let cfg = SwitcherConfig::default();
        assert_eq!(cfg.alt_tab.style, SwitcherStyle::TahoeCards);
        assert_eq!(cfg.alt_tab.scope, SwitcherScope::CurrentWorkspace);
        assert!(!cfg.alt_tab.group_by_app);

        assert_eq!(cfg.super_tab.style, SwitcherStyle::MacosIcons);
        assert_eq!(cfg.super_tab.scope, SwitcherScope::AllWorkspaces);
        assert!(cfg.super_tab.group_by_app);
        assert_eq!(cfg.super_tab_action, SuperTabAction::Switcher);
    }

    #[test]
    fn roundtrip_profiles_in_store() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("lume-switcher-test-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, "{}").unwrap();

        let mut store = Store::open(&path);
        let mut alt = SwitcherProfile::default_alt_tab();
        alt.style = SwitcherStyle::SpotlightList;
        alt.scrim_pct = 99; // clamped to 60
        alt.tap_delay_ms = 500; // clamped to 250
        SwitcherConfig::save_profile(&mut store, SwitcherSlot::AltTab, &alt);
        SwitcherConfig::save_super_tab_action(&mut store, SuperTabAction::Overview);

        let loaded = SwitcherConfig::read_at(&path);
        assert_eq!(loaded.alt_tab.style, SwitcherStyle::SpotlightList);
        assert_eq!(loaded.alt_tab.scrim_pct, 60);
        assert_eq!(loaded.alt_tab.tap_delay_ms, 250);
        assert_eq!(loaded.super_tab.style, SwitcherStyle::MacosIcons);
        assert_eq!(loaded.super_tab_action, SuperTabAction::Overview);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
