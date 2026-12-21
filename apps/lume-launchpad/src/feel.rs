// SPDX-License-Identifier: GPL-3.0-or-later
//! How the Launchpad moves: the code's own numbers, or those of `[launchpad]`
//! in `tuning.toml` (see `lume_ui::tuning`), read again when the file changes.
//!
//! ```toml
//! [launchpad.open]     # the compositor bringing it in
//! time = 0.36          # seconds until it is at rest (a spring: within 1 % of it)
//! curve = "settle"     # spring | settle | out_quad | in_out_quad | linear
//! zoom = 0.025         # how much bigger it starts, around the center
//! [launchpad.close]    # and taking it out
//! time = 0.22
//! curve = "settle"
//! zoom = 0.025
//! [launchpad.page]     # a page sliding into place
//! time = 0.38
//! [launchpad.folder]   # a folder growing out of its tile, and back
//! open = 0.34
//! close = 0.27
//! ```
//!
//! Those are also the code's own numbers: the "Macia" look Gabriel chose on
//! 21/12 (F60). Before it, springs of 301 and 221 ms with a zoom of 5 %, pages
//! at 316 ms and folders at 289 and 246 ms.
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
        let travel = |ms: u64| Travel { time: Duration::from_millis(ms), curve: Curve::Settle, zoom: 0.025 };
        Feel {
            open: travel(360),
            close: travel(220),
            page_omega: SETTLED / 0.38,
            folder_open_omega: SETTLED / 0.34,
            folder_close_omega: SETTLED / 0.27,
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
    fn without_the_file_it_moves_as_chosen() {
        let feel = feel("[island]\nstretch = 2\n");
        assert_eq!(feel, Feel::default());
        // «B · Macia» (F60): settle, 2.5 % of zoom, a little longer.
        for (travel, ms) in [(feel.open, 360), (feel.close, 220)] {
            assert_eq!(travel.time, Duration::from_millis(ms));
            assert_eq!(travel.curve, Curve::Settle);
            assert_eq!(travel.zoom, 0.025);
        }
        for (omega, seconds) in [(feel.page_omega, 0.38), (feel.folder_open_omega, 0.34), (feel.folder_close_omega, 0.27)] {
            assert!((SETTLED / omega - seconds).abs() < 1e-4, "{omega}");
        }
    }

    #[test]
    fn the_file_of_the_choice_is_the_default() {
        // What the page of the proposal (http://127.0.0.1:4792/) prints for B.
        let written = feel(
            "[launchpad.open]\ntime = 0.36\ncurve = \"settle\"\nzoom = 0.025\n\
             [launchpad.close]\ntime = 0.22\ncurve = \"settle\"\nzoom = 0.025\n\
             [launchpad.page]\ntime = 0.38\n[launchpad.folder]\nopen = 0.34\nclose = 0.27\n",
        );
        let default = Feel::default();
        for (a, b) in [(written.open, default.open), (written.close, default.close)] {
            assert!(a.time.abs_diff(b.time) < Duration::from_micros(50), "{a:?} {b:?}");
            assert_eq!((a.curve, a.zoom), (b.curve, b.zoom));
        }
        for (a, b) in [
            (written.page_omega, default.page_omega),
            (written.folder_open_omega, default.folder_open_omega),
            (written.folder_close_omega, default.folder_close_omega),
        ] {
            assert!((a - b).abs() < 1e-3, "{a} {b}");
        }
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
        // Never under the motion floor, and an unknown curve leaves the default one.
        assert_eq!(feel.close.time, Duration::from_secs_f32(FLOOR));
        assert_eq!(feel.close.curve, Feel::default().close.curve);
        assert_eq!(feel.close.zoom, Feel::default().close.zoom);
        assert!((feel.page_omega - SETTLED / 0.5).abs() < 1e-3);
        assert!((feel.folder_open_omega - 20.0).abs() < 1e-3);
        assert_eq!(feel.folder_close_omega, Feel::default().folder_close_omega);
    }

    /// Pages and folders as the mockup B was chosen from (`plano/relatorios/launchpad-f60/index.html`,
    /// its `Glide` run in node by `bancada/f60/tabela-maquete.py`): from 0 to 1, one value per 1/60 s,
    /// until the mockup calls it arrived.
    #[test]
    fn pages_and_folders_move_as_their_mockup() {
        const PAGE: [f32; 40] = [
            0.03500688489532611,
            0.11615889777622312,
            0.21790381856280028,
            0.32465556019420816,
            0.42738929788248725,
            0.5213209296213419,
            0.604340293006733,
            0.6759653884300918,
            0.736654353864604,
            0.787361172517461,
            0.8292558725023699,
            0.8635544602933082,
            0.8914209993267531,
            0.9139162342210321,
            0.9319754914244924,
            0.946404342176925,
            0.9578844630170371,
            0.966984817770732,
            0.9741750979227533,
            0.9798395663929664,
            0.9842902429144239,
            0.9877788799984019,
            0.9905074989331402,
            0.9926374489659991,
            0.9942970633589927,
            0.9955880430431802,
            0.9965907221083642,
            0.997368372650407,
            0.9979706982783624,
            0.9984366514618618,
            0.998796693382671,
            0.9990745981546001,
            0.9992888873904383,
            0.9994539667337299,
            0.9995810233806321,
            0.9996787328159835,
            0.9997538138766618,
            0.9998114636698024,
            0.9998556976242066,
            0.9998896148492857,
        ];
        const FOLDER_OPEN: [f32; 38] = [
            0.04276642352094562,
            0.138957232274442,
            0.2555859389762277,
            0.37387140749713743,
            0.48389075106352786,
            0.5811068878322805,
            0.6641418244226589,
            0.733371504320584,
            0.7900575908921393,
            0.8358262958385168,
            0.8723684317553053,
            0.9012779928842859,
            0.9239754426378339,
            0.9416810998630745,
            0.9554167075660811,
            0.9660215786671263,
            0.9741750979227533,
            0.9804208019347913,
            0.9851894235052664,
            0.9888196171215666,
            0.9915758753192149,
            0.993663597068405,
            0.9952415077494209,
            0.9964317392217317,
            0.997327911494551,
            0.9980015483586379,
            0.9985071289140313,
            0.998886037755044,
            0.9991696358616484,
            0.9993816358741224,
            0.9995399312377836,
            0.9996579993348166,
            0.9997459741312774,
            0.9998114636698023,
            0.9998601713902404,
            0.9998963671815269,
            0.999923243703848,
            0.9999431853716488,
        ];
        const FOLDER_CLOSE: [f32; 30] = [
            0.06421955811891344,
            0.1983252174005521,
            0.34805439165505414,
            0.48773557332974726,
            0.607195613024847,
            0.7042393539633416,
            0.7804344872005732,
            0.8388291220437666,
            0.8827788837378466,
            0.9153954299064081,
            0.9393310866478912,
            0.9567359114224518,
            0.9692955720678188,
            0.9783005453770927,
            0.9847212885081277,
            0.9892775415811943,
            0.9924972083644498,
            0.9947639876910166,
            0.9963546631465685,
            0.9974676202368241,
            0.9982442742969613,
            0.9987849523131425,
            0.9991605356146569,
            0.9994209185486945,
            0.99960110799332,
            0.9997255938555402,
            0.9998114636698023,
            0.9998706117355035,
            0.9999112995618121,
            0.9999392540882202,
        ];

        let feel = Feel::default();
        for (table, omega) in [
            (&PAGE[..], feel.page_omega),
            (&FOLDER_OPEN[..], feel.folder_open_omega),
            (&FOLDER_CLOSE[..], feel.folder_close_omega),
        ] {
            let (mut x, mut v) = (-1.0, 0.0);
            for (n, &mockup) in table.iter().enumerate() {
                (x, v) = lume_ui::pace::critically_damped(x, v, omega, 1.0 / 60.0);
                assert!((1.0 + x - mockup).abs() < 2e-5, "ω {omega}, frame {}: {} vs {mockup}", n + 1, 1.0 + x);
                assert!(1.0 + x <= 1.0, "past the target");
            }
        }
    }
}
