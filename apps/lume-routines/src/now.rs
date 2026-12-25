// SPDX-License-Identifier: GPL-3.0-only
//! How this PC's routines are now, as the engine tells it. The phone's are of
//! `lume_routines::state`; here is what each of them does, in a sentence.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Pc {
    pub v: u32,
    /// Not when its routines could not be read: the list with it is empty.
    #[serde(default = "yes")]
    pub available: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub routines: Vec<Now>,
    /// Whether the bar's clock counts to 24: read as the rest comes, not written there.
    #[serde(skip, default = "yes")]
    pub h24: bool,
}

impl Default for Pc {
    fn default() -> Pc {
        Pc { v: 0, available: true, paused: false, routines: Vec::new(), h24: true }
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Now {
    pub id: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// A code of the engine's.
    #[serde(default)]
    pub error: Option<String>,
    /// It started too often: until then it does nothing.
    #[serde(default)]
    pub resting_until_ms: Option<u64>,
}

impl Pc {
    pub fn of(&self, id: &str) -> Option<&Now> {
        self.routines.iter().find(|r| r.id == id)
    }
}

/// What a routine the phone comes with does; nothing of one it was given.
pub fn own(id: &str) -> &'static str {
    match id {
        "screen_off_airplane" => "When the phone’s screen goes off → Airplane mode, until it lights up",
        "screen_off_power_save" => "When the phone’s screen goes off → Battery saver, until it lights up",
        "apps_faster" => "When an app is in front → effects at 0.3×, until the home screen",
        "theme_wallpaper" => "When the theme changes → the light or the dark wallpaper",
        _ => "",
    }
}

/// For how long, with `now` and `since` in milliseconds.
pub fn lasting(since: u64, now: u64) -> String {
    let minutes = now.saturating_sub(since) / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, 0) => "Just now".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_contracts_state_is_read() {
        let pc: Pc = serde_json::from_str(include_str!("../tests/contrato/state-pc.json")).unwrap();
        assert!(pc.of("r-7f3a90c2").is_some_and(|r| r.active && r.since_ms.is_some() && r.error.is_none()));
        assert!(pc.of("another").is_none() && pc.available);
    }

    #[test]
    fn time_is_said_short() {
        let said = |minutes: u64| lasting(1_000, 1_000 + minutes * 60_000);
        assert_eq!([said(0), said(12), said(60), said(125)], ["Just now", "12 min", "1 h", "2 h 5 min"]);
        assert_eq!(lasting(5_000, 0), "Just now");
    }
}
