// SPDX-License-Identifier: GPL-3.0-or-later
//! Which routines are shown and in what order, and what was asked of them.

use std::collections::HashMap;

use crate::ask::End;
use crate::state::{Device, Routine, State};
use crate::words::{Asked, is_shown};

/// How many are shown until others are chosen.
pub const FIRST: usize = 4;

/// A routine as it is told of in the settings: `<device>/<id>`.
pub fn key(d: &Device, r: &Routine) -> String {
    format!("{}/{}", d.id, r.id)
}

pub fn find<'a>(state: &'a State, key: &str) -> Option<(&'a Device, &'a Routine)> {
    let (device, id) = key.split_once('/')?;
    let d = state.device(device)?;
    Some((d, d.routines.iter().find(|r| r.id == id)?))
}

/// The keys shown, and those that can be put back: the ones in `order` first
/// and then the others, as the devices have them. One neither put anywhere
/// nor taken away is shown while it is of the [`FIRST`].
pub fn pick(state: &State, order: &[String], hidden: &[String]) -> (Vec<String>, Vec<String>) {
    let known: Vec<String> =
        state.devices.iter().filter(|d| is_shown(d)).flat_map(|d| d.routines.iter().map(move |r| key(d, r))).collect();
    let first = &known[..known.len().min(FIRST)];
    let mut all: Vec<&String> = order.iter().filter(|k| known.contains(k)).collect();
    all.extend(known.iter().filter(|k| !order.contains(k)));
    let (shown, away): (Vec<&String>, Vec<&String>) =
        all.into_iter().partition(|k| !hidden.contains(k) && (order.contains(k) || first.contains(k)));
    (shown.into_iter().cloned().collect(), away.into_iter().cloned().collect())
}

/// What was asked and has no answer yet, or failed a moment ago.
#[derive(Debug, Clone, Default)]
pub struct Asks {
    of: HashMap<String, (Asked, u64)>,
    seq: u64,
}

impl Asks {
    pub fn get(&self, key: &str) -> Option<Asked> {
        self.of.get(key).map(|(asked, _)| *asked)
    }

    /// One is asked: the number its end is told with.
    pub fn go(&mut self, key: &str) -> u64 {
        self.put(key, Asked::Going)
    }

    /// Ask `n` ended. If it failed, that is said until [`Asks::rest`], with
    /// the number this returns; one of a device never paired says so until it
    /// is pressed ([`Asks::forget`]).
    pub fn end(&mut self, key: &str, n: u64, end: End) -> Option<u64> {
        if self.of.get(key).is_none_or(|(_, at)| *at != n) {
            return None;
        }
        self.of.remove(key);
        match end {
            End::Done => None,
            End::Failed => Some(self.put(key, Asked::Failed)),
            End::Unpaired => {
                self.put(key, Asked::Unpaired);
                None
            }
        }
    }

    pub fn forget(&mut self, key: &str) {
        self.of.remove(key);
    }

    pub fn rest(&mut self, key: &str, n: u64) {
        if self.of.get(key).is_some_and(|(_, at)| *at == n) {
            self.of.remove(key);
        }
    }

    fn put(&mut self, key: &str, asked: Asked) -> u64 {
        self.seq += 1;
        self.of.insert(key.to_string(), (asked, self.seq));
        self.seq
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::parse;

    fn state() -> State {
        let s22 = parse("s22", include_str!("../tests/state-s22.json")).unwrap();
        let tab = Device { id: "tab".into(), ..s22.clone() };
        State { devices: vec![s22, tab] }
    }

    #[test]
    fn the_first_four_are_shown_until_others_are_chosen() {
        let (shown, away) = pick(&state(), &[], &[]);
        assert_eq!(shown, ["s22/screen_off_airplane", "s22/screen_off_power_save", "s22/apps_faster", "s22/theme_wallpaper"]);
        assert_eq!(away.len(), 4);
        // The order that was put, one of the other device's, and one taken away.
        let order = ["tab/apps_faster", "gone/apps_faster", "s22/theme_wallpaper"].map(String::from);
        let hidden = ["s22/apps_faster".to_string()];
        let (shown, away) = pick(&state(), &order, &hidden);
        assert_eq!(shown, ["tab/apps_faster", "s22/theme_wallpaper", "s22/screen_off_airplane", "s22/screen_off_power_save"]);
        assert!(away.contains(&"s22/apps_faster".to_string()));
    }

    #[test]
    fn an_answer_that_is_late_changes_nothing() {
        let mut asks = Asks::default();
        let first = asks.go("s22/a");
        let failed = asks.end("s22/a", first, End::Failed).unwrap();
        assert_eq!(asks.get("s22/a"), Some(Asked::Failed));
        let second = asks.go("s22/a");
        asks.rest("s22/a", failed);
        assert_eq!(asks.end("s22/a", first, End::Done), None);
        assert_eq!(asks.get("s22/a"), Some(Asked::Going));
        assert_eq!(asks.end("s22/a", second, End::Done), None);
        assert_eq!(asks.get("s22/a"), None);
    }
}
