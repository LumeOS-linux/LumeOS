//! The Clipsync island (ClipsyncIsland.qml + ClipsyncView.qml): devices sharing
//! the clipboard with per-device sync switches, and the hub's transfer history
//! (clicking an available non-secret item copies it back to this PC's clipboard).

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::{Alignment, Border, Color, ContentFit, Length, Padding, Subscription};
use cosmic::widget::{self, container, text};
use lume_shell_core::clipsync;
use lume_ui::palette;
use lume_ui::shell::{edge_fade, fast_wheel, row, switch};
use lume_ui::text::Style;

use super::kit::{self, PAD, nevoa};
use super::{Cx, Screen, Shared, Surface};

/// What does not fit on its line ends in "…".
const ONE_LINE: Ellipsize = Ellipsize::End(EllipsizeHeightLimit::Lines(1));
/// Icon/thumbnail column width shared by Devices and History (`ClipsyncView.qml`).
const SLOT: f32 = 30.0;
/// Circular icon disc diameter (`MenuIconDisc.qml`).
const DISC: f32 = 26.0;
const DEV_ROW_H: f32 = 40.0;
const HIST_ROW_H: f32 = 44.0;
/// 6 history rows before scrolling (`ClipsyncView.qml`: `maxListH: 264`).
const MAX_LIST_H: f32 = 264.0;
/// ~2 rows per mouse-wheel notch (`ClipsyncView.qml`: `FastWheel { step: 88 }`).
const WHEEL_STEP: f32 = 88.0;
/// Grace before an unconfirmed optimistic switch falls back to the hub file.
const SETTLE_TIMEOUT: Duration = Duration::from_millis(3000);

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

#[derive(Debug, Clone)]
pub enum Msg {
    /// Fresh hub and history snapshot from the inotify watcher.
    Changed(clipsync::Hub, Vec<clipsync::Item>),
    /// User toggled sync for a device.
    ToggleSync(String, bool),
    /// One-shot `clipsync.py sync` finished.
    SyncDone(String, Result<(), String>),
    /// Fallback timer expired: drop optimistic switches not backed by the hub file.
    SettleSync(u64),
    /// User clicked an available history item to copy it again.
    Recopy(i64),
    /// One-shot `clipsync.py recopiar` finished.
    RecopyDone(Result<(), String>),
    /// History list viewport changed (drives the edge fade).
    Scrolled(fast_wheel::Viewport),
}

pub struct Clipsync {
    hub: clipsync::Hub,
    items: Vec<clipsync::Item>,
    /// Verified on-disk thumbnail handles, refreshed on `Msg::Changed` so `view()` never stats.
    thumbs: BTreeMap<i64, widget::image::Handle>,
    /// Clock "Yesterday"/dates are measured against (set on open and refresh).
    now: chrono::DateTime<chrono::Local>,
    /// Optimistic switch states shown until the hub writes back or the command fails.
    sync_pending: BTreeMap<String, bool>,
    sync_queue: VecDeque<(String, bool)>,
    sync_inflight: Option<String>,
    settle_epoch: u64,
    recopying: Option<i64>,
    last_error: Option<String>,
    scroll: Option<fast_wheel::Viewport>,
}

impl Default for Clipsync {
    fn default() -> Self {
        Self {
            hub: clipsync::Hub::default(),
            items: Vec::new(),
            thumbs: BTreeMap::new(),
            now: chrono::Local::now(),
            sync_pending: BTreeMap::new(),
            sync_queue: VecDeque::new(),
            sync_inflight: None,
            settle_epoch: 0,
            recopying: None,
            last_error: None,
            scroll: None,
        }
    }
}

impl Clipsync {
    fn sync_on(&self, id: &str) -> bool {
        self.sync_pending.get(id).copied().unwrap_or_else(|| !self.hub.is_paused(id))
    }

    /// Drops optimistic switch states that the hub file now agrees with.
    fn settle_sync(&mut self) {
        self.sync_pending.retain(|id, want| *want != !self.hub.is_paused(id));
    }

    fn next_sync_task(&mut self) -> Task<Msg> {
        if self.sync_inflight.is_some() {
            return Task::none();
        }
        let Some((id, on)) = self.sync_queue.pop_front() else {
            return Task::none();
        };
        self.sync_inflight = Some(id.clone());
        cosmic::task::future(async move {
            let res = clipsync::set_sync(&id, on).await;
            Msg::SyncDone(id, res)
        })
    }

    fn status_line(&self) -> String {
        if !self.sync_on(clipsync::SELF_ID) {
            return "Sync off on this PC".into();
        }
        if !self.hub.active() {
            return "Stopped".into();
        }
        let peers = self.hub.active_peers();
        if peers.is_empty() { "Active".into() } else { format!("Active · {}", peers.join(", ")) }
    }

    fn rebuild_thumbs(&mut self) {
        self.thumbs.clear();
        for item in &self.items {
            if let Some(p) = item.thumb_path()
                && p.is_file()
            {
                self.thumbs.insert(item.id, widget::image::Handle::from_path(p));
            }
        }
    }
}

impl Surface for Clipsync {
    const NAMESPACE: &'static str = "lume_clipsync_island";
    type Msg = Msg;
    const WIDTH: f32 = 340.0;
    const SERVICES: &'static [&'static str] = &[];

    fn on_warm(&mut self, _: &Shared) -> Task<Msg> {
        // One-shot initial snapshot of peers & clipboard history; stream drops immediately.
        cosmic::iced::Task::future(async {
            use cosmic::iced::futures::StreamExt;
            let mut s = std::pin::pin!(clipsync::watch());
            tokio::time::timeout(std::time::Duration::from_secs(5), s.next())
                .await
                .ok()
                .flatten()
        })
        .then(|opt| match opt {
            Some((hub, items)) => Task::done(cosmic::Action::App(Msg::Changed(hub, items))),
            None => Task::none(),
        })
    }

    fn on_open(&mut self, _: &Shared, _: &Screen) -> Task<Msg> {
        self.now = chrono::Local::now();
        self.last_error = None;
        self.scroll = None;
        Task::none()
    }

    fn on_close(&mut self) {
        self.scroll = None;
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if open { Subscription::run(watch_stream) } else { Subscription::none() }
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Changed(hub, items) => {
                let prev_devs = self.hub.device_ids().len();
                let prev_rows = self.items.len().min(6);
                let prev_empty = self.items.is_empty();
                self.hub = hub;
                self.items = items;
                self.now = chrono::Local::now();
                self.rebuild_thumbs();
                self.settle_sync();
                if self.items.is_empty() {
                    self.scroll = None;
                }
                if self.hub.device_ids().len() != prev_devs
                    || self.items.len().min(6) != prev_rows
                    || self.items.is_empty() != prev_empty
                {
                    cx.remeasure();
                }
            }
            Msg::ToggleSync(id, on) => {
                if id.is_empty() {
                    return Task::none();
                }
                if self.last_error.take().is_some() {
                    cx.remeasure();
                }
                self.sync_pending.insert(id.clone(), on);
                self.sync_queue.retain(|(q, _)| q != &id);
                self.sync_queue.push_back((id, on));
                return self.next_sync_task();
            }
            Msg::SyncDone(id, res) => {
                self.sync_inflight = None;
                let mut tasks = Vec::new();
                match res {
                    Ok(()) => {
                        self.settle_sync();
                        if !self.sync_pending.is_empty() {
                            self.settle_epoch += 1;
                            let epoch = self.settle_epoch;
                            tasks.push(cosmic::task::future(async move {
                                tokio::time::sleep(SETTLE_TIMEOUT).await;
                                Msg::SettleSync(epoch)
                            }));
                        }
                    }
                    Err(err) => {
                        // Keep a newer queued click for the same device; otherwise revert to the hub file.
                        if !self.sync_queue.iter().any(|(q, _)| q == &id) {
                            self.sync_pending.remove(&id);
                        }
                        self.last_error = Some(err);
                        cx.remeasure();
                    }
                }
                tasks.push(self.next_sync_task());
                return Task::batch(tasks);
            }
            Msg::SettleSync(epoch) => {
                if epoch == self.settle_epoch {
                    let inflight = self.sync_inflight.as_deref();
                    let queue = &self.sync_queue;
                    self.sync_pending.retain(|id, _| {
                        inflight == Some(id.as_str()) || queue.iter().any(|(q, _)| q == id)
                    });
                }
            }
            Msg::Recopy(id) => {
                if self.recopying.is_some() {
                    return Task::none();
                }
                if self.last_error.take().is_some() {
                    cx.remeasure();
                }
                self.recopying = Some(id);
                return cosmic::task::future(async move { Msg::RecopyDone(clipsync::recopy(id).await) });
            }
            Msg::RecopyDone(res) => {
                self.recopying = None;
                match res {
                    // The copy landed: step out of the way (the clip toast takes over).
                    Ok(()) => cx.close(),
                    Err(err) => {
                        self.last_error = Some(err);
                        cx.remeasure();
                    }
                }
            }
            Msg::Scrolled(vp) => {
                self.scroll = Some(vp);
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let mut col: Vec<Element<'static, Msg>> = Vec::new();

        // --- Header: title + status ---
        if nevoa() {
            col.push(kit::head(look, "Clipsync", None));
        } else {
            col.push(
                container(kit::title("Clipsync", look.fg))
                    .padding([0, PAD as u16])
                    .height(20)
                    .align_y(Alignment::Center)
                    .into(),
            );
            col.push(kit::gap(4.0));
        }
        col.push(
            container(
                text(self.status_line())
                    .size(lume_ui::text::px(12.0))
                    .ellipsize(ONE_LINE)
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([0, PAD as u16])
            .width(Length::Fill)
            .height(if nevoa() { Style::Callout.line_height() } else { 18.0 })
            .clip(true)
            .into(),
        );

        // --- Devices ---
        part(&mut col, look, "Devices", (12.0, 8.0));

        for id in self.hub.device_ids() {
            let sync_on = self.sync_on(&id);
            let on = sync_on && self.hub.is_active(&id);
            col.push(device_row(look, &id, sync_on, on, shared.animations));
        }

        // --- History ---
        part(&mut col, look, "History", (6.0, 2.0));

        if self.items.is_empty() && nevoa() {
            col.push(kit::note(look, "Nothing yet".into()));
        } else if self.items.is_empty() {
            let quiet = palette::over(look.card.bg, look.fg_subtle, 0.8);
            col.push(
                container(text("Nothing yet").size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(quiet)))
                    .padding([0, PAD as u16])
                    .height(28)
                    .align_y(Alignment::Center)
                    .into(),
            );
        } else {
            let rows: Vec<Element<'static, Msg>> = self
                .items
                .iter()
                .map(|item| {
                    let thumb = self.thumbs.get(&item.id);
                    let busy = self.recopying == Some(item.id);
                    history_row(look, item, thumb, busy, self.now)
                })
                .collect();
            let content_h = self.items.len() as f32 * HIST_ROW_H;
            let list_h = content_h.min(MAX_LIST_H);
            let (top_fade, bottom_fade) = match self.scroll {
                Some(vp) => (vp.above(edge_fade::DEFAULT_HEIGHT), vp.below(edge_fade::DEFAULT_HEIGHT)),
                None => (0.0, if content_h > MAX_LIST_H + 0.5 { 1.0 } else { 0.0 }),
            };
            let list = fast_wheel::fast_wheel(row::hover_gate(widget::column::with_children(rows)))
                .width(Length::Fill)
                .height(list_h)
                .step(WHEEL_STEP)
                .animations(shared.animations)
                .on_scroll(Msg::Scrolled);
            col.push(edge_fade::edge_fade_strength(list, look.card.bg, top_fade, bottom_fade, edge_fade::DEFAULT_HEIGHT));
        }

        // --- Last error, only when there is one ---
        if let Some(err) = &self.last_error {
            col.push(
                container(text(err.clone()).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.danger)))
                    .padding(Padding { top: 4.0, right: PAD, bottom: 2.0, left: PAD })
                    .width(Length::Fill)
                    .into(),
            );
        }

        if nevoa() {
            col.push(kit::gap(4.0));
        }
        kit::column(col)
    }
}

fn watch_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    use cosmic::iced::futures::StreamExt;
    clipsync::watch().map(|(hub, items)| Msg::Changed(hub, items))
}

/// The hairline over a group of rows, and its title, with `air` above: today's, and the new look's over the rule's own.
fn part(col: &mut Vec<Element<'static, Msg>>, look: &crate::Look, title: &str, (air, new_air): (f32, f32)) {
    if nevoa() {
        col.extend([kit::gap(new_air), kit::rule(look), kit::heading(look, title.into(), None)]);
    } else {
        col.extend([kit::gap(air), kit::divider(look), kit::gap(8.0), section_heading(title, look.fg_subtle)]);
    }
}

/// The corners of a row's veil, and of a picture in its place for an icon.
fn corners() -> (f32, f32) {
    let r = lume_ui::tokens::now().control.radius;
    if nevoa() { (r, r) } else { (8.0, 7.0) }
}

fn section_heading<M: 'static>(label: &str, color: Color) -> Element<'static, M> {
    container(text(label.to_string()).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(color)))
        .padding([0, PAD as u16])
        .height(18)
        .align_y(Alignment::Center)
        .into()
}

/// Circular icon disc (`MenuIconDisc.qml`), flat and opaque over `card.bg`.
fn icon_disc<M: 'static>(
    look: &crate::Look,
    icon_name: &'static str,
    on: bool,
    dimmed: bool,
) -> Element<'static, M> {
    if nevoa() {
        let ink = if dimmed { palette::over(look.card.bg, look.fg, 0.5) } else { kit::disc_ink(look, on) };
        let glyph = container(kit::icon(icon_name, 14.0, ink)).center(DISC);
        return container(kit::disc(look, DISC / 2.0, on.then_some(look.accent), glyph)).center(SLOT).into();
    }
    let alpha = if look.dark { 0.14 } else { 0.10 } * if dimmed { 0.5 } else { 1.0 };
    let bg = if on { look.accent } else { palette::over(look.card.bg, look.fg, alpha) };
    let fg = if on {
        look.fg_on_accent
    } else if dimmed {
        palette::over(look.card.bg, look.fg, 0.5)
    } else {
        look.fg
    };
    let disc = container(kit::icon(icon_name, 14.0, fg))
        .width(DISC)
        .height(DISC)
        .center_x(DISC)
        .center_y(DISC)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(bg.into()),
            border: Border { radius: (DISC / 2.0).into(), ..Default::default() },
            ..Default::default()
        })));
    container(disc).width(SLOT).height(SLOT).center_x(SLOT).center_y(SLOT).into()
}

fn device_row(look: &crate::Look, id: &str, sync_on: bool, on: bool, animations: bool) -> Element<'static, Msg> {
    let dimmed = !sync_on;
    let fg = if dimmed { palette::over(look.card.bg, look.fg, 0.5) } else { look.fg };
    let fg_subtle = if dimmed { palette::over(look.card.bg, look.fg_subtle, 0.5) } else { look.fg_subtle };
    let subtitle = if !sync_on {
        "Sync off"
    } else if on {
        "Clipboard active"
    } else {
        "Offline"
    };

    let disc = icon_disc(look, device_icon(id), on, dimmed);
    let labels = container(
        widget::column::with_children(vec![
            text(clipsync::name_of(id).to_string())
                .size(lume_ui::text::px(13.0))
                .ellipsize(ONE_LINE)
                .class(cosmic::style::Text::Color(fg))
                .into(),
            text(subtitle)
                .size(lume_ui::text::px(11.0))
                .ellipsize(ONE_LINE)
                .class(cosmic::style::Text::Color(fg_subtle))
                .into(),
        ]),
    )
    .width(Length::Fill)
    .clip(true);

    let dev_id = id.to_string();
    let toggle = switch::switch(sync_on, move |next| Msg::ToggleSync(dev_id.clone(), next), *look)
        .compact()
        .animated(animations)
        .view();

    container(
        widget::row::with_children(vec![disc, labels.into(), toggle])
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .padding([0, PAD as u16])
    .width(Length::Fill)
    .height(DEV_ROW_H)
    .align_y(Alignment::Center)
    .into()
}

fn history_row(
    look: &crate::Look,
    item: &clipsync::Item,
    thumb: Option<&widget::image::Handle>,
    busy: bool,
    now: chrono::DateTime<chrono::Local>,
) -> Element<'static, Msg> {
    let clickable = item.clickable();
    let dimmed = !item.available;
    let fg = if dimmed { palette::over(look.card.bg, look.fg, 0.5) } else { look.fg };
    let fg_subtle = if dimmed { palette::over(look.card.bg, look.fg_subtle, 0.5) } else { look.fg_subtle };

    let leading: Element<'static, Msg> = match thumb {
        Some(handle) => widget::image(handle.clone())
            .width(SLOT)
            .height(SLOT)
            .content_fit(ContentFit::Cover)
            .border_radius(corners().1)
            .opacity(if dimmed { 0.5_f32 } else { 1.0_f32 })
            .into(),
        None => icon_disc(look, item_icon(item), false, dimmed),
    };

    let labels = container(
        widget::column::with_children(vec![
            text(primary_text(item))
                .size(lume_ui::text::px(13.0))
                .ellipsize(ONE_LINE)
                .class(cosmic::style::Text::Color(fg))
                .into(),
            text(secondary_text(item, now))
                .size(lume_ui::text::px(11.0))
                .ellipsize(ONE_LINE)
                .class(cosmic::style::Text::Color(fg_subtle))
                .into(),
        ]),
    )
    .width(Length::Fill)
    .clip(true);

    let mut row_items: Vec<Element<'static, Msg>> = vec![leading, labels.into()];
    if busy {
        row_items.push(
            text("…")
                .size(lume_ui::text::px(12.0))
                .class(cosmic::style::Text::Color(fg_subtle))
                .into(),
        );
    }

    let inner = container(widget::row::with_children(row_items).spacing(10).align_y(Alignment::Center))
        .padding([0, 8])
        .width(Length::Fill)
        .height(HIST_ROW_H)
        .align_y(Alignment::Center);

    let body: Element<'static, Msg> = if clickable {
        let button = widget::button::custom(inner)
            .width(Length::Fill)
            .padding(0)
            .class(kit::bare_button(fg, corners().0))
            .on_press(Msg::Recopy(item.id));
        kit::row_veil(look, button, corners().0).into()
    } else {
        inner.into()
    };

    // 6 px outer margin + 8 px inner padding = 14 px (`PAD`) text alignment.
    container(body).padding([0, 6]).width(Length::Fill).into()
}

fn device_icon(id: &str) -> &'static str {
    match id {
        "lume" => "computer",
        id if id.contains("phone") => "device_phone_portrait",
        id if id.contains("tab") => "device_tablet_portrait",
        _ => "devices",
    }
}

fn item_icon(item: &clipsync::Item) -> &'static str {
    if item.secret {
        "lock_fill"
    } else if item.is_image() {
        "image"
    } else {
        "notes"
    }
}

fn primary_text(item: &clipsync::Item) -> String {
    if item.secret {
        return "Password".into();
    }
    if item.is_image() {
        return format!("Image · {}", clipsync::size_text(item.size));
    }
    let collapsed: String = item.preview.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed.is_empty() {
        // Cap shaped length well past the 340 px card so huge pastes stay cheap.
        let mut chars = collapsed.chars();
        let head: String = chars.by_ref().take(120).collect();
        return if chars.next().is_some() { format!("{head}…") } else { head };
    }
    let unit = if item.size == 1 { "char" } else { "chars" };
    format!("Text · {} {unit}", item.size)
}

fn secondary_text(item: &clipsync::Item, now: chrono::DateTime<chrono::Local>) -> String {
    let from = if item.from.is_empty() { "?" } else { clipsync::name_of(&item.from) };
    let mut s = from.to_string();
    if !item.to.is_empty() {
        let to: Vec<&str> = item.to.iter().map(|id| clipsync::name_of(id)).collect();
        s.push_str(" → ");
        s.push_str(&to.join(", "));
    }
    s.push_str(" · ");
    s.push_str(&stamp(item.ts, now));
    if item.secret {
        // Never kept, so there is nothing to expire; with no one it went to, it stayed here.
        if item.to.is_empty() {
            s.push_str(" · not sent");
        }
    } else if !item.available {
        s.push_str(" · expired");
    }
    s
}

/// Formats an epoch-ms timestamp: `19:58` today · `Yesterday 19:58` · `3 Dec 19:58`.
fn stamp(ms: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::{Datelike, TimeZone, Timelike};
    let Some(dt) = chrono::Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    let hm = format!("{:02}:{:02}", dt.hour(), dt.minute());
    let today = now.date_naive();
    let date = dt.date_naive();
    if date >= today {
        hm
    } else if Some(date) == today.pred_opt() {
        format!("Yesterday {hm}")
    } else {
        let month = MONTHS.get(dt.month0() as usize).copied().unwrap_or("");
        format!("{} {month} {hm}", dt.day())
    }
}
