//! The cards under the table: the machine's own numbers and their graphs, for
//! the tab above.

use std::borrow::Cow;

use cosmic::iced::advanced::text::LineHeight;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::Canvas;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Point};
use cosmic::widget::{self, Space, container};
use cosmic::{Element, iced};
use lume_shell_core::proctable::System;
use lume_ui::relief::relief;
use lume_ui::text::Text;

use crate::chart::{Cores, Graph, Kept, Line, Series};
use crate::fmt;
use crate::look::Look;
use crate::table::Tab;
use crate::text::{self, label};

/// The foot's height, its cards' margin included.
pub const HEIGHT: f32 = 150.0;
const PAD: f32 = 10.0;
const RADIUS: f32 = 14.0;
const NUMBERS_W: f32 = 205.0;
const HEADING_H: f32 = 14.0;
const FACT_H: f32 = 15.0;

/// The last two minutes, whatever tab is open.
#[derive(Debug, Default)]
pub struct History {
    now: f64,
    user: Line,
    kernel: Line,
    cores: Vec<Line>,
    memory: Line,
    power: Line,
    gpu: Line,
    read: Line,
    written: Line,
    received: Line,
    sent: Line,
    cpu_heat: Line,
    gpu_heat: Line,
}

impl History {
    pub fn push(&mut self, s: &System) {
        let at = s.at;
        self.now = at;
        self.user.push(at, s.user);
        self.kernel.push(at, s.kernel);
        self.cores.resize_with(s.cores.len(), Line::default);
        for (line, v) in self.cores.iter_mut().zip(&s.cores) {
            line.push(at, s.user.map(|_| *v));
        }
        let used = s.memory.used as f32 / s.memory.total.max(1) as f32 * 100.0;
        self.memory.push(at, Some(used));
        self.power.push(at, s.power);
        self.gpu.push(at, s.gpu.and_then(|g| g.busy));
        self.read.push(at, s.disk_rate.map(|r| r.0 as f32));
        self.written.push(at, s.disk_rate.map(|r| r.1 as f32));
        self.received.push(at, s.network_rate.map(|r| r.0 as f32));
        self.sent.push(at, s.network_rate.map(|r| r.1 as f32));
        self.cpu_heat.push(at, s.cpu_temperature);
        self.gpu_heat.push(at, s.gpu_temperature);
    }
}

/// The graphs drawn, one for each card that has one.
#[derive(Debug, Default)]
pub struct Drawn {
    tabs: [Kept; 6],
    heat: Kept,
    cores: Kept,
}

/// What is under the pointer in a graph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hover {
    /// A moment, in seconds after the boot.
    Moment(Point, f64),
    /// The same, in the temperatures' graph.
    Heat(Point, f64),
    Core(Point, usize),
}

impl Hover {
    pub fn point(self) -> Point {
        match self {
            Hover::Moment(p, _) | Hover::Heat(p, _) | Hover::Core(p, _) => p,
        }
    }
}

/// How hard it is for the machine to find memory (PSI, `some avg10`).
fn pressure(share: f32, look: &Look) -> (&'static str, Color) {
    match share {
        p if p < 10.0 => ("Normal", look.good),
        p if p < 30.0 => ("Elevated", look.parts[1]),
        _ => ("High", look.danger),
    }
}

/// A round number over the highest of a graph of bytes.
fn ceiling(max: f32) -> f32 {
    max.max(65536.0).log2().ceil().exp2()
}

struct Shown<'a> {
    series: Vec<Series<'a>>,
    min: f32,
    max: f32,
    stacked: bool,
    show: fn(f32) -> String,
}

fn percent(v: f32) -> String {
    fmt::percent(v)
}

fn rate(v: f32) -> String {
    fmt::rate(v.into())
}

fn watts(v: f32) -> String {
    format!("{v:.1} W")
}

fn degrees(v: f32) -> String {
    format!("{v:.0} °C")
}

/// The machine's temperatures; None when it told none in the graph's time.
fn heat<'a>(h: &'a History, look: &Look) -> Option<Shown<'a>> {
    let lines = [("CPU", &h.cpu_heat, look.first), ("GPU", &h.gpu_heat, look.second)];
    let series: Vec<_> = lines
        .into_iter()
        .filter(|(_, line, _)| line.last().is_some())
        .map(|(name, line, color)| Series { name, line, color })
        .collect();
    // From a machine at rest to one that slows down by itself.
    (!series.is_empty()).then_some(Shown { series, min: 35.0, max: 100.0, stacked: false, show: degrees })
}

fn fan(turns: u32) -> String {
    if turns > 0 { format!("Fan {} rpm", fmt::count(turns.into())) } else { "Fan off".into() }
}

/// The graph a tab has.
fn shown<'a>(tab: Tab, h: &'a History, s: &System, look: &Look) -> Shown<'a> {
    let of = |name, line, color| Series { name, line, color };
    match tab {
        Tab::Cpu => Shown {
            series: vec![of("System", &h.kernel, look.second), of("User", &h.user, look.first)],
            min: 0.0,
            max: 100.0,
            stacked: true,
            show: percent,
        },
        Tab::Memory => Shown {
            series: vec![of("Used", &h.memory, pressure(s.pressure, look).1)],
            min: 0.0,
            max: 100.0,
            stacked: false,
            show: percent,
        },
        Tab::Energy => Shown {
            series: vec![of("CPU + GPU", &h.power, look.first)],
            min: 0.0,
            max: (h.power.max() / 10.0).ceil().max(1.0) * 10.0,
            stacked: false,
            show: watts,
        },
        Tab::Disk => Shown {
            series: vec![of("Read", &h.read, look.first), of("Written", &h.written, look.second)],
            min: 0.0,
            max: ceiling(h.read.max().max(h.written.max())),
            stacked: false,
            show: rate,
        },
        Tab::Network => Shown {
            series: vec![of("Received", &h.received, look.first), of("Sent", &h.sent, look.second)],
            min: 0.0,
            max: ceiling(h.received.max().max(h.sent.max())),
            stacked: false,
            show: rate,
        },
        Tab::Gpu => Shown { series: vec![of("GPU", &h.gpu, look.first)], min: 0.0, max: 100.0, stacked: false, show: percent },
    }
}

/// What the pointer is told in a graph: each line's name, colour and value,
/// and when.
pub fn tip(tab: Tab, h: &History, s: &System, look: &Look, hover: Hover) -> Option<(Vec<(Color, String)>, Option<String>)> {
    match hover {
        Hover::Core(_, i) => {
            let now = h.cores.get(i)?.last()?;
            Some((Vec::new(), Some(format!("Core {}: {}", i + 1, fmt::percent(now)))))
        }
        Hover::Moment(_, at) | Hover::Heat(_, at) => {
            let shown = if matches!(hover, Hover::Heat(..)) { heat(h, look)? } else { shown(tab, h, s, look) };
            let mut lines: Vec<_> = shown
                .series
                .iter()
                .filter_map(|l| Some((l.color, format!("{}  {}", l.name, (shown.show)(l.line.at(at)?)))))
                .collect();
            if lines.is_empty() {
                return None;
            }
            // As they are one over the other; the temperatures, as by their title.
            if !matches!(hover, Hover::Heat(..)) {
                lines.reverse();
            }
            let ago = (h.now - at).round().max(0.0) as u32;
            Some((lines, Some(if ago == 0 { "Now".into() } else { format!("{ago} s ago") })))
        }
    }
}

fn dot<'a, M: 'a>(color: Color, round: bool) -> Element<'a, M> {
    container(Space::new())
        .width(7.5)
        .height(7.5)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: if round { 3.75 } else { 2.5 }.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

pub fn swatch<'a, M: 'a>(color: Color) -> Element<'a, M> {
    dot(color, false)
}

fn card<'a, M: 'a>(content: impl Into<Element<'a, M>>, width: Length, look: &Look) -> Element<'a, M> {
    let plate = container(content).padding([10.0, 12.5]).width(Length::Fill).height(Length::Fill);
    let radius = if look.nevoa { lume_ui::tokens::now().sheet.card_radius } else { RADIUS };
    container(relief(plate, look.card(), radius)).width(width).height(Length::Fill).into()
}

/// Whether the temperatures' title has room for the scale's top in a window
/// `width` wide, with letters `scale` times the usual. What it says of now
/// stays whole: the top goes first.
fn has_top(width: f32, scale: f32) -> bool {
    // "Temperature", "Fan 5,000 rpm", "CPU", "GPU" and "100 °C"; the dots and
    // the gaps by them. The letters at 15 px do not fit in 965 (seen).
    const LETTERS: f32 = 230.0;
    const REST: f32 = 75.0;
    let card = (width - NUMBERS_W - 4.0 * PAD) / 2.0;
    LETTERS * scale + REST <= card - 25.0
}

/// A line of `height`, with its letters at its middle whatever their size: a
/// dot beside them is at theirs.
fn within(text: Text<'_>, height: f32) -> Text<'_> {
    text.line_height(LineHeight::Absolute(height.into()))
}

/// A card's title and, at its right, what it says of its graph.
fn heading<'a, M: 'a>(title: &'a str, notes: Vec<Element<'a, M>>, look: &Look) -> Element<'a, M> {
    let mut items = vec![within(label(title, 11.0, Weight::Semibold, look.fg), HEADING_H).into(), Space::new().width(Length::Fill).into()];
    items.extend(notes);
    widget::row::with_children(items).spacing(10).height(HEADING_H).align_y(Alignment::Center).into()
}

fn note<'a, M: 'a>(text: impl Into<Cow<'a, str>> + 'a, color: Option<(Color, bool)>, look: &Look) -> Element<'a, M> {
    let text = within(text::number(text, 11.0, Weight::Normal, look.sub), HEADING_H);
    match color {
        Some((color, round)) => {
            widget::row::with_children(vec![dot(color, round), text.into()]).spacing(5).align_y(Alignment::Center).into()
        }
        None => text.into(),
    }
}

/// A row of a list of numbers: its name, its value and its colour's dot.
type Fact<'a> = (&'a str, String, Option<Color>);

pub fn facts<'a, M: 'a>(list: Vec<Fact<'a>>, spread: bool, look: &Look) -> Element<'a, M> {
    let mut items: Vec<Element<'a, M>> = Vec::new();
    let many = list.len();
    for (i, (name, value, color)) in list.into_iter().enumerate() {
        let mut row: Vec<Element<'a, M>> = Vec::new();
        row.extend(color.map(swatch));
        row.push(within(label(name, 12.0, Weight::Normal, look.sub), FACT_H).into());
        row.push(Space::new().width(Length::Fill).into());
        row.push(within(text::number(value, 12.0, Weight::Medium, look.fg), FACT_H).into());
        items.push(widget::row::with_children(row).spacing(6).height(FACT_H).align_y(Alignment::Center).into());
        if i + 1 < many {
            items.push(Space::new().height(if spread { Length::Fill } else { Length::Fixed(6.0) }).into());
        }
    }
    let column = widget::column::with_children(items).width(Length::Fill);
    if spread { column.height(Length::Fill).into() } else { column.into() }
}

fn numbers<'a, M: 'a>(list: Vec<Fact<'a>>, look: &Look) -> Element<'a, M> {
    card(facts(list, true, look), Length::Fixed(NUMBERS_W), look)
}

/// `words` once the machine was read; before, nothing is known. Not by its
/// processes: the network's tab does not read them.
fn known(s: &System, words: impl Into<String>) -> String {
    if s.at > 0.0 { words.into() } else { fmt::NONE.into() }
}

/// How many of what every machine has: none is not read yet.
fn some(many: u32) -> String {
    if many > 0 { fmt::count(many.into()) } else { fmt::NONE.into() }
}

/// The parts of the memory in one bar, and what each one is.
fn parts<'a, M: 'a>(s: &System, look: &Look) -> Element<'a, M> {
    let m = &s.memory;
    let list: [(&'static str, u64, Color); 5] = [
        ("Apps", m.apps, look.parts[0]),
        ("Shared", m.shared, look.parts[1]),
        ("System", m.kernel + m.gpu + m.gpu_pool, look.parts[2]),
        ("Compressed", m.zram, look.parts[3]),
        ("Cached", m.cache, look.parts[4]),
    ];
    const BAR: f32 = 12.5;
    // In thousandths: a portion is a whole number.
    let share = |v: u64| ((v as f64 / m.total.max(1) as f64) * 1000.0).round() as u16;
    let mut bar: Vec<Element<'a, M>> = Vec::new();
    let mut used = 0;
    let shown: Vec<_> = list.iter().filter(|(_, v, _)| share(*v) > 0).collect();
    for (i, (_, v, color)) in shown.iter().enumerate() {
        let color = *color;
        used += share(*v);
        // The bar's own round end at the left; the track's is at the right.
        let left = if i == 0 { BAR / 2.0 } else { 0.0 };
        bar.push(
            container(Space::new())
                .width(Length::FillPortion(share(*v)))
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(color)),
                    border: Border { radius: [left, 0.0, 0.0, left].into(), ..Default::default() },
                    ..Default::default()
                })))
                .into(),
        );
    }
    let rest = 1000u16.saturating_sub(used);
    if rest > 0 {
        bar.push(Space::new().width(Length::FillPortion(rest)).into());
    }
    let track = look.empty;
    let bar = container(widget::row::with_children(bar).spacing(1.25))
        .width(Length::Fill)
        .height(BAR)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(track)),
            border: Border { radius: (BAR / 2.0).into(), ..Default::default() },
            ..Default::default()
        })));
    let part = |(name, v, color): (&'static str, u64, Color)| -> Fact<'a> { (name, known(s, fmt::bytes(v)), Some(color)) };
    let left = vec![part(list[0]), part(list[2]), part(list[4])];
    let right = vec![part(list[1]), part(list[3]), part(("Available", m.available, look.empty))];
    let legend = widget::row::with_children(vec![facts(left, false, look), facts(right, false, look)]).spacing(20);
    let body = widget::column::with_children(vec![
        heading("What is using it", Vec::new(), look),
        Space::new().height(8.5).into(),
        bar.into(),
        Space::new().height(12.0).into(),
        legend.into(),
    ]);
    card(body, Length::Fixed(335.0), look)
}

/// Everything the foot is drawn from.
pub struct Foot<'a, M> {
    pub tab: Tab,
    pub history: &'a History,
    pub system: &'a System,
    pub drawn: &'a Drawn,
    pub look: &'a Look,
    pub scale: f32,
    /// The window's.
    pub width: f32,
    pub on_moment: fn(Option<(Point, f64)>) -> M,
    pub on_heat: fn(Option<(Point, f64)>) -> M,
    pub on_core: fn(Option<(Point, usize)>) -> M,
}

impl<'a, M: 'a> Foot<'a, M> {
    fn graph(&self, title: &'static str, notes: Vec<Element<'a, M>>, top: String) -> Element<'a, M> {
        let shown = shown(self.tab, self.history, self.system, self.look);
        let named = shown.series.len() > 1 && !shown.stacked;
        self.graph_of(title, shown, named, notes, Some(top), &self.drawn.tabs[self.tab as usize], self.on_moment)
    }

    /// The temperatures and the fan, for a machine that tells them.
    fn heat(&self) -> Option<Element<'a, M>> {
        let shown = heat(self.history, self.look)?;
        let top = has_top(self.width, lume_ui::text::scale()).then(|| degrees(shown.max));
        let fan = self.system.fan.map(|turns| note(fan(turns), None, self.look)).into_iter().collect();
        Some(self.graph_of("Temperature", shown, true, fan, top, &self.drawn.heat, self.on_heat))
    }

    #[allow(clippy::too_many_arguments)]
    fn graph_of(
        &self,
        title: &'static str,
        shown: Shown<'a>,
        named: bool,
        mut notes: Vec<Element<'a, M>>,
        top: Option<String>,
        kept: &'a Kept,
        on_hover: fn(Option<(Point, f64)>) -> M,
    ) -> Element<'a, M> {
        if named {
            notes.extend(shown.series.iter().map(|s| note(s.name, Some((s.color, false)), self.look)));
        }
        notes.extend(top.map(|top| note(top, None, self.look)));
        let graph = Graph {
            series: shown.series,
            now: self.history.now,
            min: shown.min,
            max: shown.max,
            stacked: shown.stacked,
            grid: self.look.grid,
            scale: self.scale,
            kept,
            on_hover,
        };
        let body = widget::column::with_children(vec![
            heading(title, notes, self.look),
            Space::new().height(7.0).into(),
            Canvas::new(graph).width(Length::Fill).height(Length::Fill).into(),
        ]);
        card(body, Length::Fill, self.look)
    }

    fn cores(&self) -> Element<'a, M> {
        let clock = self.system.clock.map(|mhz| format!("{:.1} GHz average", f64::from(mhz) / 1000.0));
        let notes = clock.map(|c| note(c, None, self.look)).into_iter().collect();
        let cores = Cores {
            lines: &self.history.cores,
            now: self.history.now,
            track: self.look.track,
            color: self.look.first,
            scale: self.scale,
            kept: &self.drawn.cores,
            on_hover: self.on_core,
        };
        let body = widget::column::with_children(vec![
            heading("Cores", notes, self.look),
            Space::new().height(7.0).into(),
            Canvas::new(cores).width(Length::Fill).height(Length::Fill).into(),
        ]);
        card(body, Length::Fixed(300.0), self.look)
    }

    pub fn view(self) -> Element<'a, M> {
        let (s, look) = (self.system, self.look);
        let degrees = |v: Option<f32>| fmt::or_none(v, degrees);
        let minutes = || note("Last 2 minutes", None, look);
        let share = |v: Option<f32>| fmt::or_none(v, fmt::percent);
        let cards: Vec<Element<'a, M>> = match self.tab {
            Tab::Cpu => vec![
                numbers(
                    vec![
                        ("User", share(s.user), Some(look.first)),
                        ("System", share(s.kernel), Some(look.second)),
                        ("Idle", share(s.user.zip(s.kernel).map(|(u, k)| (100.0 - u - k).max(0.0))), None),
                        ("Threads", some(s.threads), None),
                        ("Processes", some(s.processes), None),
                        ("Temperature", degrees(s.cpu_temperature), None),
                    ],
                    look,
                ),
                self.graph("CPU Load", vec![minutes()], "100 %".into()),
                self.cores(),
            ],
            Tab::Memory => {
                let m = &s.memory;
                let (word, color) = pressure(s.pressure, look);
                vec![
                    self.graph(
                        "Memory Used",
                        vec![note(format!("Pressure: {word}"), Some((color, true)), look)],
                        "100 %".into(),
                    ),
                    parts(s, look),
                    numbers(
                        vec![
                            ("Physical Memory", known(s, fmt::bytes(m.total)), None),
                            ("Memory Used", known(s, fmt::bytes(m.used)), None),
                            ("Available", known(s, fmt::bytes(m.available)), None),
                            ("Cached Files", known(s, fmt::bytes(m.cache)), None),
                            ("Swap Used", known(s, fmt::bytes(m.swap_used)), None),
                            ("Swap Size", known(s, fmt::bytes(m.swap_total)), None),
                        ],
                        look,
                    ),
                ]
            }
            Tab::Energy => {
                let b = s.battery.as_ref();
                let none = || fmt::NONE.to_string();
                let top = shown(self.tab, self.history, s, look).max;
                let mut cards = vec![
                    numbers(
                        vec![
                            ("Battery", b.map_or_else(none, |b| format!("{} %", b.percent)), None),
                            (
                                "Power Source",
                                known(s, b.map_or("Adapter", |b| if b.on_power { "Adapter" } else { "Battery" })),
                                None,
                            ),
                            ("Status", b.map_or_else(none, |b| sentence(&b.status)), None),
                            ("Processor Power", fmt::or_none(s.power, watts), None),
                            ("CPU", degrees(s.cpu_temperature), None),
                            ("GPU", degrees(s.gpu_temperature), None),
                        ],
                        look,
                    ),
                    self.graph("Processor Power", vec![minutes()], format!("{top:.0} W")),
                ];
                cards.extend(self.heat());
                cards
            }
            Tab::Disk => {
                let top = shown(self.tab, self.history, s, look).max;
                vec![
                    numbers(
                        vec![
                            ("Read/s", fmt::or_none(s.disk_rate, |r| fmt::bytes(r.0 as u64)), None),
                            ("Written/s", fmt::or_none(s.disk_rate, |r| fmt::bytes(r.1 as u64)), None),
                            ("Data Read", known(s, fmt::bytes(s.disk.read)), None),
                            ("Data Written", known(s, fmt::bytes(s.disk.written)), None),
                            ("Reads", known(s, fmt::count(s.disk.reads)), None),
                            ("Writes", known(s, fmt::count(s.disk.writes)), None),
                        ],
                        look,
                    ),
                    self.graph("Disk Activity", Vec::new(), rate(top)),
                ]
            }
            Tab::Network => {
                let top = shown(self.tab, self.history, s, look).max;
                vec![
                    numbers(
                        vec![
                            ("Received/s", fmt::or_none(s.network_rate, |r| fmt::bytes(r.0 as u64)), None),
                            ("Sent/s", fmt::or_none(s.network_rate, |r| fmt::bytes(r.1 as u64)), None),
                            ("Data Received", known(s, fmt::bytes(s.network.received)), None),
                            ("Data Sent", known(s, fmt::bytes(s.network.sent)), None),
                            ("Packets In", known(s, fmt::count(s.network.packets_in)), None),
                            ("Packets Out", known(s, fmt::count(s.network.packets_out)), None),
                        ],
                        look,
                    ),
                    self.graph("Network Activity", Vec::new(), rate(top)),
                ]
            }
            Tab::Gpu => {
                let g = s.gpu;
                vec![
                    numbers(
                        vec![
                            ("GPU", share(g.and_then(|g| g.busy)), None),
                            ("Video Memory", fmt::or_none(g.and_then(|g| g.memory), fmt::bytes), None),
                            ("Video Total", fmt::or_none(g.and_then(|g| g.memory_total), fmt::bytes), None),
                            ("Shared Memory", fmt::or_none(g.and_then(|g| g.shared), fmt::bytes), None),
                            ("Clock", fmt::or_none(g.and_then(|g| g.clock), |c| format!("{} MHz", fmt::count(c.into()))), None),
                            ("Temperature", degrees(s.gpu_temperature), None),
                        ],
                        look,
                    ),
                    self.graph("GPU Load", vec![minutes()], "100 %".into()),
                ]
            }
        };
        let line = look.line;
        let hair = container(Space::new()).width(Length::Fill).height(1.0 / self.scale).class(fill(line));
        let cards = container(widget::row::with_children(cards).spacing(PAD)).padding(PAD).height(Length::Fill);
        container(widget::column::with_children(vec![hair.into(), cards.into()])).height(HEIGHT).width(Length::Fill).into()
    }
}

pub fn fill(color: Color) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
        background: Some(Background::Color(color)),
        ..Default::default()
    }))
}

/// "Not charging", whatever capitals the kernel gives it.
fn sentence(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect())
}

#[cfg(test)]
mod tests {
    use lume_ui::palette::Palette;

    use super::*;

    fn system(at: f64) -> System {
        System { at, user: Some(10.0), kernel: Some(5.0), cores: vec![1.0, 2.0], disk_rate: Some((5e6, 0.0)), ..Default::default() }
    }

    #[test]
    fn a_graph_tells_what_was_at_the_pointer() {
        let look = Look::new(Palette::new(true, Color::WHITE, 1.0), true);
        let mut h = History::default();
        h.push(&system(100.0));
        h.push(&system(102.0));
        let s = system(102.0);
        let at = |t| tip(Tab::Cpu, &h, &s, &look, Hover::Moment(Point::ORIGIN, t));
        let (lines, when) = at(101.0).unwrap();
        assert_eq!(lines.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["User  10.0 %", "System  5.0 %"]);
        assert_eq!(when.as_deref(), Some("1 s ago"));
        assert_eq!(at(50.0), None, "nothing was read then");
        let warm = |h: &History| tip(Tab::Energy, h, &s, &look, Hover::Heat(Point::ORIGIN, 104.0)).map(|t| t.0);
        assert!(heat(&h, &look).is_none() && warm(&h).is_none(), "a machine that tells no temperature has no card of it");
        h.push(&System { cpu_temperature: Some(61.6), ..system(104.0) });
        assert_eq!(warm(&h).unwrap().iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["CPU  62 °C"]);
        h.push(&System { gpu_temperature: Some(54.0), ..system(106.0) });
        assert_eq!(heat(&h, &look).unwrap().series.iter().map(|s| s.name).collect::<Vec<_>>(), ["CPU", "GPU"]);
        h.push(&System { cpu_temperature: Some(70.0), gpu_temperature: Some(57.0), ..system(108.0) });
        let both = tip(Tab::Energy, &h, &s, &look, Hover::Heat(Point::ORIGIN, 108.0)).unwrap().0;
        assert_eq!(both.iter().map(|l| l.1.as_str()).collect::<Vec<_>>(), ["CPU  70 °C", "GPU  57 °C"]);
        assert_eq!([0, 2400].map(fan), ["Fan off", "Fan 2,400 rpm"]);
        let core = tip(Tab::Cpu, &h, &s, &look, Hover::Core(Point::ORIGIN, 1)).unwrap();
        assert_eq!(core.1.as_deref(), Some("Core 2: 2.0 %"));
    }

    #[test]
    fn the_scale_of_bytes_is_a_round_number_over_the_highest() {
        assert_eq!([0.0, 65536.0, 65537.0, 5e6].map(ceiling), [65536.0, 65536.0, 131072.0, 8388608.0]);
    }

    #[test]
    fn nothing_is_told_of_a_machine_not_read_yet() {
        let mut s = System::default();
        assert_eq!(known(&s, fmt::count(0)), fmt::NONE);
        // The network's tab reads the machine and not its processes.
        s.at = 100.0;
        assert_eq!(known(&s, fmt::count(0)), "0");
        assert_eq!([some(s.processes), some(12)], [fmt::NONE, "12"]);
    }

    #[test]
    fn the_temperatures_title_keeps_what_is_now() {
        assert!(has_top(965.0, 1.0) && has_top(920.0, 1.0) && has_top(1100.0, 15.0 / 13.0));
        assert!(!has_top(920.0, 15.0 / 13.0) && !has_top(965.0, 15.0 / 13.0));
    }

    #[test]
    fn pressure_has_words() {
        let look = Look::new(Palette::new(false, Color::WHITE, 1.0), true);
        assert_eq!([0.0, 12.0, 50.0].map(|p| pressure(p, &look).0), ["Normal", "Elevated", "High"]);
    }
}
