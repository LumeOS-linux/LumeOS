//! Storage (StoragePage.qml): removable block devices (mount / unmount / eject
//! via `udisksctl`) and local mounted filesystems with capacity bars.
//!
//! Read off the UI thread once per visit (`new`/`shown`) and after device
//! actions; no idle polling.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Subscription, Task};
use cosmic::widget;

use super::Ctx;
use crate::look::Look;
use crate::icons::glyph;
use crate::widgets::{self, card_pad, fill, hover_bg, label, list_row, page, row_hover_color, text, text_button};
use lume_settings_core::storage::{self, DeviceAction, MountInfo, RemovableDevice, StorageState};

pub struct Page {
    state: StorageState,
    loaded: bool,
    busy_device: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(StorageState),
    Action(DeviceAction, String),
    ActionDone(Result<(), String>),
}

fn read() -> Task<Msg> {
    Task::future(async {
        let state = tokio::task::spawn_blocking(storage::read).await.unwrap_or_default();
        Msg::Read(state)
    })
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        (Page { state: StorageState::default(), loaded: false, busy_device: None }, read())
    }

    /// Mounted filesystems and removable drives can change between visits.
    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(state) => {
                self.state = state;
                self.loaded = true;
            }
            Msg::Action(action, device) => {
                self.busy_device = Some(device.clone());
                return Task::future(async move {
                    let res = tokio::task::spawn_blocking(move || storage::run_device_action(action, &device))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                    Msg::ActionDone(res)
                });
            }
            Msg::ActionDone(res) => {
                self.busy_device = None;
                if let Err(e) = res {
                    log::warn!("storage: {e}");
                }
                return read();
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        if widgets::nevoa() {
            return self.new_view(look);
        }
        let mut blocks: Vec<Element<'a, Msg>> = Vec::with_capacity(3);

        if !self.state.removable.is_empty() {
            let n = self.state.removable.len();
            let mut col = widget::column::with_capacity(n * 2);
            for (i, dev) in self.state.removable.iter().enumerate() {
                if i > 0 {
                    col = col.push(fill(look.row_divider, Length::Fill, 1));
                }
                col = col.push(removable_row(dev, self.busy_device.as_deref() == Some(dev.device.as_str()), look));
            }
            blocks.push(crate::widgets::group_flush("Removable Devices", card_pad(col, 14.0, look), look));
        }

        let fs_card = if self.state.mounts.is_empty() {
            let empty = if !self.loaded { "Loading…" } else { "No filesystems found." };
            card_pad(
                widget::container(label(empty, 12.0, look.fg_subtle)).center_x(Length::Fill).padding([14, 0]),
                2.0,
                look,
            )
        } else {
            let rows = self.state.mounts.iter().enumerate().map(|(i, m)| hover_bg(list_row(mount_row(m, look), 70.0, i == 0, look), row_hover_color(look), crate::widgets::RADIUS_ROW));
            card_pad(widget::column::with_children(rows), 2.0, look)
        };
        blocks.push(crate::widgets::group_at(blocks.is_empty(), "Filesystems", fs_card, look));
        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());

        page(blocks)
    }

    fn new_view<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let row_h = lume_ui::tokens::now().group.row_min_h;
        let mut blocks: Vec<Element<'a, Msg>> = Vec::with_capacity(3);
        if !self.state.removable.is_empty() {
            let rows = self.state.removable.iter().map(|dev| {
                let busy = self.busy_device.as_deref() == Some(dev.device.as_str());
                widgets::line_least(new_removable_row(dev, busy, look), row_h)
            });
            blocks.push(widgets::group_flush("Removable Devices", widgets::card_lines(rows.collect(), look), look));
        }
        let rows = if self.state.mounts.is_empty() {
            vec![widgets::empty_line(if self.loaded { "No filesystems found." } else { "Loading…" }, look)]
        } else {
            self.state.mounts.iter().map(|m| widgets::line_least(new_mount_row(m, look), row_h)).collect()
        };
        blocks.push(widgets::group_at(blocks.is_empty(), "Filesystems", widgets::card_lines(rows, look), look));
        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

/// Its name, and what is under it.
fn device_words(dev: &RemovableDevice) -> (&str, String) {
    let title = if dev.model.is_empty() { dev.device.as_str() } else { dev.model.as_str() };
    let subtitle = if dev.mountpoint.is_empty() {
        format!("{} · {}", dev.device, dev.size)
    } else {
        format!("{} · {} · {}", dev.device, dev.size, dev.mountpoint)
    };
    (title, subtitle)
}

/// Its two buttons, off while it is `busy`.
fn device_buttons<'a>(dev: &'a RemovableDevice, busy: bool, look: &Look) -> [Element<'a, Msg>; 2] {
    let (toggle_label, toggle_action) =
        if dev.mountpoint.is_empty() { ("Mount", DeviceAction::Mount) } else { ("Unmount", DeviceAction::Unmount) };
    [
        text_button(toggle_label).view((!busy).then(|| Msg::Action(toggle_action, dev.device.clone())), look),
        text_button("Eject").view((!busy).then(|| Msg::Action(DeviceAction::Eject, dev.device.clone())), look),
    ]
}

fn new_removable_row<'a>(dev: &'a RemovableDevice, busy: bool, look: &Look) -> Element<'a, Msg> {
    let (title, subtitle) = device_words(dev);
    let gap = lume_ui::tokens::now().group.row_gap;
    let buttons = widget::row::with_children(device_buttons(dev, busy, look)).spacing(gap);
    widgets::lead_row(glyph::<Msg>("usb", 18.0, look.fg), title, Some(subtitle.into()), buttons, look)
}

/// A disk: what it is, how full, and in numbers. From 90 % on it is in red.
fn new_mount_row<'a>(m: &'a MountInfo, look: &Look) -> Element<'a, Msg> {
    use lume_ui::shell::level::{Kind, level};
    use lume_ui::text::{Style, mono};
    let (ink, kind) = if m.pct >= 0.90 { (look.palette.danger, Kind::Stop) } else { (look.fg, Kind::Neutral) };
    let source = mono(format!("{}  ·  {}", m.source, m.fstype), Style::Footnote)
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(look.fg_subtle));
    let words = widget::column::with_children(vec![
        widgets::styled::<Msg>(m.target.as_str(), Style::Body, true, look.fg).wrapping(Wrapping::None).into(),
        source.into(),
    ])
    .spacing(1);
    let top = widget::row::with_children(vec![
        glyph("storage", 18.0, ink),
        widget::container(words).width(Length::Fill).clip(true).into(),
        widgets::styled::<Msg>(format!("{}%", (m.pct * 100.0).round() as u32), Style::Callout, true, ink).into(),
    ])
    .spacing(10)
    .align_y(Alignment::Center);
    widget::column::with_children(vec![
        top.into(),
        level(m.pct as f32, kind, look.palette),
        widgets::styled::<Msg>(usage_words(m), Style::Footnote, false, look.fg_subtle).into(),
    ])
    .spacing(6)
    .padding([4, 0])
    .width(Length::Fill)
    .into()
}

fn usage_words(m: &MountInfo) -> String {
    format!(
        "{} free of {}  ·  {} used",
        storage::fmt_bytes(m.avail),
        storage::fmt_bytes(m.size),
        storage::fmt_bytes(m.used),
    )
}

fn removable_row<'a>(dev: &'a RemovableDevice, busy: bool, look: &Look) -> Element<'a, Msg> {
    let (title, subtitle) = device_words(dev);
    let [toggle, eject] = device_buttons(dev, busy, look);

    let info = widget::column::with_children(vec![
        text::<Msg>(title, crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW).wrapping(Wrapping::None).into(),
        text::<Msg>(subtitle, crate::widgets::FONT_SUB, look.fg_subtle, crate::widgets::WEIGHT_BODY).wrapping(Wrapping::None).into(),
    ])
    .spacing(1);

    widget::row::with_children(vec![
        glyph("usb", 18.0, look.fg),
        widget::container(info).width(Length::Fill).clip(true).into(),
        toggle,
        eject,
    ])
    .spacing(10)
    .padding([10, 12])
    .align_y(Alignment::Center)
    .into()
}

fn mount_row<'a>(m: &'a MountInfo, look: &Look) -> Element<'a, Msg> {
    // >= 90% switches icon, percentage and bar to danger (matches StoragePage.qml).
    let full = m.pct >= 0.90;
    let status = if full { look.palette.danger } else { look.fg };
    // Theme.trackFilled.
    let bar = if full {
        look.palette.danger
    } else if look.dark {
        Color::from_rgb8(0xF5, 0xF5, 0xF7)
    } else {
        Color::from_rgb8(0x3A, 0x3A, 0x3C)
    };

    let meta = widget::column::with_children(vec![
        text::<Msg>(m.target.as_str(), 13.0, look.fg, Weight::Semibold).wrapping(Wrapping::None).into(),
        widget::text(format!("{}  ·  {}", m.source, m.fstype))
            .size(9.0)
            .line_height(cosmic::iced::widget::text::LineHeight::Absolute(11.0.into()))
            .font(Font::MONOSPACE)
            .class(cosmic::style::Text::Color(look.fg_subtle))
            .wrapping(Wrapping::None)
            .into(),
    ])
    .spacing(1);

    let top = widget::row::with_children(vec![
        glyph("storage", 18.0, status),
        widget::container(meta).width(Length::Fill).clip(true).into(),
        text::<Msg>(format!("{}%", (m.pct * 100.0).round() as u32), 12.0, status, Weight::Semibold).into(),
    ])
    .spacing(10)
    .align_y(Alignment::Center);

    widget::column::with_children(vec![
        top.into(),
        usage_bar(m.pct, look.palette.card.track, bar),
        text::<Msg>(usage_words(m), 10.0, look.fg_subtle, Weight::Normal).into(),
    ])
    .spacing(6)
    .padding([0, 12])
    .width(Length::Fill)
    .into()
}

/// 6 px rounded usage bar (track + filled portion) without animations.
fn usage_bar<'a>(pct: f64, track: Color, fill: Color) -> Element<'a, Msg> {
    let filled = ((pct.clamp(0.0, 1.0) * 1000.0).round() as u16).min(1000);
    let rounded = |color: Color| {
        cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: 3.0.into(), ..Default::default() },
            ..Default::default()
        }))
    };

    let inner: Element<'a, Msg> = if filled == 0 {
        widget::Space::new().width(Length::Fill).height(6).into()
    } else if filled >= 1000 {
        widget::container(widget::Space::new()).width(Length::Fill).height(6).class(rounded(fill)).into()
    } else {
        widget::row::with_children(vec![
            widget::container(widget::Space::new())
                .width(Length::FillPortion(filled))
                .height(6)
                .class(rounded(fill))
                .into(),
            widget::Space::new().width(Length::FillPortion(1000 - filled)).height(6).into(),
        ])
        .into()
    };

    widget::container(inner).width(Length::Fill).height(6).class(rounded(track)).into()
}
