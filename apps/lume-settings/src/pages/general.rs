//! General (the Tahoe's System Settings › General): a hero card, then rows
//! that open the pages living inside it (About, Storage, Date & Time,
//! Applications, Default Apps). Those keep their deep links; the window
//! puts General behind them in the history.
//!
//! Measured on 26-Tahoe-Settings-General (@2x, in pt): hero card with a
//! 52 px tile, the title 22/700 and a centered description; rows 42 tall
//! in cards 10 apart, a 20 px tile 10 in, the label 10 after it, a chevron
//! 10 from the right, the divider 10 in on both sides.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Length, Padding, Subscription, Task};
use cosmic::widget;
use lume_ui::text::Style;

use super::Ctx;
use crate::icons::glyph;
use crate::look::Look;
use crate::sections::Section;
use crate::widgets::{self, card_flush, card_pad, fill, hover_bg, nevoa, page, row_hover_color, text, RADIUS_CTL};

/// Single grouped card matching `docs/settings-lume.html` (`htmlGeneral`).
const ROWS: &[(Section, &str)] = &[
    (Section::About, "Hardware, Linux kernel and shell version"),
    (Section::Storage, "Drives, partitions and free space"),
    (Section::DateTime, "Timezone, 24-hour clock and NTP"),
    (Section::Applications, "Installed applications and details"),
    (Section::Defaults, "Default browser, mail and file associations"),
];

const ROW_H: f32 = 52.0;

pub struct Page;

#[derive(Debug, Clone)]
pub enum Msg {
    Open(Section),
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        (Page, Task::none())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        Task::none()
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Open(s) => ctx.goto = Some(s),
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        if nevoa() {
            let row_h = lume_ui::tokens::now().group.row_min_h;
            let rows = ROWS.iter().enumerate().map(|(i, &(s, sub))| {
                let chevron = glyph::<Msg>("chevron_right", 11.0, look.fg_subtle);
                let row = widgets::lead_row(tile(s, 24.0, 0.0, look), s.info().label, Some(sub.into()), chevron, look);
                widgets::line_button(widgets::line_least(row, row_h), widgets::line_corners(i, ROWS.len()), Some(Msg::Open(s)), look)
            });
            return page(vec![hero(look), widgets::card_lines(rows.collect(), look)]);
        }
        let mut col = widget::column::with_capacity(ROWS.len() * 2);
        for (i, &(s, sub)) in ROWS.iter().enumerate() {
            if i > 0 {
                col = col.push(widget::container(fill(look.row_divider, Length::Fill, 1)).padding([0, 15]));
            }
            col = col.push(nav_row(s, sub, look));
        }
        page(vec![hero(look), card_flush(col.width(Length::Fill), look)])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

fn tile<'a>(s: Section, size: f32, radius: f32, look: &Look) -> Element<'a, Msg> {
    crate::widgets::tile(s.info(), size, radius, look.dark)
}

fn hero<'a>(look: &Look) -> Element<'a, Msg> {
    let icon: Element<'a, Msg> = match lume_ui::lume_icons::svg_for_class("settings") {
        Some(bytes) => widget::svg(widget::svg::Handle::from_memory(bytes)).width(42).height(42).into(),
        None => tile(Section::General, 42.0, 10.0, look),
    };
    const SAYS: [&str; 2] = ["LumeOS 1.0", "Manage system information, storage, time zone and default applications."];
    let lines: [Element<'a, Msg>; 2] = if nevoa() {
        [
            widgets::styled::<Msg>(SAYS[0], Style::Title2, true, look.fg).into(),
            widgets::styled::<Msg>(SAYS[1], Style::Callout, false, look.fg_subtle).into(),
        ]
    } else {
        [
            text::<Msg>(SAYS[0], 17.0, look.fg, Weight::Bold).into(),
            text::<Msg>(SAYS[1], 12.5, look.fg_subtle, Weight::Normal).into(),
        ]
    };
    let copy = widget::column::with_children(lines)
    .spacing(2)
    .width(Length::Fill);
    let body = widget::row::with_children(vec![icon, widgets::words(copy)])
        .spacing(14)
        .align_y(Alignment::Center)
        .width(Length::Fill);
    if nevoa() {
        return widgets::card_lines(vec![widgets::line_least(body, lume_ui::tokens::now().group.row_min_h)], look);
    }
    card_pad(widget::container(body).padding(Padding { top: 14.0, bottom: 14.0, left: 0.0, right: 0.0 }), 16.0, look)
}

fn nav_row<'a>(s: Section, subtitle: &'static str, look: &Look) -> Element<'a, Msg> {
    let labels = widget::column::with_children(vec![
        text::<Msg>(s.info().label, 13.5, look.fg, Weight::Medium).into(),
        text::<Msg>(subtitle, 11.5, look.fg_subtle, Weight::Normal).into(),
    ])
    .spacing(1.5)
    .width(Length::Fill);
    let content = widget::row::with_children(vec![
        tile(s, 26.0, 7.0, look),
        labels.into(),
        glyph::<Msg>("chevron_right", 11.0, look.fg_subtle),
    ])
    .spacing(11)
    .align_y(Alignment::Center);
    let row = widget::container(content).height(ROW_H).padding([0, 15]).center_y(ROW_H).width(Length::Fill);
    widget::mouse_area(hover_bg(row, row_hover_color(look), RADIUS_CTL))
        .on_press(Msg::Open(s))
        .interaction(cosmic::iced::mouse::Interaction::Pointer)
        .into()
}
