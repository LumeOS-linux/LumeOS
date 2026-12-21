// SPDX-License-Identifier: GPL-3.0-or-later
//! How the Launchpad moves: the code's own numbers, or those of `[launchpad]`
//! in `tuning.toml` (see `lume_ui::tuning`), read again when the file changes.
//!
//! ```toml
//! [launchpad.open]     # the compositor bringing it in
//! time = 0.30          # seconds until it is within 1 % of rest
//! curve = "spring"     # spring | settle | out_quad | in_out_quad | linear
//! zoom = 0.05          # how much bigger it starts, around the center
//! [launchpad.close]    # and taking it out
//! time = 0.22
//! curve = "spring"
//! zoom = 0.05
//! [launchpad.page]     # a page sliding into place
//! time = 0.32
//! [launchpad.folder]   # a folder growing out of its tile, and back
//! open = 0.29
//! close = 0.25
//! ```
//!
//! None of them overshoots, and none takes less than the motion floor.

use std::cell::Cell;
use std::time::Duration;

use cosmic::iced::platform_specific::shell::commands::motion::Curve;
use lume_ui::tuning::{self, Section};

/// `omega * seconds` at which a critically damped spring counts as arrived.
pub const SETTLED: f32 = 6.64;
/// No motion is quicker than this.
const FLOOR: f32 = 0.07;
/// Nor slower: past it, it is no longer a motion but a wait.
const CEILING: f32 = 2.0;

/// One way in or out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Travel {
    pub time: Duration,
    pub curve: Curve,
    /// How much bigger than at rest it is when away.
    pub zoom: f32,
}

impl Travel {
    /// The natural frequency of a critically damped spring that takes as long.
    pub fn omega(&self) -> f32 {
        SETTLED / self.time.as_secs_f32()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Feel {
    pub open: Travel,
    pub close: Travel,
    /// Natural frequencies (rad/s) of the critically damped springs.
    pub page_omega: f32,
    pub folder_open_omega: f32,
    pub folder_close_omega: f32,
}

impl Default for Feel {
    fn default() -> Self {
        let travel = |omega: f32| Travel {
            time: Duration::from_millis((SETTLED * 1000.0 / omega) as u64),
            curve: Curve::Spring,
            zoom: 0.05,
        };
        Feel {
            open: travel(22.0),
            close: travel(30.0),
            page_omega: 21.0,
            folder_open_omega: 23.0,
            folder_close_omega: 27.0,
        }
    }
}

fn seconds(section: &Section, key: &str) -> Option<f32> {
    section.num(key).filter(|s| s.is_finite()).map(|s| s.clamp(FLOOR, CEILING))
}

fn curve(name: &str) -> Option<Curve> {
    Some(match name {
        "spring" => Curve::Spring,
        "settle" => Curve::Settle,
        "out_quad" => Curve::OutQuad,
        "in_out_quad" => Curve::InOutQuad,
        "linear" => Curve::Linear,
        _ => return None,
    })
}

impl Feel {
    /// The code's numbers, with what `section` changes of them.
    pub fn of(section: &Section) -> Self {
        let mut feel = Feel::default();
        for (key, travel) in [("open", &mut feel.open), ("close", &mut feel.close)] {
            let part = section.sub(key);
            if let Some(time) = seconds(&part, "time") {
                travel.time = Duration::from_secs_f32(time);
            }
            if let Some(found) = part.str("curve").and_then(curve) {
                travel.curve = found;
            }
            if let Some(zoom) = part.num("zoom") {
                travel.zoom = zoom.clamp(0.0, 0.25);
            }
        }
        let omega = |key: &str, default: f32| seconds(section, key).map_or(default, |s| SETTLED / s);
        feel.page_omega = omega("page.time", feel.page_omega);
        feel.folder_open_omega = omega("folder.open", feel.folder_open_omega);
        feel.folder_close_omega = omega("folder.close", feel.folder_close_omega);
        feel
    }
}

thread_local! {
    static NOW: Cell<Option<(u64, Feel)>> = const { Cell::new(None) };
}

/// How it moves now. The file is read again only after it changed.
pub fn now() -> Feel {
    let generation = tuning::generation();
    NOW.with(|cell| match cell.get() {
        Some((seen, feel)) if seen == generation => feel,
        _ => {
            let feel = Feel::of(&tuning::section("launchpad"));
            cell.set(Some((generation, feel)));
            feel
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feel(text: &str) -> Feel {
        Feel::of(&Section::of(tuning::parse(text).unwrap(), "launchpad"))
    }

    #[test]
    fn without_the_file_it_moves_as_it_always_did() {
        let feel = feel("[island]\nstretch = 2\n");
        assert_eq!(feel, Feel::default());
        assert_eq!(feel.open.time, Duration::from_millis(301));
        assert_eq!(feel.close.time, Duration::from_millis(221));
        assert!((feel.open.omega() - 22.0).abs() < 0.1);
    }

    #[test]
    fn reads_each_motion_and_keeps_them_in_bounds() {
        let feel = feel(
            "[launchpad.open]\ntime = 0.4\ncurve = \"settle\"\nzoom = 0.02\n\
             [launchpad.close]\ntime = 0.01\ncurve = \"bounce\"\n\
             [launchpad.page]\ntime = 0.5\n[launchpad.folder]\nopen = 0.332\n",
        );
        assert_eq!(feel.open.time, Duration::from_secs_f32(0.4));
        assert_eq!(feel.open.curve, Curve::Settle);
        assert_eq!(feel.open.zoom, 0.02);
        // Never under the motion floor, and an unknown curve leaves the spring.
        assert_eq!(feel.close.time, Duration::from_secs_f32(FLOOR));
        assert_eq!(feel.close.curve, Curve::Spring);
        assert_eq!(feel.close.zoom, 0.05);
        assert!((feel.page_omega - SETTLED / 0.5).abs() < 1e-3);
        assert!((feel.folder_open_omega - 20.0).abs() < 1e-3);
        assert_eq!(feel.folder_close_omega, 27.0);
    }
}
