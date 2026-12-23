//! The Media island (MediaIsland.qml): cover art, track metadata, macOS-style
//! capsule scrubber with drag preview and seek-on-release, and 5-button
//! transport (shuffle · prev · play/pause · next · loop) with wheel source
//! cycling.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse};
use cosmic::iced::widget::stack;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{
    Alignment, Background, Border, Color, ContentFit, Event, Length, Padding, Rectangle, Size, Subscription, window,
};
use cosmic::widget::{self, container, mouse_area, svg, text};
use lume_shell_core::media::{self, Command, Loop, Player};
use lume_ui::text::Style;
use lume_ui::{anim, palette};

use super::clipboard::picker::Skin;
use super::kit::{self, nevoa};
use super::{Cx, Placement, Screen, Shared, Surface};
use crate::{F7_SCALE, Look, symbols};

const CARD_H: f32 = 162.0;
const COVER_SIZE: f32 = 52.0;
const COVER_RADIUS: f32 = 9.0; // Theme.radiusRow
const SCRUBBER_H: f32 = 14.0;
const TRACK_IDLE_H: f32 = 4.0;
const TRACK_HOT_H: f32 = 7.0;

// Inline Material 24x24 paths for glyphs not bundled in assets/icons.
const SWAP_HORIZ_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6.99 11L3 15l3.99 4v-3H14v-2H6.99v-3zM21 9l-3.99-4v3H10v2h7.01v3L21 9z"/></svg>"#;
const SHUFFLE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M10.59 9.17L5.41 4 4 5.41l5.17 5.17 1.42-1.41zM14.5 4l2.04 2.04L4 18.59 5.41 20 17.96 7.46 20 9.5V4h-5.5zm.33 9.41l-1.41 1.41 3.13 3.13L14.5 20H20v-5.5l-2.04 2.04-3.13-3.13z"/></svg>"#;
const REPEAT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M7 7h10v3l4-4-4-4v3H5v6h2V7zm10 10H7v-3l-4 4 4 4v-3h12v-6h-2v4z"/></svg>"#;
const REPEAT_ONE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M7 7h10v3l4-4-4-4v3H5v6h2V7zm10 10H7v-3l-4 4 4 4v-3h12v-6h-2v4zm-4-2V9h-1l-2 1v1h1.5v4H13z"/></svg>"#;

#[derive(Debug, Clone)]
pub enum Msg {
    Tick,
    Sync,
    ArtLoaded(String, Option<PathBuf>),
    SeekDrag(f32),
    SeekRelease(f32),
    PlayPause,
    Previous,
    Next,
    ToggleShuffle,
    CycleLoop,
    CycleSource(i32),
    Wheel(f32),
}

/// Anchors the visual position at the seek destination until the player reports
/// the new position, avoiding the jump-back glitch (MediaIsland.qml).
struct SeekHold {
    bus: String,
    track_id: String,
    prev_at: Instant,
    target_us: i64,
    at: Instant,
}

#[derive(Default)]
pub struct Media {
    /// Active player's playing state, gating the 500 ms clock subscription.
    playing: Cell<bool>,
    /// True once a player has been seen during this open session.
    had_player: bool,
    /// Cached local art paths keyed by MPRIS `art_url` (`None` = failed).
    art_cache: HashMap<String, Option<PathBuf>>,
    /// URL currently being resolved by `media::art_file`.
    art_inflight: Option<String>,
    /// Live scrubber drag fraction (`0.0..=1.0`).
    seek_drag: Option<f32>,
    /// Post-release seek anchor until MPRIS settles.
    seek_hold: Option<SeekHold>,
    /// Wheel accumulator and anti-burst timestamps (Media.qml `wheelCycle`).
    wheel_acc: f32,
    wheel_at: Option<Instant>,
    cycle_at: Option<Instant>,
}

impl Media {
    fn sync_from_shared(&mut self, shared: &Shared) -> (Task<Msg>, bool) {
        let cur = shared.media.current();
        let should_close = self.had_player && cur.is_none();
        if let Some(p) = cur {
            self.had_player = true;
            self.playing.set(p.playing);
            if let Some(hold) = &self.seek_hold {
                let settled = p.bus != hold.bus
                    || p.track_id != hold.track_id
                    || (p.position_at != hold.prev_at && (p.position_us - hold.target_us).abs() < 3_000_000)
                    || hold.at.elapsed() >= Duration::from_secs(2);
                if settled {
                    self.seek_hold = None;
                }
            }
        } else {
            self.playing.set(false);
            self.seek_drag = None;
            self.seek_hold = None;
        }
        (self.maybe_load_art(shared), should_close)
    }

    fn maybe_load_art(&mut self, shared: &Shared) -> Task<Msg> {
        let Some(p) = shared.media.current() else {
            return Task::none();
        };
        let url = p.art_url.as_str();
        if url.is_empty()
            || self.art_cache.contains_key(url)
            || self.art_inflight.as_deref() == Some(url)
        {
            return Task::none();
        }
        let owned = url.to_string();
        self.art_inflight = Some(owned.clone());
        let key = owned.clone();
        cosmic::iced::Task::perform(
            async move { (key, media::art_file(&owned).await) },
            |(url, path)| cosmic::Action::App(Msg::ArtLoaded(url, path)),
        )
    }

    fn displayed_pos_us(&self, p: &Player) -> i64 {
        if let Some(frac) = self.seek_drag {
            if p.length_us > 0 {
                return ((f64::from(frac.clamp(0.0, 1.0)) * p.length_us as f64).round() as i64)
                    .clamp(0, p.length_us);
            }
            return 0;
        }
        if let Some(hold) = &self.seek_hold {
            let active_hold = p.bus == hold.bus
                && p.track_id == hold.track_id
                && hold.at.elapsed() < Duration::from_secs(2)
                && (p.position_at == hold.prev_at || (p.position_us - hold.target_us).abs() >= 3_000_000);
            if active_hold {
                let pos = if p.playing {
                    let rate = if p.rate.is_finite() && p.rate > 0.0 { p.rate } else { 1.0 };
                    hold.target_us.saturating_add((hold.at.elapsed().as_secs_f64() * 1_000_000.0 * rate) as i64)
                } else {
                    hold.target_us
                };
                return if p.length_us > 0 { pos.clamp(0, p.length_us) } else { pos.max(0) };
            }
        }
        p.position_now()
    }
}

impl Surface for Media {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_media_island";
    const WIDTH: f32 = 380.0;
    const MAX_HEIGHT: f32 = 170.0;
    const PLACEMENT: Placement = Placement::UnderPill;
    const SERVICES: &'static [&'static str] = &["media"];
    /// Theme.qml `radiusIsland`: rounder than the popovers.
    const RADIUS: f32 = 22.0;

    fn on_open(&mut self, shared: &Shared, _: &Screen) -> Task<Msg> {
        self.seek_drag = None;
        self.seek_hold = None;
        self.wheel_acc = 0.0;
        self.wheel_at = None;
        self.had_player = shared.media.current().is_some();
        self.playing.set(shared.media.current().is_some_and(|p| p.playing));
        send_cmd(Command::Resync);
        let art = self.maybe_load_art(shared);
        Task::batch([art, sync_after(150)])
    }

    fn on_close(&mut self) {
        self.playing.set(false);
        self.had_player = false;
        self.seek_drag = None;
        self.seek_hold = None;
        self.wheel_acc = 0.0;
        self.wheel_at = None;
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if open && self.playing.get() {
            cosmic::iced::time::every(Duration::from_millis(500)).map(|_| Msg::Tick)
        } else {
            Subscription::none()
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Tick | Msg::Sync => {
                let (task, close) = self.sync_from_shared(cx.shared);
                if close {
                    cx.close();
                }
                return task;
            }
            Msg::ArtLoaded(url, path) => {
                if self.art_inflight.as_deref() == Some(url.as_str()) {
                    self.art_inflight = None;
                }
                if self.art_cache.len() > 32 {
                    self.art_cache.clear();
                }
                self.art_cache.insert(url, path);
                return self.maybe_load_art(cx.shared);
            }
            Msg::SeekDrag(frac) => {
                self.seek_drag = Some(frac.clamp(0.0, 1.0));
            }
            Msg::SeekRelease(frac) => {
                self.seek_drag = None;
                if let Some(p) = cx.shared.media.current()
                    && p.can_seek
                    && p.length_us > 0
                {
                    let target = ((f64::from(frac.clamp(0.0, 1.0)) * p.length_us as f64).round() as i64)
                        .clamp(0, p.length_us);
                    self.seek_hold = Some(SeekHold {
                        bus: p.bus.clone(),
                        track_id: p.track_id.clone(),
                        prev_at: p.position_at,
                        target_us: target,
                        at: Instant::now(),
                    });
                    send_cmd(Command::Seek(target));
                    return sync_after(200);
                }
            }
            Msg::PlayPause => {
                if let Some(p) = cx.shared.media.current()
                    && p.can_control
                {
                    // Start/stop the clock promptly; Sync reconciles with D-Bus.
                    self.playing.set(!p.playing);
                    send_cmd(Command::PlayPause);
                    return Task::batch([sync_after(150), sync_after(450)]);
                }
            }
            Msg::Previous => {
                if let Some(p) = cx.shared.media.current()
                    && p.can_control
                    && p.can_go_previous
                {
                    self.seek_hold = None;
                    send_cmd(Command::Previous);
                    return Task::batch([sync_after(150), sync_after(450)]);
                }
            }
            Msg::Next => {
                if let Some(p) = cx.shared.media.current()
                    && p.can_control
                    && p.can_go_next
                {
                    self.seek_hold = None;
                    send_cmd(Command::Next);
                    return Task::batch([sync_after(150), sync_after(450)]);
                }
            }
            Msg::ToggleShuffle => {
                if let Some(p) = cx.shared.media.current()
                    && p.can_control
                    && let Some(on) = p.shuffle
                {
                    send_cmd(Command::SetShuffle(!on));
                }
            }
            Msg::CycleLoop => {
                if let Some(p) = cx.shared.media.current()
                    && p.can_control
                    && let Some(mode) = p.loop_status
                {
                    send_cmd(Command::SetLoop(mode.next()));
                }
            }
            Msg::CycleSource(delta) => {
                if cx.shared.media.players.len() > 1 {
                    self.seek_drag = None;
                    self.seek_hold = None;
                    send_cmd(Command::Cycle(delta));
                    return Task::batch([sync_after(120), sync_after(350)]);
                }
            }
            Msg::Wheel(dy) => {
                if cx.shared.media.players.len() <= 1 {
                    return Task::none();
                }
                let now = Instant::now();
                if self.wheel_at.is_some_and(|t| now.saturating_duration_since(t) > Duration::from_millis(350)) {
                    self.wheel_acc = 0.0;
                }
                self.wheel_at = Some(now);
                self.wheel_acc += dy;
                if self.wheel_acc.abs() >= 1.0 {
                    let dir = if self.wheel_acc > 0.0 { -1 } else { 1 };
                    self.wheel_acc = 0.0;
                    if self.cycle_at.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(220)) {
                        return Task::none();
                    }
                    self.cycle_at = Some(now);
                    self.seek_drag = None;
                    self.seek_hold = None;
                    send_cmd(Command::Cycle(dir));
                    return Task::batch([sync_after(120), sync_after(350)]);
                }
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let state = shared.media;
        let cur = state.current();
        self.playing.set(cur.is_some_and(|p| p.playing));
        let multi = state.players.len() > 1;

        let art_path = cur
            .filter(|p| !p.art_url.is_empty())
            .and_then(|p| self.art_cache.get(&p.art_url))
            .and_then(Option::as_ref);

        let cover = cover_view(look, art_path);

        let title_str = cur
            .map(|p| {
                if !p.title.is_empty() {
                    p.title.as_str()
                } else if !p.identity.is_empty() {
                    p.identity.as_str()
                } else {
                    "Nothing playing"
                }
            })
            .unwrap_or("Nothing playing");
        let artist_str = cur.map(|p| p.artist.as_str()).unwrap_or("");
        let identity_str = cur.map(|p| p.identity.as_str()).unwrap_or("");

        let mut meta_col: Vec<Element<'a, Msg>> = vec![
            text(title_str.to_string())
                .size(if nevoa() { Style::Headline.size() } else { lume_ui::text::px(14.0) })
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
        ];
        if !artist_str.is_empty() {
            meta_col.push(
                text(artist_str.to_string())
                    .size(lume_ui::text::px(12.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            );
        }
        if !identity_str.is_empty() && identity_str != artist_str {
            let (source_fg, source_px) =
                if nevoa() { (look.fg_subtle, Style::Footnote.size()) } else { (palette::over(look.card.bg, look.fg_subtle, 0.7), lume_ui::text::px(9.0)) };
            meta_col.push(
                text(identity_str.to_string())
                    .size(source_px)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(source_fg))
                    .into(),
            );
        }

        let meta_box = container(widget::column::with_children(meta_col).spacing(2))
            .width(Length::Fill)
            .height(COVER_SIZE)
            .align_y(Alignment::Center)
            .clip(true)
            .padding(Padding { top: 0.0, bottom: 0.0, left: 12.0, right: if multi { 6.0 } else { 0.0 } });

        let mut top_items: Vec<Element<'a, Msg>> = vec![cover, meta_box.into()];
        if multi {
            top_items.push(
                container(source_button(look))
                    .height(COVER_SIZE)
                    .align_y(Alignment::Start)
                    .into(),
            );
        }

        let top_row = container(widget::row::with_children(top_items).align_y(Alignment::Center))
            .width(Length::Fill)
            .height(COVER_SIZE)
            .padding(Padding { top: 0.0, bottom: 0.0, left: 14.0, right: 14.0 });

        let (pos_us, len_us, can_seek) = match cur {
            Some(p) => (self.displayed_pos_us(p), p.length_us, p.can_seek && p.length_us > 0),
            None => (0, 0, false),
        };
        let frac = if len_us > 0 { (pos_us as f64 / len_us as f64).clamp(0.0, 1.0) as f32 } else { 0.0 };

        let progress_row = container(Scrubber {
            frac,
            enabled: can_seek,
            animated: shared.animations,
            rest_h: if nevoa() { lume_ui::tokens::now().level.height } else { TRACK_IDLE_H },
            track_color: if nevoa() { look.control.fill_2 } else { look.card.track },
            fill_color: look.fg,
            on_drag: Msg::SeekDrag,
            on_release: Msg::SeekRelease,
        })
        .width(Length::Fill)
        .height(SCRUBBER_H)
        .padding(Padding { top: 0.0, bottom: 0.0, left: 18.0, right: 18.0 });

        let elapsed_lbl = fmt_time_us(pos_us);
        let remaining_lbl = if len_us > 0 {
            format!("-{}", fmt_time_us((len_us - pos_us).max(0)))
        } else {
            "--:--".to_string()
        };

        let times_row = container(
            widget::row::with_children(vec![
                text(elapsed_lbl)
                    .size(lume_ui::text::px(10.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
                widget::Space::new().width(Length::Fill).into(),
                text(remaining_lbl)
                    .size(lume_ui::text::px(10.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
            ])
            .align_y(Alignment::Start),
        )
        .width(Length::Fill)
        .padding(Padding { top: 0.0, bottom: 0.0, left: 18.0, right: 18.0 });

        let can_control = cur.is_some_and(|p| p.can_control);
        let shuffle_on = cur.and_then(|p| p.shuffle).unwrap_or(false);
        let shuffle_ok = can_control && cur.is_some_and(|p| p.shuffle.is_some());
        let prev_ok = can_control && cur.is_some_and(|p| p.can_go_previous);
        let next_ok = can_control && cur.is_some_and(|p| p.can_go_next);
        let is_playing = cur.is_some_and(|p| p.playing);
        let loop_mode = cur.and_then(|p| p.loop_status).unwrap_or(Loop::None);
        let loop_ok = can_control && cur.is_some_and(|p| p.loop_status.is_some());
        let loop_active = loop_mode != Loop::None;

        let transport = container(
            widget::row::with_children(vec![
                island_btn(
                    look,
                    BtnIcon::Memory(SHUFFLE_SVG, 14.0),
                    28.0,
                    true,
                    shuffle_on,
                    shuffle_ok,
                    0.0,
                    Msg::ToggleShuffle,
                ),
                island_btn(
                    look,
                    BtnIcon::Symbol("backward_fill", (20.0 * F7_SCALE).round()),
                    34.0,
                    false,
                    false,
                    prev_ok,
                    0.0,
                    Msg::Previous,
                ),
                island_btn(
                    look,
                    BtnIcon::Symbol(if is_playing { "pause_fill" } else { "play_fill" }, (27.0 * F7_SCALE).round()),
                    40.0,
                    false,
                    false,
                    can_control,
                    if is_playing { 0.0 } else { 1.0 },
                    Msg::PlayPause,
                ),
                island_btn(
                    look,
                    BtnIcon::Symbol("forward_fill", (20.0 * F7_SCALE).round()),
                    34.0,
                    false,
                    false,
                    next_ok,
                    0.0,
                    Msg::Next,
                ),
                island_btn(
                    look,
                    BtnIcon::Memory(if loop_mode == Loop::Track { REPEAT_ONE_SVG } else { REPEAT_SVG }, 14.0),
                    28.0,
                    true,
                    loop_active,
                    loop_ok,
                    0.0,
                    Msg::CycleLoop,
                ),
            ])
            .spacing(14)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding(Padding { top: 6.0, bottom: 0.0, left: 0.0, right: 0.0 });

        // Time labels sit under the scrubber ends beside the centred transport
        // row. The transport goes first: a stack takes its first child's size,
        // and the times' 14 px line squeezed the 40 px buttons.
        let bottom_band = container(stack![transport, times_row]).width(Length::Fill).height(Length::Fill);

        let body = container(
            widget::column::with_children(vec![
                top_row.into(),
                widget::Space::new().height(10).into(),
                progress_row.into(),
                bottom_band.into(),
            ])
            .padding(Padding { top: 14.0, bottom: 0.0, left: 0.0, right: 0.0 }),
        )
        .width(Length::Fill)
        .height(CARD_H);

        let content: Element<'a, Msg> = if multi {
            let count = state.players.len().min(5);
            let active_idx = state.active.unwrap_or(0);
            let dots: Vec<Element<'a, Msg>> = (0..count)
                .map(|i| {
                    let dot_color = if i == active_idx {
                        look.accent
                    } else {
                        palette::over(look.card.bg, look.fg_subtle, 0.4)
                    };
                    container(widget::Space::new())
                        .width(4)
                        .height(4)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(dot_color.into()),
                            border: Border { radius: 2.0.into(), ..Default::default() },
                            ..Default::default()
                        })))
                        .into()
                })
                .collect();
            let dots_row = container(widget::row::with_children(dots).spacing(4))
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .padding(Padding { top: 5.0, bottom: 0.0, left: 0.0, right: 0.0 });
            stack![body, dots_row].into()
        } else {
            body.into()
        };

        mouse_area(content)
            .on_scroll(|d| {
                let y = match d {
                    mouse::ScrollDelta::Lines { y, .. } => y,
                    mouse::ScrollDelta::Pixels { y, .. } => y / 40.0,
                };
                Msg::Wheel(y)
            })
            .into()
    }
}

fn send_cmd(cmd: Command) {
    if let Some(tx) = crate::MEDIA_TX.get() {
        let _ = tx.send(cmd);
    }
}

fn sync_after(ms: u64) -> Task<Msg> {
    cosmic::task::future(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        Msg::Sync
    })
}

fn fmt_time_us(us: i64) -> String {
    let total = (us.max(0) / 1_000_000) as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m}:{s:02}")
}

fn cover_view<'a>(look: &Look, art: Option<&PathBuf>) -> Element<'a, Msg> {
    let (mat, edge, edge_w, radius) = if nevoa() {
        let skin = Skin::of(look);
        (skin.mat, skin.mat_edge, 1.0, skin.picture)
    } else {
        let mix = |dark: f32, light: f32| palette::over(look.card.bg, look.accent, if look.dark { dark } else { light });
        (mix(0.26, 0.18), mix(0.40, 0.30), 0.5, COVER_RADIUS)
    };

    let inner: Element<'a, Msg> = match art {
        Some(path) => widget::image(widget::image::Handle::from_path(path))
            .width(COVER_SIZE)
            .height(COVER_SIZE)
            .content_fit(ContentFit::Cover)
            .border_radius([radius; 4])
            .into(),
        None => {
            let accent = kit::accent_ink(look, mat);
            let note_sz = (26.0 * F7_SCALE).round();
            container(
                svg(symbols::get("music_note"))
                    .width(note_sz)
                    .height(note_sz)
                    .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(accent) }))),
            )
            .width(COVER_SIZE)
            .height(COVER_SIZE)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        }
    };

    let plate = container(inner)
        .width(COVER_SIZE)
        .height(COVER_SIZE)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(mat.into()),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })));

    let outline = container(widget::Space::new())
        .width(COVER_SIZE)
        .height(COVER_SIZE)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            border: Border { radius: radius.into(), width: edge_w, color: edge },
            ..Default::default()
        })));

    stack![plate, outline].into()
}

fn source_button<'a>(look: &Look) -> Element<'a, Msg> {
    let fg = look.fg;
    let fg_sub = look.fg_subtle;
    let (hover, pressed) = veils(look);
    let radius = Skin::of(look).button;
    let make = move |bg: Option<Color>, ic: Color| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = radius.into();
        s.icon_color = Some(ic);
        s.text_color = Some(ic);
        s
    };
    let glyph = svg(svg::Handle::from_memory(SWAP_HORIZ_SVG))
        .width(16)
        .height(16)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(fg_sub) })));
    widget::button::custom(
        container(glyph)
            .width(26)
            .height(26)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .width(26)
    .height(26)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| make(None, fg_sub)),
        disabled: Box::new(move |_| make(None, fg_sub)),
        hovered: Box::new(move |_, _| make(Some(hover), fg)),
        pressed: Box::new(move |_, _| make(Some(pressed), fg)),
    })
    .on_press(Msg::CycleSource(1))
    .into()
}

/// A round button's veil under the pointer, and pressed.
fn veils(look: &Look) -> (Color, Color) {
    if nevoa() {
        return (look.control.hover, look.control.pressed);
    }
    (look.hover, palette::over(look.hover, if look.dark { Color::WHITE } else { Color::BLACK }, 0.07))
}

enum BtnIcon {
    Symbol(&'static str, f32),
    Memory(&'static [u8], f32),
}

#[allow(clippy::too_many_arguments)]
fn island_btn<'a>(
    look: &Look,
    icon: BtnIcon,
    size: f32,
    mode: bool,
    active: bool,
    enabled: bool,
    x_offset: f32,
    on_press: Msg,
) -> Element<'a, Msg> {
    let (hover, pressed) = veils(look);
    // A mode that is on: a gray plate, and its symbol as a check is drawn.
    let base_fg = match active {
        true if nevoa() => look.mark(),
        true => look.accent,
        false => look.fg,
    };
    let icon_color = if enabled { base_fg } else { palette::over(look.card.bg, base_fg, 0.35) };

    let glyph: Element<'a, Msg> = match icon {
        BtnIcon::Symbol(name, sz) => svg(symbols::get(name))
            .width(sz)
            .height(sz)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(icon_color) })))
            .into(),
        BtnIcon::Memory(bytes, sz) => svg(svg::Handle::from_memory(bytes))
            .width(sz)
            .height(sz)
            .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(icon_color) })))
            .into(),
    };

    let radius = size / 2.0;
    let [accent_soft, accent_hover, accent_pressed] = if nevoa() {
        let c = &look.control;
        [c.row_on, c.row_on_hover, c.row_on_pressed]
    } else {
        let mix = |dark: f32, light: f32| palette::over(look.card.bg, look.accent, if look.dark { dark } else { light });
        [mix(0.22, 0.10), mix(0.30, 0.18), mix(0.36, 0.24)]
    };

    let disc_bg = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = radius.into();
        s.icon_color = Some(icon_color);
        s.text_color = Some(icon_color);
        s
    };

    let active_bg = (mode && active).then_some(accent_soft);
    let hover_bg = if mode && active { accent_hover } else { hover };
    let press_bg = if mode && active { accent_pressed } else { pressed };

    let inner = container(glyph)
        .width(size)
        .height(size)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, bottom: 0.0, left: x_offset, right: 0.0 });

    let btn = widget::button::custom(inner)
        .width(size)
        .height(size)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| disc_bg(active_bg)),
            disabled: Box::new(move |_| disc_bg(active_bg)),
            hovered: Box::new(move |_, _| disc_bg(Some(hover_bg))),
            pressed: Box::new(move |_, _| disc_bg(Some(press_bg))),
        });

    if enabled { btn.on_press(on_press).into() } else { btn.into() }
}

/// macOS-style capsule seek bar: 4 px idle, thickens to 7 px while hovered or
/// dragged, no knob, emits drag previews and commits only on release.
struct Scrubber<M> {
    frac: f32,
    enabled: bool,
    animated: bool,
    rest_h: f32,
    track_color: Color,
    fill_color: Color,
    on_drag: fn(f32) -> M,
    on_release: fn(f32) -> M,
}

#[derive(Default)]
struct ScrubberState {
    hovered: bool,
    dragging: bool,
    hot_from: f32,
    hot_to: f32,
    hot_start: Option<Instant>,
}

impl ScrubberState {
    fn hot_progress(&self, now: Instant) -> f32 {
        let Some(start) = self.hot_start else {
            return self.hot_to;
        };
        let dur_ms = anim::QUICK as f32;
        if dur_ms <= 0.0 {
            return self.hot_to;
        }
        let t = (now.saturating_duration_since(start).as_secs_f32() * 1000.0 / dur_ms).clamp(0.0, 1.0);
        self.hot_from + (self.hot_to - self.hot_from) * anim::ease::out_cubic(t)
    }

    fn set_hot(&mut self, hot: bool, now: Instant, animated: bool) -> bool {
        let target = if hot { 1.0 } else { 0.0 };
        if (self.hot_to - target).abs() < 0.001 {
            return false;
        }
        let cur = self.hot_progress(now);
        self.hot_to = target;
        if !animated || (cur - target).abs() < 0.001 {
            self.hot_from = target;
            self.hot_start = None;
        } else {
            self.hot_from = cur;
            self.hot_start = Some(now);
        }
        true
    }

    fn tick(&mut self, now: Instant) -> bool {
        let Some(start) = self.hot_start else {
            return false;
        };
        if now.saturating_duration_since(start) >= anim::ms(anim::QUICK) {
            self.hot_from = self.hot_to;
            self.hot_start = None;
            false
        } else {
            true
        }
    }
}

fn frac_at(bounds: Rectangle, x: f32) -> f32 {
    if bounds.width <= 0.0 {
        0.0
    } else {
        ((x - bounds.x) / bounds.width).clamp(0.0, 1.0)
    }
}

impl<M: Clone + 'static> Widget<M, cosmic::Theme, cosmic::Renderer> for Scrubber<M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ScrubberState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ScrubberState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(SCRUBBER_H))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(Length::Fill, Length::Fixed(SCRUBBER_H), Size::ZERO))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<ScrubberState>();
        let bounds = layout.bounds();

        if !self.enabled {
            state.dragging = false;
            state.hovered = false;
        }

        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                if state.tick(*now) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered = self.enabled && cursor.is_over(bounds);
                if state.hovered != hovered {
                    state.hovered = hovered;
                    shell.request_redraw();
                }
                if state.dragging
                    && let Some(p) = cursor.land().position()
                {
                    shell.publish((self.on_drag)(frac_at(bounds, p.x)));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hovered {
                    state.hovered = false;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if self.enabled
                    && let Some(p) = cursor.position_over(bounds)
                {
                    state.dragging = true;
                    shell.publish((self.on_drag)(frac_at(bounds, p.x)));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.dragging {
                    state.dragging = false;
                    let frac = cursor.land().position().map_or(self.frac, |p| frac_at(bounds, p.x));
                    shell.publish((self.on_release)(frac));
                    shell.capture_event();
                }
            }
            _ => {}
        }

        let hot = self.enabled && (state.hovered || state.dragging);
        if state.set_hot(hot, Instant::now(), self.animated) {
            shell.request_redraw();
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<ScrubberState>();
        if self.enabled && (state.dragging || cursor.is_over(layout.bounds())) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<ScrubberState>();
        let bounds = layout.bounds();
        let hot = state.hot_progress(Instant::now());
        let h = self.rest_h + (TRACK_HOT_H - self.rest_h) * hot;
        let y = bounds.y + (bounds.height - h) / 2.0;
        let radius = h / 2.0;

        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle { x: bounds.x, y, width: bounds.width, height: h },
                border: Border { radius: radius.into(), ..Default::default() },
                ..renderer::Quad::default()
            },
            Background::Color(self.track_color),
        );

        let frac = self.frac.clamp(0.0, 1.0);
        if frac > 0.0 && bounds.width > 0.0 {
            // Never narrower than the capsule's own height so the rounded ends never cross.
            let fill_w = (bounds.width * frac).max(h).min(bounds.width);
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle { x: bounds.x, y, width: fill_w, height: h },
                    border: Border { radius: radius.into(), ..Default::default() },
                    ..renderer::Quad::default()
                },
                Background::Color(self.fill_color),
            );
        }
    }
}

impl<'a, M: Clone + 'static> From<Scrubber<M>> for Element<'a, M> {
    fn from(s: Scrubber<M>) -> Self {
        Element::new(s)
    }
}
