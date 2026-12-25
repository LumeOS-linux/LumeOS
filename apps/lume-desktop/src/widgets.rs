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
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{Point, Rectangle, Size};
use cosmic::widget::{self, svg};
use lume_shell_core::system;
use lume_ui::palette::Palette;
use serde::{Deserialize, Serialize};

use crate::{glass, sheets};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Clock,
    Calendar,
    System,
    Battery,
    /// The phone's: kept in a file of its own (`store`).
    Routines,
}

/// The side of a small widget, and the room between two, logical px.
const S: f32 = glass::A.s as f32;
/// Between two widgets side by side.
pub const GAP: f32 = glass::A.gap as f32;
/// The step of the widgets' grid a dragged one lands on: a small widget and
/// the gap after it.
pub const PITCH: f32 = S + GAP;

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
    pub const ALL: [Kind; 5] = [Kind::Clock, Kind::Calendar, Kind::System, Kind::Battery, Kind::Routines];

    pub fn spans(self) -> &'static [Span] {
        match self {
            Kind::Clock => &[Span::S, Span::M],
            Kind::Calendar => &[Span::S, Span::M, Span::L],
            Kind::System | Kind::Battery => &[Span::S, Span::M],
            Kind::Routines => &[Span::M],
        }
    }

    pub fn name(self, pt: bool) -> &'static str {
        match (self, pt) {
            (Kind::Clock, true) => "Relógio",
            (Kind::Calendar, true) => "Calendário",
            (Kind::System, true) => "Sistema",
            (Kind::Battery, true) => "Baterias",
            (Kind::Routines, true) => "Rotinas",
            (Kind::Clock, false) => "Clock",
            (Kind::Calendar, false) => "Calendar",
            (Kind::System, false) => "System",
            (Kind::Battery, false) => "Batteries",
            (Kind::Routines, false) => "Routines",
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
                    P::Phone => glass::Device::Phone,
                    P::Tablet => glass::Device::Tablet,
                    P::Controller => glass::Device::Controller,
                    P::Pen => glass::Device::Pen,
                    P::Other => glass::Device::Other,
                },
                pct: p.percent,
                name: p.model.clone(),
            })
            .collect();
        Batteries { own, devices }
    }
}

/// The phone's routines, and what was asked of them here.
#[derive(Debug, Clone, Default)]
pub struct Routines {
    /// None until it is first told of.
    pub state: Option<lume_routines::state::State>,
    pub asks: lume_routines::pick::Asks,
}

impl Routines {
    /// The four a widget has.
    pub fn shown(&self, pt: bool) -> Vec<glass::Routine> {
        use lume_routines::{pick, words};
        let Some(state) = &self.state else { return Vec::new() };
        let (keys, _) = pick::pick(state, &[], &[]);
        keys.into_iter()
            .filter_map(|key| {
                let (d, r) = pick::find(state, &key)?;
                let on = match d.id.as_str() {
                    "pc" => glass::On::Computer,
                    _ if d.name.to_lowercase().contains("tab") => glass::On::Tablet,
                    _ => glass::On::Phone,
                };
                let said = words::said(d, r, self.asks.get(&key), true, pt);
                Some(glass::Routine { icon: words::icon(&r.id), name: words::name(r, true, pt), said, on, key })
            })
            .collect()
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
    pub routines: &'a Routines,
    pub palette: Palette,
    /// The popups are solid (`lume_ui::tone::popups_solid`), and so is the
    /// widgets' card: there is no glass under it.
    pub solid: bool,
    /// A preview in the gallery: a card on its sheet, whose palette is then
    /// `palette`.
    pub preview: bool,
    /// The words by `LC_MESSAGES`, the dates by `LC_TIME` (as the bar's).
    pub lang: glass::Lang,
}

impl Data<'_> {
    /// The popups' material (F70) the widgets are made of, at their tone
    /// (`lume_ui::tone`, lume-comp's for `lume_desktop_widget`), when Settings
    /// has Popup transparency; the same card and ink, opaque and in the
    /// shell's tone, while the popups are solid; None otherwise (the look of
    /// proposal A, a thin veil that needs the glass under it).
    pub fn material(&self) -> Option<glass::Material> {
        let of = |look: Palette| look.glass.map(|g| glass::Material::new(g.card.r, g.card.a, g.tone));
        if let Some(look) = lume_ui::tone::look_for(lume_ui::palette::WIDGET_NAMESPACE, &self.palette) {
            return of(look);
        }
        let p = &self.palette;
        self.solid.then(|| of(p.with_popup_material(Some(1.0)).popup_look(p.popup_tone()))).flatten()
    }

    /// The sheet a widget is in the visual `nevoa`, and what it writes with;
    /// None in the other one.
    pub fn sheet(&self) -> Option<sheets::Look> {
        if !crate::nevoa::on() {
            return None;
        }
        if self.preview {
            return Some(sheets::Look::preview(self.palette));
        }
        Some(match lume_ui::tone::look_for(lume_ui::palette::WIDGET_NAMESPACE, &self.palette) {
            Some(look) => sheets::Look::desk(look, self.palette.popup_look(if look.dark { 1.0 } else { 0.0 })),
            None => sheets::Look::desk(self.palette, self.palette),
        })
    }

    /// Whether what is drawn is kept as the desk's own, apart from the
    /// gallery's previews.
    pub fn as_the_desk(&self) -> bool {
        if crate::nevoa::on() { !self.preview } else { self.material().is_some() }
    }

    /// What a widget of `kind` and `span` shows, and nothing else: a tick
    /// of what another widget shows leaves its document as it was.
    pub fn shown(&self, kind: Kind, span: Span) -> glass::Shown {
        let mut s = glass::Shown::default();
        if matches!(kind, Kind::Clock | Kind::Calendar) {
            (s.year, s.month0, s.day) = (self.now.year(), self.now.month0(), self.now.day());
            s.weekday = self.now.weekday().num_days_from_sunday();
        }
        match kind {
            Kind::Clock => (s.hour, s.minute) = (self.now.hour(), self.now.minute()),
            // No calendar source yet: the day shows that it has none.
            Kind::Calendar => {}
            Kind::System => {
                (s.cpu, s.mem) = (self.system.cpu, self.system.mem);
                if span == Span::M {
                    s.gpu = self.system.gpu;
                    s.history = self.history.to_vec();
                    s.history_min = self.history_min;
                }
            }
            Kind::Routines => {
                s.routines = self.routines.shown(self.lang.words_pt);
                s.no_routines = self.routines.state.is_some() && s.routines.is_empty();
            }
            Kind::Battery => (s.own, s.devices) = (self.batteries.own, self.batteries.devices.clone()),
        }
        s
    }
}

fn what(kind: Kind) -> glass::What {
    match kind {
        Kind::Clock => glass::What::Clock,
        Kind::Calendar => glass::What::Calendar,
        Kind::System => glass::What::System,
        Kind::Battery => glass::What::Battery,
        Kind::Routines => glass::What::Routines,
    }
}

/// A widget's content as last drawn: what it showed, its document and its pieces.
struct Drawn {
    key: u64,
    base: svg::Handle,
    pieces: Vec<(Rectangle, svg::Handle)>,
}

thread_local! {
    /// The cards drawn, one a size and look: a few, never let go. On the
    /// material, one a size and its last tone (a turn replaces it).
    static CARDS: RefCell<HashMap<(u32, u32, bool), svg::Handle>> = RefCell::new(HashMap::new());
    /// In `nevoa`, the desk's and the gallery's (`Data::preview`).
    static SHEETS: RefCell<HashMap<(u32, u32, bool), (sheets::Look, svg::Handle)>> = RefCell::new(HashMap::new());
    static MATERIAL_CARDS: RefCell<HashMap<(u32, u32), (glass::Material, svg::Handle)>> = RefCell::new(HashMap::new());
    /// Each kind, size and look's content as last drawn (on the material or
    /// not: the gallery's previews are not, the desk's may be, and each
    /// keeps its own): a tick replaces it, so nothing piles up, and a view
    /// built again with the same data draws nothing new. (Equal bytes are
    /// the same image to iced: a document that did not change is not
    /// rasterized again.)
    static CONTENT: RefCell<HashMap<(Kind, Span, bool), Drawn>> = RefCell::new(HashMap::new());
    /// The shadow a widget picked up adds, and the outline of where it
    /// lands: one a size (and look), never let go.
    static LIFTS: RefCell<HashMap<(u32, u32, bool, bool), svg::Handle>> = RefCell::new(HashMap::new());
    static OUTLINES: RefCell<HashMap<(u32, u32, bool), svg::Handle>> = RefCell::new(HashMap::new());
}

fn card_size(span: Span) -> (u32, u32) {
    let size = span.size();
    (f64::from(size.width) as u32, f64::from(size.height) as u32)
}

/// Lets go of what was drawn for widgets no longer shown (the gallery's
/// previews, once it closes): `in_use` is each widget still shown, as its
/// kind, its size and whether it is drawn on the material.
pub fn keep_only(in_use: &[(Kind, Span, bool)]) {
    let sized = |material: bool, w: u32, h: u32| in_use.iter().any(|(_, s, m)| *m == material && card_size(*s) == (w, h));
    CONTENT.with_borrow_mut(|m| m.retain(|k, _| in_use.contains(k)));
    CARDS.with_borrow_mut(|m| m.retain(|(w, h, _), _| sized(false, *w, *h)));
    MATERIAL_CARDS.with_borrow_mut(|m| m.retain(|(w, h), _| sized(true, *w, *h)));
    SHEETS.with_borrow_mut(|m| m.retain(|(w, h, preview), _| sized(!*preview, *w, *h)));
}

fn card(w: f64, h: f64, dark: bool, material: Option<glass::Material>) -> svg::Handle {
    if let Some(mat) = material {
        return MATERIAL_CARDS.with_borrow_mut(|m| match m.get(&(w as u32, h as u32)) {
            Some((was, handle)) if *was == mat => handle.clone(),
            _ => {
                let handle = svg::Handle::from_memory(glass::material_card(w, h, &glass::M, &mat).into_bytes());
                m.insert((w as u32, h as u32), (mat, handle.clone()));
                handle
            }
        });
    }
    CARDS.with_borrow_mut(|m| {
        m.entry((w as u32, h as u32, dark))
            .or_insert_with(|| svg::Handle::from_memory(glass::card(w, h, &glass::A, dark).into_bytes()))
            .clone()
    })
}

/// [`card`] of a sheet of `nevoa`.
fn sheet_card(w: f32, h: f32, preview: bool, look: &sheets::Look) -> svg::Handle {
    SHEETS.with_borrow_mut(|m| match m.get(&(w as u32, h as u32, preview)) {
        Some((was, handle)) if was == look => handle.clone(),
        _ => {
            let handle = svg::Handle::from_memory(sheets::card(f64::from(w), f64::from(h), look).into_bytes());
            m.insert((w as u32, h as u32, preview), (*look, handle.clone()));
            handle
        }
    })
}

/// [`content`] on a sheet of `nevoa`.
fn sheet_content(kind: Kind, span: Span, d: &Data, look: &sheets::Look) -> (svg::Handle, Vec<(Rectangle, svg::Handle)>) {
    let (size, shown) = (span.size(), d.shown(kind, span));
    let key = key_of(&(look.written(), d.lang, &shown));
    kept((kind, span, !d.preview), key, || sheets::parts(what(kind), f64::from(size.width), f64::from(size.height), look, &shown, d.lang))
}

fn key_of(what: &impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    what.hash(&mut hasher);
    hasher.finish()
}

fn content(kind: Kind, span: Span, d: &Data, material: Option<glass::Material>) -> (svg::Handle, Vec<(Rectangle, svg::Handle)>) {
    let size = span.size();
    let (w, h) = (f64::from(size.width), f64::from(size.height));
    // On the material the ink is its tone's: it changes half way through a turn.
    let (dark, look) = match material {
        Some(m) => (m.dark(), &glass::M),
        None => (d.palette.dark, &glass::A),
    };
    let shown = d.shown(kind, span);
    let key = key_of(&(dark, look.material, d.lang, &shown));
    kept((kind, span, material.is_some()), key, || glass::parts(what(kind), w, h, look, &shown, dark, d.lang))
}

/// What was drawn last in `slot`, if it was of `key`; else what is drawn now.
fn kept(slot: (Kind, Span, bool), key: u64, draw: impl FnOnce() -> glass::Parts) -> (svg::Handle, Vec<(Rectangle, svg::Handle)>) {
    CONTENT.with_borrow_mut(|m| {
        if let Some(x) = m.get(&slot)
            && x.key == key
        {
            return (x.base.clone(), x.pieces.clone());
        }
        let parts = draw();
        let pieces: Vec<(Rectangle, svg::Handle)> = parts
            .pieces
            .into_iter()
            .map(|p| {
                let r = Rectangle::new(Point::new(p.x as f32, p.y as f32), Size::new(p.w as f32, p.h as f32));
                (r, svg::Handle::from_memory(p.svg.into_bytes()))
            })
            .collect();
        let base = svg::Handle::from_memory(parts.base.into_bytes());
        m.insert(slot, Drawn { key, base: base.clone(), pieces: pieces.clone() });
        (base, pieces)
    })
}

/// The room around a card for its shadow: a widget's view is that much
/// larger than its card on every side, the card at (`MARGIN`, `MARGIN`).
pub const MARGIN: f32 = glass::MARGIN as f32;

/// The widget: its card and its content, `MARGIN` larger than the card on
/// every side. (The desktop draws its cards with [`lifted`].)
#[allow(dead_code)]
pub fn view<'a, M: Clone + 'static>(kind: Kind, span: Span, d: &Data) -> Element<'a, M> {
    lifted(kind, span, d, None)
}

/// [`view`], picked up `lift` of the way (0 at rest, 1 up): the deeper
/// shadow of [`glass::lift_shadow`] that much opaque under it. A card that
/// can be picked up has it even at 0, unseen: so it is drawn already when
/// the card rises, not in that first frame.
pub fn lifted<'a, M: Clone + 'static>(kind: Kind, span: Span, d: &Data, lift: Option<f32>) -> Element<'a, M> {
    let size = span.size();
    let (sheet, material) = (d.sheet(), d.material());
    let (card, (base, pieces)) = match &sheet {
        Some(look) => (sheet_card(size.width, size.height, d.preview, look), sheet_content(kind, span, d, look)),
        None => (card(f64::from(size.width), f64::from(size.height), d.palette.dark, material), content(kind, span, d, material)),
    };
    let (vw, vh) = (size.width + 2.0 * MARGIN, size.height + 2.0 * MARGIN);
    let mut layers: Vec<Element<'a, M>> = Vec::with_capacity(3 + pieces.len());
    if let Some(lift) = lift {
        let dark = sheet.map(|l| l.dark).or(material.map(|m| m.dark())).unwrap_or(d.palette.dark);
        let look = if sheet.is_some() || material.is_some() { &glass::M } else { &glass::A };
        let key = (size.width as u32, size.height as u32, dark, look.material);
        let shadow = LIFTS.with_borrow_mut(|m| {
            m.entry(key)
                .or_insert_with(|| {
                    svg::Handle::from_memory(glass::lift_shadow(f64::from(size.width), f64::from(size.height), look, dark).into_bytes())
                })
                .clone()
        });
        layers.push(widget::svg(shadow).width(vw).height(vh).opacity(lift.clamp(0.0, 1.0)).into());
    }
    layers.push(widget::svg(card).width(vw).height(vh).into());
    layers.push(widget::svg(base).width(vw).height(vh).into());
    for (r, handle) in pieces {
        layers.push(pin(widget::svg(handle).width(r.width).height(r.height)).position(Point::new(MARGIN + r.x, MARGIN + r.y)).into());
    }
    stack(layers).width(vw).height(vh).into()
}

/// The outline of where a widget of `span` dragged lands, [`glass::OUTLINE_PAD`]
/// larger than its card on every side.
pub fn outline<'a, M: Clone + 'static>(span: Span, material: bool, palette: &Palette) -> Element<'a, M> {
    let size = span.size();
    let look = if material { &glass::M } else { &glass::A };
    let handle = OUTLINES.with_borrow_mut(|m| {
        m.entry((size.width as u32, size.height as u32, material))
            .or_insert_with(|| {
                let (w, h) = (f64::from(size.width), f64::from(size.height));
                let drawn = if crate::nevoa::on() { sheets::outline(w, h, palette) } else { glass::outline(w, h, look) };
                svg::Handle::from_memory(drawn.into_bytes())
            })
            .clone()
    });
    let pad = glass::OUTLINE_PAD as f32;
    widget::svg(handle).width(size.width + 2.0 * pad).height(size.height + 2.0 * pad).into()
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

    fn data<'a>(load: &'a Load, history: &'a [u8], batteries: &'a Batteries) -> Data<'a> {
        use chrono::TimeZone;
        Data {
            now: Local.with_ymd_and_hms(2026, 12, 21, 9, 18, 0).unwrap(),
            system: load,
            history,
            history_min: 2,
            batteries,
            routines: Box::leak(Box::default()),
            palette: Palette::new(false, cosmic::iced::Color::from_rgb(0.24, 0.53, 0.75), 0.83),
            solid: false,
            preview: false,
            lang: glass::Lang { words_pt: false, dates_pt: true },
        }
    }

    #[test]
    fn batteries_keep_the_models_and_the_machine_s_own() {
        use lume_shell_core::power::{Peripheral, PeripheralKind, State};
        let peripherals = [
            Peripheral { kind: PeripheralKind::Mouse, percent: 100, model: "MX Anywhere 3S".into() },
            Peripheral { kind: PeripheralKind::Other, percent: 40, model: "Pen 2".into() },
        ];
        let b = Batteries::of(&State { present: true, level: 0.964, charging: true, ..Default::default() }, &peripherals);
        assert_eq!(b.own, Some(glass::Own { pct: 96, charging: true, full: false }));
        assert_eq!(b.devices.len(), 2);
        assert_eq!((b.devices[1].device, b.devices[1].pct, b.devices[1].name.as_str()), (glass::Device::Other, 40, "Pen 2"));
        // A desktop or a VM: no battery of its own, maybe peripherals.
        let b = Batteries::of(&State::default(), &peripherals[..1]);
        assert_eq!(b.own, None);
        assert_eq!(b.devices[0].device, glass::Device::Mouse);
        assert_eq!(Batteries::of(&State::default(), &[]), Batteries::default());
    }

    #[test]
    fn a_widget_s_document_changes_only_with_what_it_shows() {
        let (b, hist) = (Batteries::default(), [30u8, 41]);
        let (l1, l2) = (Load { cpu: 10, mem: 40, gpu: Some(3) }, Load { cpu: 55, mem: 41, gpu: Some(9) });
        let (d1, d2) = (data(&l1, &hist, &b), data(&l2, &[], &b));
        // The calendar and the clock do not care about the load.
        assert_eq!(d1.shown(Kind::Calendar, Span::M), d2.shown(Kind::Calendar, Span::M));
        assert_eq!(d1.shown(Kind::Clock, Span::S), d2.shown(Kind::Clock, Span::S));
        // Nor the calendar about the minute.
        let mut later = data(&l1, &hist, &b);
        later.now += chrono::Duration::minutes(7);
        assert_eq!(d1.shown(Kind::Calendar, Span::L), later.shown(Kind::Calendar, Span::L));
        assert_ne!(d1.shown(Kind::Clock, Span::M), later.shown(Kind::Clock, Span::M));
        // The small system widget shows no history and no GPU; the medium one does.
        let s = d1.shown(Kind::System, Span::S);
        assert!(s.history.is_empty() && s.gpu.is_none() && s.cpu == 10);
        let m = d1.shown(Kind::System, Span::M);
        assert_eq!((m.history.as_slice(), m.gpu), (&hist[..], Some(3)));
    }

    #[test]
    fn ticks_replace_a_widget_s_content_and_never_the_cards() {
        let (b, hist) = (Batteries::default(), []);
        let card0 = card(170.0, 170.0, false, None).id();
        let mut base = None;
        for cpu in 0..=100u8 {
            let load = Load { cpu, mem: 100 - cpu, gpu: None };
            let d = data(&load, &hist, &b);
            let (h, pieces) = content(Kind::System, Span::S, &d, None);
            // The numbers are pieces: the rest stays one document.
            assert_eq!(pieces.len(), 2);
            assert_eq!(*base.get_or_insert(h.id()), h.id());
            let _ = content(Kind::Clock, Span::M, &d, None);
            assert_eq!(card(170.0, 170.0, false, None).id(), card0);
        }
        assert!(CARDS.with_borrow(|m| m.len()) <= 2);
        assert!(CONTENT.with_borrow(|m| m.len()) <= 2);
    }

    /// F70: with Popup transparency (and a lume-comp that has it) the widgets
    /// are of the popups' material, at their tone; without it, proposal A.
    #[test]
    fn the_widgets_take_the_material_and_its_tone() {
        let (b, hist, load) = (Batteries::default(), [], Load::default());
        let mut d = data(&load, &hist, &b);
        let set = lume_ui::tokens::now();
        let greys = if set.nevoa() { (set.popup_glass.gray.light as u8, set.popup_glass.gray.dark as u8) } else { (246, 34) };
        assert_eq!(d.material(), None, "no Popup transparency");
        d.palette = d.palette.with_popup_material(Some(0.335));
        let m = d.material().expect("the material");
        assert_eq!((m.grey, m.alpha, m.dark()), (greys.0, 335, false));
        let light = card(170.0, 170.0, false, Some(m));
        assert_eq!(card(170.0, 170.0, false, Some(m)).id(), light.id(), "the same card while the tone stays");
        // The ink of the light glass, then of the dark one: here the shell's
        // dark tone, which a widget has until lume-comp measures it (no
        // process-wide tone touched).
        let (base, _) = content(Kind::Clock, Span::S, &d, Some(m));
        d.palette = Palette::new(true, cosmic::iced::Color::from_rgb(0.24, 0.53, 0.75), 0.83).with_popup_material(Some(0.335));
        let dm = d.material().expect("the material");
        assert_eq!((dm.grey, dm.alpha, dm.dark()), (greys.1, 335, true));
        assert_ne!(card(170.0, 170.0, true, Some(dm)).id(), light.id());
        assert_ne!(content(Kind::Clock, Span::S, &d, Some(dm)).0.id(), base.id());
    }

    /// Without the material and with no glass asked for, a widget is not left
    /// as its thin veil over the bare wallpaper.
    #[test]
    fn the_widgets_are_opaque_while_the_popups_are_solid() {
        let (b, hist, load) = (Batteries::default(), [], Load::default());
        for (dark, shell) in [(false, 0.5), (false, 0.92), (true, 0.5), (true, 0.92)] {
            let mut d = data(&load, &hist, &b);
            d.palette = Palette::new_with_blur(dark, cosmic::iced::Color::from_rgb(0.24, 0.53, 0.75), shell, true);
            // Today's, by the same bytes as before.
            assert_eq!(d.material(), None);
            let thin = glass::card(170.0, 170.0, &glass::A, dark);
            assert_eq!(card(170.0, 170.0, dark, d.material()).id(), svg::Handle::from_memory(thin.into_bytes()).id());
            d.solid = true;
            let m = d.material().expect("a solid card");
            assert_eq!((m.alpha, m.dark()), (1000, dark), "Shell {shell}");
            let drawn = glass::material_card(170.0, 170.0, &glass::M, &m);
            assert!(drawn.contains(&format!("fill=\"rgb({g},{g},{g})\" fill-opacity=\"1\"", g = m.grey)), "{drawn}");
            // The material, once it is on, goes before.
            d.palette = d.palette.with_popup_material(Some(0.335));
            assert_eq!(d.material().expect("the material").alpha, 335);
        }
    }

    /// B3 of R-F75: the gallery's previews (not of the material) and the
    /// desk's widget of the same kind and size (of it) keep a document each,
    /// and what the gallery drew goes when only the desk's are kept.
    #[test]
    fn the_gallery_and_the_desk_keep_their_own_content_until_let_go() {
        let (b, hist, load) = (Batteries::default(), [], Load::default());
        let mut d = data(&load, &hist, &b);
        d.palette = d.palette.with_popup_material(Some(0.335));
        let m = d.material().expect("the material");
        let desk = content(Kind::Clock, Span::S, &d, Some(m)).0;
        let gallery = content(Kind::Clock, Span::S, &d, None).0;
        assert_ne!(desk.id(), gallery.id());
        // Drawn in turn, as with the gallery open over the desk: neither
        // replaces the other.
        for _ in 0..3 {
            assert_eq!(content(Kind::Clock, Span::S, &d, Some(m)).0.id(), desk.id());
            assert_eq!(content(Kind::Clock, Span::S, &d, None).0.id(), gallery.id());
        }
        // (An id is its bytes': that each is kept, not drawn again, is its slot.)
        let slots = || {
            let mut k = CONTENT.with_borrow(|c| c.keys().copied().collect::<Vec<_>>());
            k.sort_by_key(|(_, _, m)| *m);
            k
        };
        assert_eq!(slots(), vec![(Kind::Clock, Span::S, false), (Kind::Clock, Span::S, true)]);
        let desk_card = card(170.0, 170.0, false, Some(m)).id();
        let _ = card(170.0, 170.0, false, None);
        let _ = content(Kind::Calendar, Span::L, &d, None);
        let _ = card(f64::from(Span::L.size().width), f64::from(Span::L.size().height), false, None);
        // The gallery closes: only the desk's clock is left.
        keep_only(&[(Kind::Clock, Span::S, true)]);
        assert_eq!(slots(), vec![(Kind::Clock, Span::S, true)]);
        assert!(CARDS.with_borrow(|c| c.is_empty()));
        assert_eq!(MATERIAL_CARDS.with_borrow(|c| c.len()), 1);
        assert_eq!(content(Kind::Clock, Span::S, &d, Some(m)).0.id(), desk.id());
        assert_eq!(card(170.0, 170.0, false, Some(m)).id(), desk_card);
        // Nothing shown: nothing kept.
        keep_only(&[]);
        assert!(CONTENT.with_borrow(|c| c.is_empty()) && MATERIAL_CARDS.with_borrow(|c| c.is_empty()));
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
