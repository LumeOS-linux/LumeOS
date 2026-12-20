// SPDX-License-Identifier: GPL-3.0-only
//! The widgets: what each one is, its sizes, and how it looks. They are
//! the shell's cards (`lume_ui::shell::card`), with the shell's text styles;
//! the glass behind them is the compositor's.
//!
//! The data comes from where the bar gets it: the clock ticks at the turn of
//! the minute, the system widget reads `lume_shell_core::system`, the
//! sampler of the bar's load pill. None of them uses the network.

use chrono::{Datelike, Local, NaiveDate, Timelike};
use cosmic::Element;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Size};
use cosmic::widget::{self, container};
use lume_shell_core::system;
use lume_ui::palette::Palette;
use lume_ui::text::{self, Style};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Clock,
    Calendar,
    System,
}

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
            Span::S => Size::new(160.0, 160.0),
            Span::M => Size::new(340.0, 160.0),
            Span::L => Size::new(340.0, 340.0),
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
    pub const ALL: [Kind; 3] = [Kind::Clock, Kind::Calendar, Kind::System];

    pub fn spans(self) -> &'static [Span] {
        match self {
            Kind::Clock => &[Span::S, Span::M],
            Kind::Calendar => &[Span::S, Span::M, Span::L],
            Kind::System => &[Span::S, Span::M],
        }
    }

    pub fn name(self, pt: bool) -> &'static str {
        match (self, pt) {
            (Kind::Clock, true) => "Relógio",
            (Kind::Calendar, true) => "Calendário",
            (Kind::System, true) => "Sistema",
            (Kind::Clock, false) => "Clock",
            (Kind::Calendar, false) => "Calendar",
            (Kind::System, false) => "System",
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

/// What the widgets show now.
pub struct Data<'a> {
    pub now: chrono::DateTime<Local>,
    pub system: &'a Load,
    pub palette: Palette,
    pub pt: bool,
}

const WEEKDAYS_PT: [&str; 7] = ["domingo", "segunda-feira", "terça-feira", "quarta-feira", "quinta-feira", "sexta-feira", "sábado"];
const WEEKDAYS_EN: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS_PT: [&str; 12] =
    ["janeiro", "fevereiro", "março", "abril", "maio", "junho", "julho", "agosto", "setembro", "outubro", "novembro", "dezembro"];
const MONTHS_EN: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
/// Sunday first, as Brazilian and American calendars.
const INITIALS_PT: [&str; 7] = ["D", "S", "T", "Q", "Q", "S", "S"];
const INITIALS_EN: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];

fn weekday(d: &Data) -> &'static str {
    let i = d.now.weekday().num_days_from_sunday() as usize;
    if d.pt { WEEKDAYS_PT[i] } else { WEEKDAYS_EN[i] }
}

fn month(d: &Data) -> &'static str {
    let m = d.now.month0() as usize;
    if d.pt { MONTHS_PT[m] } else { MONTHS_EN[m] }
}

fn date_long(d: &Data) -> String {
    if d.pt {
        format!("{} de {}", d.now.day(), month(d))
    } else {
        format!("{} {}", month(d), d.now.day())
    }
}

fn ink<'a>(t: text::Text<'a>, c: Color) -> text::Text<'a> {
    t.class(cosmic::style::Text::Color(c))
}

/// A numeral larger than the text styles, for the clock and the day.
fn numeral<'a>(s: String, px: f32, c: Color) -> text::Text<'a> {
    ink(text::emphasized(s, Style::LargeTitle).size(text::px(px)), c)
}

/// The widget's card, `size` big.
pub fn view<'a, M: Clone + 'static>(kind: Kind, span: Span, d: &Data) -> Element<'a, M> {
    let size = span.size();
    let body = match kind {
        Kind::Clock => clock(span, d),
        Kind::Calendar => calendar(span, d),
        Kind::System => system_view(span, d),
    };
    lume_ui::shell::card::card(
        container(body).width(size.width).height(size.height).padding(lume_ui::shell::card::CARD_PAD),
        d.palette,
        size.width,
    )
}

fn clock<'a, M: Clone + 'static>(span: Span, d: &Data) -> Element<'a, M> {
    let p = d.palette;
    let time = format!("{:02}:{:02}", d.now.hour(), d.now.minute());
    match span {
        Span::S => widget::column::with_children(vec![
            ink(text::subheadline(weekday(d).to_string()), p.fg_subtle).into(),
            widget::Space::new().height(Length::Fill).into(),
            numeral(time, 44.0, p.fg).into(),
            ink(text::callout(date_long(d)), p.fg_subtle).into(),
        ])
        .into(),
        _ => widget::row::with_children(vec![
            numeral(time, 64.0, p.fg).into(),
            widget::Space::new().width(Length::Fill).into(),
            widget::column::with_children(vec![
                ink(text::headline(weekday(d).to_string()), p.fg).into(),
                ink(text::callout(date_long(d)), p.fg_subtle).into(),
            ])
            .align_x(Alignment::End)
            .into(),
        ])
        .align_y(Alignment::Center)
        .height(Length::Fill)
        .into(),
    }
}

/// The weeks of `day`'s month, Sunday first, with `None` outside it.
pub fn month_grid(day: NaiveDate) -> Vec<[Option<u32>; 7]> {
    let first = day.with_day(1).expect("a month has a first day");
    let offset = first.weekday().num_days_from_sunday() as usize;
    let next = if first.month() == 12 {
        NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)
    };
    let days = next.map_or(31, |n| (n - first).num_days() as usize);
    let mut weeks = Vec::new();
    let mut week = [None; 7];
    for i in 0..offset + days {
        if i >= offset {
            week[i % 7] = Some((i - offset + 1) as u32);
        }
        if i % 7 == 6 {
            weeks.push(week);
            week = [None; 7];
        }
    }
    if week.iter().any(Option::is_some) {
        weeks.push(week);
    }
    weeks
}

fn calendar<'a, M: Clone + 'static>(span: Span, d: &Data) -> Element<'a, M> {
    let p = d.palette;
    let today = widget::column::with_children(vec![
        ink(text::emphasized(weekday(d).to_uppercase(), Style::Caption), p.danger).into(),
        numeral(d.now.day().to_string(), 52.0, p.fg).into(),
        widget::Space::new().height(Length::Fill).into(),
        ink(text::callout(month(d).to_string()), p.fg_subtle).into(),
    ]);
    match span {
        Span::S => today.into(),
        Span::M => widget::row::with_children(vec![today.width(110.0).into(), grid(d, 18.0)]).spacing(8.0).into(),
        Span::L => widget::column::with_children(vec![
            ink(text::headline(format!("{} {}", month(d), d.now.year())), p.danger).into(),
            widget::Space::new().height(8.0).into(),
            grid(d, 38.0),
        ])
        .into(),
    }
}

/// The month, with today marked in the accent colour.
fn grid<'a, M: Clone + 'static>(d: &Data, row_h: f32) -> Element<'a, M> {
    let p = d.palette;
    let initials = if d.pt { INITIALS_PT } else { INITIALS_EN };
    let cell = |content: Element<'a, M>| container(content).width(Length::Fill).height(row_h).center_x(Length::Fill).center_y(row_h);
    let mut rows = vec![
        widget::row::with_children(initials.iter().map(|s| cell(ink(text::caption(*s), p.fg_subtle).into()).into()).collect::<Vec<_>>()).into(),
    ];
    let today = d.now.day();
    for week in month_grid(d.now.date_naive()) {
        rows.push(
            widget::row::with_children(
                week.iter()
                    .map(|day| match day {
                        Some(n) if *n == today => {
                            let accent = p.accent;
                            let mark = container(ink(text::emphasized(n.to_string(), Style::Caption), p.fg_on_accent))
                                .width(row_h.min(22.0))
                                .height(row_h.min(22.0))
                                .center_x(row_h.min(22.0))
                                .center_y(row_h.min(22.0))
                                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                                    background: Some(Background::Color(accent)),
                                    border: Border { radius: 11.0.into(), ..Default::default() },
                                    ..Default::default()
                                })));
                            cell(mark.into()).into()
                        }
                        Some(n) => cell(ink(text::caption(n.to_string()), p.fg).into()).into(),
                        None => cell(widget::Space::new().into()).into(),
                    })
                    .collect::<Vec<Element<'a, M>>>(),
            )
            .into(),
        );
    }
    widget::column::with_children(rows).width(Length::Fill).into()
}

/// A meter: a label, its percent, and a track filled that far.
fn meter<'a, M: Clone + 'static>(label: &str, value: u8, p: Palette) -> Element<'a, M> {
    let (track, fill) = (p.card.track, p.accent);
    let (filled, empty) = fill_parts(value);
    let mut parts: Vec<Element<'a, M>> = Vec::new();
    if filled > 0 {
        parts.push(
            container(widget::Space::new())
                .width(Length::FillPortion(filled))
                .height(6.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border { radius: 3.0.into(), ..Default::default() },
                    ..Default::default()
                })))
                .into(),
        );
    }
    if empty > 0 {
        parts.push(widget::Space::new().width(Length::FillPortion(empty)).height(6.0).into());
    }
    let bar = widget::row::with_children(parts).height(6.0);
    let bar = container(bar).width(Length::Fill).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(Background::Color(track)),
        border: Border { radius: 3.0.into(), ..Default::default() },
        ..Default::default()
    })));
    widget::column::with_children(vec![
        widget::row::with_children(vec![
            ink(text::callout(label.to_string()), p.fg).into(),
            widget::Space::new().width(Length::Fill).into(),
            ink(text::callout(format!("{value}%")), p.fg_subtle).into(),
        ])
        .into(),
        bar.into(),
    ])
    .spacing(4.0)
    .into()
}

/// The filled and empty parts of a meter's track, out of 100: nothing
/// filled at 0 %, nothing empty at 100 %.
fn fill_parts(value: u8) -> (u16, u16) {
    let v = u16::from(value.min(100));
    (v, 100 - v)
}

fn system_view<'a, M: Clone + 'static>(span: Span, d: &Data) -> Element<'a, M> {
    let p = d.palette;
    let s = d.system;
    let mut meters: Vec<Element<'a, M>> = vec![meter("CPU", s.cpu, p), meter(if d.pt { "Memória" } else { "Memory" }, s.mem, p)];
    if span != Span::S
        && let Some(gpu) = s.gpu
    {
        meters.push(meter("GPU", gpu, p));
    }
    // Small: the meters one under the other. Medium is as tall and twice as
    // wide: side by side, so a third one (the GPU) fits under the title.
    let meters: Element<'a, M> = match span {
        Span::S => widget::column::with_children(meters).spacing(8.0).into(),
        _ => widget::row::with_children(meters.into_iter().map(|m| container(m).width(Length::Fill).into()).collect::<Vec<_>>())
            .spacing(8.0)
            .into(),
    };
    widget::column::with_children(vec![
        ink(text::headline(Kind::System.name(d.pt).to_string()), p.fg).into(),
        widget::Space::new().height(Length::Fill).into(),
        meters,
    ])
    .spacing(8.0)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_start_on_their_weekday_and_end_on_their_last_day() {
        // December 2026 starts on a Tuesday and has 31 days.
        let weeks = month_grid(NaiveDate::from_ymd_opt(2026, 12, 20).unwrap());
        assert_eq!(weeks[0], [None, None, Some(1), Some(2), Some(3), Some(4), Some(5)]);
        assert_eq!(weeks.last().unwrap()[4], Some(31));
        assert_eq!(weeks.len(), 5);
        // February 2026 starts on a Sunday: four full weeks.
        let feb = month_grid(NaiveDate::from_ymd_opt(2026, 2, 1).unwrap());
        assert_eq!(feb.len(), 4);
        assert_eq!(feb[3][6], Some(28));
    }

    #[test]
    fn a_meter_is_empty_at_zero_and_full_at_a_hundred() {
        assert_eq!(fill_parts(0), (0, 100));
        assert_eq!(fill_parts(37), (37, 63));
        assert_eq!(fill_parts(100), (100, 0));
        assert_eq!(fill_parts(250), (100, 0));
    }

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
