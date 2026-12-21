// SPDX-License-Identifier: GPL-3.0-only
//! The widgets: what each one is, its sizes, and what it shows. How they
//! look (macOS Tahoe's Liquid Glass, as an SVG each) is `glass.rs`; the
//! glass behind them is the compositor's.
//!
//! The data comes from where the bar gets it: the clock ticks at the turn of
//! the minute, the system widget reads `lume_shell_core::system`, the
//! sampler of the bar's load pill, the batteries UPower. None of them uses
//! the network.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use chrono::{Datelike, Local, Timelike};
use cosmic::Element;
use cosmic::iced::Size;
use cosmic::iced::widget::stack;
use cosmic::widget::{self, svg};
use lume_shell_core::system;
use lume_ui::palette::Palette;
use serde::{Deserialize, Serialize};

use crate::glass;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Clock,
    Calendar,
    System,
    Battery,
}

/// The side of a small widget, and the room between two, logical px.
const S: f32 = glass::A.s as f32;
const GAP: f32 = glass::A.gap as f32;

/// A widget's size: small, medium, large (macOS's three).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Span {
    S,
    M,
    L,
}

impl Span {
    pub fn size(self) -> Size {
        match self {
            // A grid of S cells (macOS's proportions): M two wide, L two by two.
            Span::S => Size::new(S, S),
            Span::M => Size::new(2.0 * S + GAP, S),
            Span::L => Size::new(2.0 * S + GAP, 2.0 * S + GAP),
        }
    }

    pub fn name(self, pt: bool) -> &'static str {
        match (self, pt) {
            (Span::S, true) => "Pequeno",
            (Span::M, true) => "Médio",
            (Span::L, true) => "Grande",
            (Span::S, false) => "Small",
            (Span::M, false) => "Medium",
            (Span::L, false) => "Large",
        }
    }
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Clock, Kind::Calendar, Kind::System, Kind::Battery];

    pub fn spans(self) -> &'static [Span] {
        match self {
            Kind::Clock => &[Span::S, Span::M],
            Kind::Calendar => &[Span::S, Span::M, Span::L],
            Kind::System | Kind::Battery => &[Span::S, Span::M],
        }
    }

    pub fn name(self, pt: bool) -> &'static str {
        match (self, pt) {
            (Kind::Clock, true) => "Relógio",
            (Kind::Calendar, true) => "Calendário",
            (Kind::System, true) => "Sistema",
            (Kind::Battery, true) => "Baterias",
            (Kind::Clock, false) => "Clock",
            (Kind::Calendar, false) => "Calendar",
            (Kind::System, false) => "System",
            (Kind::Battery, false) => "Batteries",
        }
    }
}

/// What the system widget shows of the sampler's state: nothing else in it
/// (the fan, the recording, the clipboard sync) wakes the desktop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Load {
    pub cpu: u8,
    pub mem: u8,
    pub gpu: Option<u8>,
}

impl Load {
    pub fn of(s: &system::State) -> Load {
        Load { cpu: s.cpu, mem: s.mem, gpu: s.gpu }
    }
}

/// The batteries shown: the machine's own, and its peripherals'.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Batteries {
    pub own: Option<glass::Own>,
    pub devices: Vec<glass::Cell>,
}

impl Batteries {
    pub fn of(power: &lume_shell_core::power::State, peripherals: &[lume_shell_core::power::Peripheral]) -> Batteries {
        use lume_shell_core::power::PeripheralKind as P;
        let own = power.present.then(|| glass::Own {
            pct: (power.level * 100.0).round().clamp(0.0, 100.0) as u8,
            charging: power.charging,
            full: power.full,
        });
        let devices = peripherals
            .iter()
            .map(|p| glass::Cell {
                device: match p.kind {
                    P::Mouse => glass::Device::Mouse,
                    P::Keyboard => glass::Device::Keyboard,
                    P::Headset => glass::Device::Headset,
                    P::Other => glass::Device::Other,
                },
                pct: p.percent,
            })
            .collect();
        Batteries { own, devices }
    }
}

/// What the widgets show now.
pub struct Data<'a> {
    pub now: chrono::DateTime<Local>,
    pub system: &'a Load,
    /// The CPU over the last minutes, oldest first, and how many minutes.
    pub history: &'a [u8],
    pub history_min: u32,
    pub batteries: &'a Batteries,
    pub palette: Palette,
    /// Dates and words in Portuguese (the bar's rule: `LC_TIME`).
    pub pt: bool,
}

impl Data<'_> {
    fn shown(&self) -> glass::Shown {
        glass::Shown {
            year: self.now.year(),
            month0: self.now.month0(),
            day: self.now.day(),
            weekday: self.now.weekday().num_days_from_sunday(),
            hour: self.now.hour(),
            minute: self.now.minute(),
            cpu: self.system.cpu,
            mem: self.system.mem,
            gpu: self.system.gpu,
            history: self.history.to_vec(),
            history_min: self.history_min,
            own: self.batteries.own,
            devices: self.batteries.devices.clone(),
            // No calendar source yet: the day shows that it has none.
            events: Vec::new(),
        }
    }
}

fn what(kind: Kind) -> glass::What {
    match kind {
        Kind::Clock => glass::What::Clock,
        Kind::Calendar => glass::What::Calendar,
        Kind::System => glass::What::System,
        Kind::Battery => glass::What::Battery,
    }
}

thread_local! {
    /// The SVGs drawn, by what they show: the same bytes, the same handle,
    /// so a view built again rasterizes nothing new.
    static DRAWN: RefCell<HashMap<u64, svg::Handle>> = RefCell::new(HashMap::new());
}

fn drawn(key: impl Hash, draw: impl FnOnce() -> String) -> svg::Handle {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    let key = h.finish();
    DRAWN.with_borrow_mut(|m| {
        if let Some(handle) = m.get(&key) {
            return handle.clone();
        }
        if m.len() > 64 {
            m.clear();
        }
        let handle = svg::Handle::from_memory(draw().into_bytes());
        m.insert(key, handle.clone());
        handle
    })
}

/// The room around a card for its shadow: a widget's view is that much
/// larger than its card on every side, the card at (`MARGIN`, `MARGIN`).
pub const MARGIN: f32 = glass::MARGIN as f32;

/// The widget: its card and its content, `MARGIN` larger than the card on
/// every side.
pub fn view<'a, M: Clone + 'static>(kind: Kind, span: Span, d: &Data) -> Element<'a, M> {
    let size = span.size();
    let (w, h) = (f64::from(size.width), f64::from(size.height));
    let dark = d.palette.dark;
    let card = drawn(("card", w as u32, h as u32, dark), || glass::card(w, h, &glass::A, dark));
    let shown = d.shown();
    let content = drawn(("content", kind, span, dark, d.pt, &shown), || glass::content(what(kind), w, h, &glass::A, &shown, dark, d.pt));
    let (vw, vh) = (size.width + 2.0 * MARGIN, size.height + 2.0 * MARGIN);
    stack![widget::svg(card).width(vw).height(vh), widget::svg(content).width(vw).height(vh)].width(vw).height(vh).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_shown_tells_the_load_changed() {
        let a = system::State { cpu: 12, mem: 40, gpu: Some(3), ..Default::default() };
        let b = system::State { fan: Some("auto".into()), clipsync: true, screenrec: Some(1), voice: Some(2), transcribing: true, ..a.clone() };
        assert_eq!(Load::of(&a), Load::of(&b));
        assert_ne!(Load::of(&a), Load::of(&system::State { cpu: 13, ..a.clone() }));
    }

    #[test]
    fn every_kind_has_sizes_that_fit_the_grid() {
        for kind in Kind::ALL {
            for span in kind.spans() {
                let s = span.size();
                assert_eq!(s.width % crate::layout::GRID, 0.0);
                assert_eq!(s.height % crate::layout::GRID, 0.0);
            }
        }
    }
}
