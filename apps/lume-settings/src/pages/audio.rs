//! Sound (AudioPage.qml): output and notification volume, output devices,
//! input devices (microphones), and per-application volume groups.
//!
//! Output list, default sink volume/mute and playback streams come from
//! `lume_shell_core::audio`; hardware sources, per-sink levels and
//! WirePlumber's Notification-role volume/mute come from
//! `lume_settings_core::audio`. Both live watchers run only while the page is
//! shown.

use std::collections::HashMap;
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::Stack;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Subscription, Task, mouse};
use cosmic::widget;

use lume_settings_core::audio::{self as core_audio, Extras, NotificationAudio, SinkIconKind};
use lume_shell_core::audio as shell_audio;

use super::Ctx;
use crate::look::Look;
use crate::icons::glyph;
use crate::names::name;
use crate::widgets::{card, card_pad, card_ruled, fill, group, label, nevoa, page, slider, styled, text};
use lume_ui::text::Style;

/// The new look's volume slider, and the gap to the speaker at each end.
const SLIDER_W: f32 = 207.0;
const SLIDER_GAP: f32 = 9.0;
const SPEAKER: f32 = 13.0;
/// What lights under the pointer around a speaker and around a microphone.
const MUTE_PLATE: f32 = 22.0;
const MIC_PLATE: f32 = 24.0;
/// As wide as the caption under "Notification sounds" gets.
const CAPTION_W: f32 = 560.0;

#[derive(Debug, Clone, PartialEq)]
struct AppGroup {
    key: String,
    name: String,
    icon: Option<String>,
    indices: Vec<u32>,
    volume: f32,
    muted: bool,
}

pub struct Page {
    audio: shell_audio::State,
    extras: Extras,
    notif: NotificationAudio,
    loaded: bool,
    /// Cached icon handles for playing apps.
    icons: HashMap<String, widget::icon::Handle>,
    /// Active slider drags keep their own value until released: (value, last_sent_pct).
    output_drag: Option<(f32, i32)>,
    sink_drag: Option<(String, f32, i32)>,
    source_drag: Option<(String, f32, i32)>,
    app_drag: Option<(String, f32, i32)>,
    /// Debounce generation for notification metadata writes (250 ms, like common/Audio.qml).
    notif_gen: u64,
    notif_pending: bool,
    notif_preview: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    ShellAudio(shell_audio::State),
    Extras(Extras),
    Notification(NotificationAudio),
    ToggleDefaultMute,
    OutputVolume(f32),
    OutputVolumeRelease,
    NotifToggleMute,
    NotifVolume(f32),
    NotifCommit(u64),
    SetDefaultSink(String),
    ToggleSinkMute(String),
    SinkVolume(String, f32),
    SinkVolumeRelease,
    SetDefaultSource(String),
    ToggleSourceMute(String),
    SourceVolume(String, f32),
    SourceVolumeRelease,
    ToggleAppMute(String, Vec<u32>, bool),
    AppVolume(String, Vec<u32>, f32),
    AppVolumeRelease,
    Noop,
}

fn run(fut: impl std::future::Future<Output = ()> + Send + 'static) -> Task<Msg> {
    Task::future(async move {
        fut.await;
        Msg::Noop
    })
}

fn background(f: impl FnOnce() + Send + 'static) -> Task<Msg> {
    Task::future(async move {
        let _ = tokio::task::spawn_blocking(f).await;
        Msg::Noop
    })
}

fn read_extras() -> Task<Msg> {
    Task::future(async {
        let extras = tokio::task::spawn_blocking(core_audio::read_extras).await.unwrap_or_default();
        Msg::Extras(extras)
    })
}

fn read_notification() -> Task<Msg> {
    Task::future(async {
        let notif = tokio::task::spawn_blocking(core_audio::read_notification).await.unwrap_or_default();
        Msg::Notification(notif)
    })
}

/// The service lives as long as its receiver, this stream: leaving the page (or
/// hiding the window) ends it and its `pactl subscribe`. Kept for revisits, it
/// read the volumes again on every change for the rest of the session.
fn shell_audio_changes() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut rx = shell_audio::spawn();
        // It starts empty: the page keeps what it last showed until the first
        // reading is in.
        while rx.changed().await.is_ok() {
            let state = rx.borrow_and_update().clone();
            if out.send(Msg::ShellAudio(state)).await.is_err() {
                return;
            }
        }
    })
}

fn extra_audio_changes() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(2, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let guard = match core_audio::spawn_subscribe(move || {
                let _ = tx.send(());
            }) {
                Ok(g) => g,
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            while rx.recv().await.is_some() {
                // Coalesce rapid event bursts during a slider drag.
                tokio::time::sleep(Duration::from_millis(15)).await;
                while rx.try_recv().is_ok() {}
                let extras = tokio::task::spawn_blocking(core_audio::read_extras).await.unwrap_or_default();
                if out.send(Msg::Extras(extras)).await.is_err() {
                    drop(guard);
                    return;
                }
            }
            drop(guard);
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

fn group_streams(streams: &[shell_audio::Stream]) -> Vec<AppGroup> {
    let mut out: Vec<AppGroup> = Vec::new();
    for s in streams {
        let key = if !s.app.is_empty() {
            s.app.clone()
        } else if let Some(bin) = &s.binary {
            bin.clone()
        } else {
            format!("stream:{}", s.index)
        };
        if let Some(g) = out.iter_mut().find(|g| g.key == key) {
            g.indices.push(s.index);
            g.volume = g.volume.max(s.volume);
            g.muted &= s.muted;
            if g.icon.is_none() {
                g.icon = s.icon.clone().or_else(|| s.binary.clone());
            }
        } else {
            out.push(AppGroup {
                key,
                name: if s.app.is_empty() { "(unnamed)".into() } else { s.app.clone() },
                icon: s.icon.clone().or_else(|| s.binary.clone()),
                indices: vec![s.index],
                volume: s.volume,
                muted: s.muted,
            });
        }
    }
    out.sort_by_key(|g| g.name.to_lowercase());
    out
}

fn sink_glyph(kind: SinkIconKind) -> &'static str {
    match kind {
        SinkIconKind::Bluetooth => "bluetooth_audio",
        SinkIconKind::Headphones => "headphones",
        SinkIconKind::Earbuds => "airpods",
        SinkIconKind::Tv => "tv",
        SinkIconKind::Laptop => "laptop",
        SinkIconKind::Speaker => "speaker",
    }
}

/// The speaker of a level, struck through when it is muted.
fn volume_glyph(muted: bool) -> &'static str {
    if muted { "speaker_slash_fill" } else { "speaker_3_fill" }
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            audio: shell_audio::State::default(),
            extras: Extras::default(),
            notif: NotificationAudio::default(),
            loaded: false,
            icons: HashMap::new(),
            output_drag: None,
            sink_drag: None,
            source_drag: None,
            app_drag: None,
            notif_gen: 0,
            notif_pending: false,
            notif_preview: false,
        };
        (page, Task::batch([read_extras(), read_notification()]))
    }

    /// Re-read WirePlumber's notification metadata and extra pactl state on each visit.
    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        Task::batch([read_extras(), read_notification()])
    }

    fn schedule_notif_write(&mut self) -> Task<Msg> {
        self.notif_gen += 1;
        self.notif_pending = true;
        let generation = self.notif_gen;
        Task::future(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            Msg::NotifCommit(generation)
        })
    }

    fn cache_stream_icons(&mut self, streams: &[shell_audio::Stream]) {
        for s in streams {
            for candidate in [s.icon.as_deref(), s.binary.as_deref()].into_iter().flatten() {
                if !candidate.is_empty() && !self.icons.contains_key(candidate) {
                    self.icons.insert(candidate.to_string(), crate::icons::app_icon(candidate));
                }
            }
        }
    }

    fn app_icon(&self, name: &str) -> widget::icon::Handle {
        self.icons.get(name).cloned().unwrap_or_else(|| crate::icons::app_icon(name))
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::ShellAudio(state) => {
                self.cache_stream_icons(&state.streams);
                if !state.sinks.is_empty() || !state.default.is_empty() {
                    self.loaded = true;
                }
                self.audio = state;
            }
            Msg::Extras(extras) => {
                self.extras = extras;
                self.loaded = true;
            }
            Msg::Notification(notif) => {
                if !self.notif_pending {
                    self.notif = notif;
                }
            }
            Msg::ToggleDefaultMute => {
                if self.audio.default.is_empty() {
                    return Task::none();
                }
                self.audio.muted = !self.audio.muted;
                if let Some(lvl) = self.extras.sink_levels.get_mut(&self.audio.default) {
                    lvl.muted = self.audio.muted;
                }
                return run(shell_audio::toggle_mute());
            }
            Msg::OutputVolume(v) => {
                if self.audio.default.is_empty() {
                    return Task::none();
                }
                let v = v.clamp(0.0, 1.0);
                let pct = (v * 100.0).round() as i32;
                let prev = self.output_drag.map(|(_, p)| p);
                self.output_drag = Some((v, pct));
                self.audio.volume = v;
                self.audio.muted = false;
                if let Some(lvl) = self.extras.sink_levels.get_mut(&self.audio.default) {
                    lvl.volume = v;
                    lvl.muted = false;
                }
                if prev != Some(pct) {
                    return run(shell_audio::set_volume(v));
                }
            }
            Msg::OutputVolumeRelease => self.output_drag = None,
            Msg::NotifToggleMute => {
                self.notif.muted = !self.notif.muted;
                self.notif_preview = !self.notif.muted;
                return self.schedule_notif_write();
            }
            Msg::NotifVolume(v) => {
                self.notif.volume = v.clamp(0.0, 1.0);
                self.notif.muted = false;
                self.notif_preview = true;
                return self.schedule_notif_write();
            }
            Msg::NotifCommit(generation) => {
                if generation != self.notif_gen {
                    return Task::none();
                }
                self.notif_pending = false;
                let preview = self.notif_preview && !self.notif.muted && !self.audio.muted;
                self.notif_preview = false;
                let notif = self.notif.clone();
                return background(move || {
                    if let Err(e) = core_audio::write_notification(&notif, preview) {
                        log::warn!("audio notification volume: {e}");
                    }
                });
            }
            Msg::SetDefaultSink(name) => {
                if self.audio.default == name {
                    return Task::none();
                }
                self.audio.default = name.clone();
                if let Some(lvl) = self.extras.sink_levels.get(&name) {
                    self.audio.volume = lvl.volume;
                    self.audio.muted = lvl.muted;
                }
                return run(async move { shell_audio::set_default(&name).await });
            }
            Msg::ToggleSinkMute(name) => {
                let is_default = name == self.audio.default;
                if let Some(lvl) = self.extras.sink_levels.get_mut(&name) {
                    lvl.muted = !lvl.muted;
                    if is_default {
                        self.audio.muted = lvl.muted;
                    }
                } else if is_default {
                    self.audio.muted = !self.audio.muted;
                }
                if is_default {
                    return run(shell_audio::toggle_mute());
                }
                return background(move || core_audio::toggle_sink_mute(&name));
            }
            Msg::SinkVolume(name, v) => {
                let v = v.clamp(0.0, 1.0);
                let pct = (v * 100.0).round() as i32;
                let same = matches!(&self.sink_drag, Some((n, _, p)) if n == &name && *p == pct);
                self.sink_drag = Some((name.clone(), v, pct));
                let is_default = name == self.audio.default;
                if let Some(lvl) = self.extras.sink_levels.get_mut(&name) {
                    lvl.volume = v;
                    lvl.muted = false;
                }
                if is_default {
                    self.audio.volume = v;
                    self.audio.muted = false;
                }
                if !same {
                    if is_default {
                        return run(shell_audio::set_volume(v));
                    }
                    return background(move || core_audio::set_sink_volume(&name, v));
                }
            }
            Msg::SinkVolumeRelease => self.sink_drag = None,
            Msg::SetDefaultSource(name) => {
                if self.extras.default_source == name {
                    return Task::none();
                }
                self.extras.default_source = name.clone();
                return background(move || core_audio::set_default_source(&name));
            }
            Msg::ToggleSourceMute(name) => {
                if let Some(src) = self.extras.sources.iter_mut().find(|s| s.name == name) {
                    src.muted = !src.muted;
                }
                return background(move || core_audio::toggle_source_mute(&name));
            }
            Msg::SourceVolume(name, v) => {
                let v = v.clamp(0.0, 1.0);
                let pct = (v * 100.0).round() as i32;
                let same = matches!(&self.source_drag, Some((n, _, p)) if n == &name && *p == pct);
                self.source_drag = Some((name.clone(), v, pct));
                if let Some(src) = self.extras.sources.iter_mut().find(|s| s.name == name) {
                    src.volume = v;
                    src.muted = false;
                }
                if !same {
                    return background(move || core_audio::set_source_volume(&name, v));
                }
            }
            Msg::SourceVolumeRelease => self.source_drag = None,
            Msg::ToggleAppMute(_key, indices, target_muted) => {
                for s in &mut self.audio.streams {
                    if indices.contains(&s.index) {
                        s.muted = target_muted;
                    }
                }
                return background(move || {
                    for idx in indices {
                        core_audio::set_stream_mute(idx, target_muted);
                    }
                });
            }
            Msg::AppVolume(key, indices, v) => {
                let v = v.clamp(0.0, 1.0);
                let pct = (v * 100.0).round() as i32;
                let same = matches!(&self.app_drag, Some((k, _, p)) if k == &key && *p == pct);
                self.app_drag = Some((key, v, pct));
                for s in &mut self.audio.streams {
                    if indices.contains(&s.index) {
                        s.volume = v;
                        s.muted = false;
                    }
                }
                if !same {
                    return run(async move {
                        for idx in indices {
                            let _ = tokio::task::spawn_blocking(move || core_audio::set_stream_mute(idx, false)).await;
                            shell_audio::set_stream_volume(idx, v).await;
                        }
                    });
                }
            }
            Msg::AppVolumeRelease => self.app_drag = None,
            Msg::Noop => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let mut blocks: Vec<Element<'a, Msg>> = Vec::with_capacity(5);

        blocks.push(crate::widgets::group_flush("Volume", self.volume_card(look), look));
        blocks.push(group("Output", self.output_card(look), look));
        if !self.extras.sources.is_empty() {
            blocks.push(group("Input", self.input_card(look), look));
        }
        blocks.push(group("Applications", self.apps_card(look), look));
        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());

        page(blocks)
    }

    fn volume_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let default_sink = self.audio.sinks.iter().find(|s| s.name == self.audio.default);
        let has_default = default_sink.is_some();
        let (out_vol, out_muted) = match self.output_drag {
            Some((v, _)) => (v, false),
            None => (self.audio.volume, self.audio.muted),
        };
        let out_pct = if out_muted { "Muted".to_string() } else { format!("{}%", (out_vol * 100.0).round() as i32) };
        let out_slider = if has_default {
            slider(0.0..=1.0, out_vol, 0.01, Msg::OutputVolume, Some(Msg::OutputVolumeRelease), look)
        } else {
            slider(0.0..=1.0, 0.0, 0.01, |_| Msg::Noop, None, look)
        };
        let out_header = widget::row::with_children(vec![
            label("Output volume", 13.0, look.fg),
            widget::container(
                name(default_sink.map_or("", |s| s.description.as_str()), |s| text::<Msg>(s, 11.0, look.fg_subtle, Weight::Normal), look),
            )
            .width(Length::Fill)
            .clip(true)
            .into(),
            lume_ui::told::of(|| "Output volume".into(), sound_slider_bar(out_slider, out_muted, has_default.then_some(Msg::ToggleDefaultMute), look)),
            pct_label(out_pct, 40.0, look),
        ])
        .spacing(8)
        .align_y(Alignment::Center);
        let out_block: Element<'a, Msg> = out_header.into();

        // Notification sounds (WirePlumber's Notification-role stored level).
        let notif_muted = self.notif.muted;
        let notif_pct = if notif_muted { "Muted".to_string() } else { format!("{}%", (self.notif.volume * 100.0).round() as i32) };
        let notif_slider = slider(0.0..=1.0, self.notif.volume, 0.01, Msg::NotifVolume, None, look);
        let notif_header = widget::row::with_children(vec![
            widget::container(label("Notification sounds", 13.0, look.fg)).width(Length::Fill).into(),
            lume_ui::told::of(|| "Notification sounds".into(), sound_slider_bar(notif_slider, notif_muted, Some(Msg::NotifToggleMute), look)),
            pct_label(notif_pct, 40.0, look),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let notif_caption = text::<Msg>(
            "Alerts, calendar reminders and apps that mark their sounds as notifications. A browser tab's sounds follow the browser's slider below.",
            11.0,
            look.fg_subtle,
            Weight::Normal,
        )
        .width(if nevoa() { Length::Fixed(CAPTION_W) } else { Length::Shrink });
        let notif_block: Element<'a, Msg> = widget::column::with_children(vec![
            notif_header.into(),
            indented_today(notif_caption),
        ])
        .spacing(4)
        .width(Length::Fill)
        .into();

        if nevoa() {
            return card(vec![out_block, crate::widgets::words(notif_block)], look);
        }
        let divider = widget::container(fill(look.row_divider, Length::Fill, 1)).padding([6, 0]);
        let col = widget::column::with_children(vec![out_block, divider.into(), notif_block]).spacing(4).width(Length::Fill);
        card_pad(col, 14.0, look)
    }

    fn output_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        if self.audio.sinks.is_empty() {
            let empty = if self.loaded { "No output devices" } else { "Loading…" };
            return empty_card(empty, look);
        }

        let rows = self
            .audio
            .sinks
            .iter()
            .map(|sink| {
                let is_default = sink.name == self.audio.default;
                let extra = self.extras.sink_levels.get(&sink.name);
                let (vol, muted) = match &self.sink_drag {
                    Some((n, v, _)) if n == &sink.name => (*v, false),
                    _ if is_default => match self.output_drag {
                        Some((v, _)) => (v, false),
                        None => (self.audio.volume, self.audio.muted),
                    },
                    _ => extra.map(|l| (l.volume, l.muted)).unwrap_or((0.0, false)),
                };
                let kind = core_audio::sink_icon_kind(&sink.name, extra.and_then(|l| l.icon_name.as_deref()));
                let name_weight = if is_default { Weight::Semibold } else { Weight::Normal };
                let sink_name = sink.name.clone();
                let s = slider(
                    0.0..=1.0,
                    vol,
                    0.01,
                    move |v| Msg::SinkVolume(sink_name.clone(), v),
                    Some(Msg::SinkVolumeRelease),
                    look,
                );
                widget::row::with_children(vec![
                    radio_circle(is_default, sink.description.as_str(), Msg::SetDefaultSink(sink.name.clone()), look),
                    glyph(sink_glyph(kind), 18.0, look.fg),
                    widget::container(name(sink.description.as_str(), |s| text::<Msg>(s, 13.0, look.fg, name_weight), look))
                        .width(Length::Fill)
                        .clip(true)
                        .into(),
                    lume_ui::told::of(|| sink.description.clone(), sound_slider_bar(s, muted, Some(Msg::ToggleSinkMute(sink.name.clone())), look)),
                    device_pct(vol, muted, look),
                ])
                .spacing(8)
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .into()
            })
            .collect();
        listed(rows, look)
    }

    fn input_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let rows = self
            .extras
            .sources
            .iter()
            .map(|src| {
                let is_default = src.name == self.extras.default_source;
                let (vol, muted) = match &self.source_drag {
                    Some((n, v, _)) if n == &src.name => (*v, false),
                    _ => (src.volume, src.muted),
                };
                let mic_icon = glyph(
                    if muted { "mic_slash_fill" } else { "mic_fill" },
                    18.0,
                    if muted { look.fg_subtle } else { look.fg },
                );

                let src_name = src.name.clone();
                let s = slider(
                    0.0..=1.0,
                    vol,
                    0.01,
                    move |v| Msg::SourceVolume(src_name.clone(), v),
                    Some(Msg::SourceVolumeRelease),
                    look,
                );
                let toggle = Some(Msg::ToggleSourceMute(src.name.clone()));
                let mic = if nevoa() { mute_button(mic_icon, MIC_PLATE, muted, toggle, look) } else { icon_button(mic_icon, 18, muted, toggle) };
                let write = |s: std::borrow::Cow<'a, str>| match nevoa() {
                    true => styled::<Msg>(s, Style::Body, is_default, look.fg),
                    false => text::<Msg>(s, crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW),
                };
                let name = widget::row::with_children(vec![
                    radio_circle(is_default, src.description.as_str(), Msg::SetDefaultSource(src.name.clone()), look),
                    mic,
                    widget::container(name(src.description.as_str(), write, look))
                        .width(Length::Fill)
                        .clip(true)
                        .into(),
                ])
                // The microphone's plate takes half of the gap at each side.
                .spacing(if nevoa() { 8.0 - (MIC_PLATE - 18.0) / 2.0 } else { 8.0 })
                .align_y(Alignment::Center);
                widget::row::with_children(vec![
                    name.width(Length::Fill).into(),
                    lume_ui::told::of(|| src.description.clone(), sound_slider_bar(s, muted, Some(Msg::ToggleSourceMute(src.name.clone())), look)),
                    device_pct(vol, muted, look),
                ])
                .spacing(8)
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .into()
            })
            .collect();
        listed(rows, look)
    }

    fn apps_card<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let groups = group_streams(&self.audio.streams);
        if groups.is_empty() {
            let empty = if self.loaded { "No app is playing sound" } else { "Loading…" };
            return empty_card(empty, look);
        }

        let rows = groups
            .into_iter()
            .map(|g| {
                let (vol, muted) = match &self.app_drag {
                    Some((k, v, _)) if k == &g.key => (*v, false),
                    _ => (g.volume, g.muted),
                };
                let icon_el: Element<'a, Msg> = match g.icon.as_deref() {
                    Some(name) if !name.is_empty() => widget::container(widget::icon::icon(self.app_icon(name)).size(22))
                        .width(22)
                        .height(22)
                        .center_x(22)
                        .center_y(22)
                        .into(),
                    _ => widget::container(glyph("music_note", 16.0, look.fg_subtle))
                        .width(22)
                        .height(22)
                        .center_x(22)
                        .center_y(22)
                        .into(),
                };

                let streams = g.indices.len();
                let mute_msg = Msg::ToggleAppMute(g.key.clone(), g.indices.clone(), !muted);
                let key = g.key;
                let indices = g.indices;
                let s = slider(
                    0.0..=1.0,
                    vol,
                    0.01,
                    move |v| Msg::AppVolume(key.clone(), indices.clone(), v),
                    Some(Msg::AppVolumeRelease),
                    look,
                );
                let bar = lume_ui::told::of(|| g.name.clone(), sound_slider_bar(s, muted, Some(mute_msg), look));
                let pct = if muted { "Muted".to_string() } else { format!("{}%", (vol * 100.0).round() as i32) };
                let mut header = widget::row::with_capacity(6)
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .push(icon_el);

                if streams > 1 {
                    header = header
                        .push(text::<Msg>(g.name, crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW).wrapping(Wrapping::None))
                        .push(
                            widget::container(label(format!("{} streams", streams), crate::widgets::FONT_SUB, look.fg_subtle))
                                .width(Length::Fill)
                                .clip(true),
                        );
                } else {
                    header = header.push(
                        widget::container(name(g.name, |s| text::<Msg>(s, crate::widgets::FONT_ROW, look.fg, crate::widgets::WEIGHT_ROW), look))
                            .width(Length::Fill)
                            .clip(true),
                    );
                }

                header = header
                    .push(bar)
                    .push(pct_label(pct, 40.0, look));
                header.width(Length::Fill).into()
            })
            .collect();
        listed(rows, look)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::batch([Subscription::run(shell_audio_changes), Subscription::run(extra_audio_changes)])
    }
}

/// macOS Tahoe Sound slider: low-volume speaker button on the left (click to
/// mute), compact 204 px Tahoe pill-thumb slider with 7 subtle tick dots
/// underneath, and high-volume speaker icon on the right.
fn sound_slider_bar<'a>(
    s: Element<'a, Msg>,
    muted: bool,
    on_mute: Option<Msg>,
    look: &Look,
) -> Element<'a, Msg> {
    let icon_color = if nevoa() { look.fg_subtle } else { Color { a: if muted { 0.35 } else { 0.62 }, ..look.fg } };
    let sf = |name: &'static str, fallback: &'static str, sz: f32| -> Element<'a, Msg> {
        match lume_ui::symbol::Symbol::named(name) {
            Some(sym) => lume_ui::symbol::symbol(sym, sz, Weight::Medium)
                .class(cosmic::style::Text::Color(icon_color))
                .into(),
            None => glyph(fallback, sz, icon_color),
        }
    };
    let low_icon = sf(if muted { "speaker.slash.fill" } else { "speaker.fill" }, volume_glyph(muted), if nevoa() { SPEAKER } else { 12.5 });
    let high_icon = sf("speaker.wave.3.fill", "volume_up", if nevoa() { 14.0 } else { 13.0 });

    // The new look's are nearer the track and darker, as a stepped slider's.
    let new = crate::widgets::nevoa().then(|| &lume_ui::tokens::now().slider);
    let tick_color = if new.is_some() { look.palette.control.ink_3 } else { Color { a: 0.30, ..look.fg_subtle } };
    let tick = new.map_or(2.0, |t| t.tahoe_tick);
    let mut tick_items: Vec<Element<'a, Msg>> = Vec::with_capacity(13);
    for i in 0..7 {
        if i > 0 {
            tick_items.push(widget::Space::new().width(Length::Fill).into());
        }
        tick_items.push(
            widget::container(widget::Space::new())
                .width(tick)
                .height(tick)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(tick_color)),
                        border: Border { radius: (tick / 2.0).into(), ..Default::default() },
                        ..Default::default()
                    }
                })))
                .into(),
        );
    }
    let ticks = widget::container(widget::row::with_children(tick_items).width(Length::Fill).align_y(Alignment::Center))
        .padding([0.0, 10.0])
        .width(Length::Fill);

    let track: Element<'a, Msg> = match new {
        Some(t) => {
            let top = t.tahoe_height / 2.0 + t.tahoe_tick_drop - tick / 2.0;
            let ticks = widget::container(ticks).padding(Padding { top, ..Padding::ZERO });
            Stack::with_children(vec![s, ticks.into()]).into()
        }
        None => widget::column::with_children(vec![s, ticks.into()]).spacing(2).into(),
    };
    let track_col = widget::container(track).width(Length::Fixed(if new.is_some() { SLIDER_W } else { 204.0 }));

    if new.is_some() {
        // The plate under the pointer is wider than the speaker, into the gap.
        let mute = mute_button(low_icon, MUTE_PLATE, muted, on_mute, look);
        let low = widget::row::with_children(vec![mute, track_col.into()])
            .spacing(SLIDER_GAP - (MUTE_PLATE - SPEAKER) / 2.0)
            .align_y(Alignment::Center);
        return widget::row::with_children(vec![low.into(), high_icon]).spacing(SLIDER_GAP).align_y(Alignment::Center).into();
    }
    widget::row::with_children(vec![
        icon_button(low_icon, 18, muted, on_mute),
        track_col.into(),
        widget::container(high_icon).width(18).center_x(18).into(),
    ])
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

/// Today's: the speaker or the microphone alone, which silences it.
fn icon_button<'a>(icon: Element<'a, Msg>, width: u16, muted: bool, on_press: Option<Msg>) -> Element<'a, Msg> {
    let slot = widget::container(icon).width(width).center_x(width);
    match on_press {
        Some(msg) => {
            let button = widget::mouse_area(slot).interaction(mouse::Interaction::Pointer).on_press(msg);
            lume_ui::told::called(if muted { "Unmute" } else { "Mute" }, button)
        }
        None => slot.into(),
    }
}

/// The new look's: it lights under the pointer, `plate` wide, and says what it
/// does.
fn mute_button<'a>(icon: Element<'a, Msg>, plate: f32, muted: bool, on_press: Option<Msg>, look: &Look) -> Element<'a, Msg> {
    crate::widgets::ghost_button(icon, plate, if muted { "Unmute" } else { "Mute" }, on_press, look)
}

fn radio_circle<'a>(selected: bool, name: &'a str, on_press: Msg, look: &Look) -> Element<'a, Msg> {
    if nevoa() {
        return crate::widgets::radio(selected, name, on_press, look);
    }
    // macOS Tahoe borderless neutral grey radio circle with crisp centered inner dot.
    let well = if look.dark { Color::from_rgb8(0x3A, 0x3A, 0x3E) } else { Color::from_rgb8(0xE5, 0xE5, 0xE7) };
    let dot_color = if look.dark { Color::from_rgb8(0xF5, 0xF5, 0xF7) } else { Color::from_rgb8(0x1D, 0x1D, 0x1F) };
    let inner: Element<'a, Msg> = if selected {
        widget::container(widget::Space::new())
            .width(6)
            .height(6)
            .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(dot_color)),
                border: Border { radius: 3.0.into(), ..Default::default() },
                ..Default::default()
            })))
            .into()
    } else {
        widget::Space::new().into()
    };
    let circle = widget::container(inner)
        .width(16)
        .height(16)
        .center_x(16)
        .center_y(16)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(well)),
            border: Border { radius: 8.0.into(), ..Default::default() },
            ..Default::default()
        })));
    let circle = widget::mouse_area(circle).interaction(mouse::Interaction::Pointer).on_press(on_press);
    lume_ui::told::chosen(selected, lume_ui::told::called(name, circle))
}

fn pct_label<'a>(value: String, width: f32, look: &Look) -> Element<'a, Msg> {
    // As wide as the letters make it, in the new look.
    let width = if nevoa() { crate::widgets::scaled_px(width).max(width) } else { width };
    widget::container(text::<Msg>(value, 11.0, look.fg_subtle, Weight::Normal).align_x(Horizontal::Right))
        .width(Length::Fixed(width))
        .align_right(Length::Fixed(width))
        .into()
}

/// A device's level: where it is muted the new look says so, as the volume's
/// and the apps' always did.
fn device_pct<'a>(volume: f32, muted: bool, look: &Look) -> Element<'a, Msg> {
    let level = format!("{}%", (volume * 100.0).round() as i32);
    if nevoa() {
        return pct_label(if muted { "Muted".into() } else { level }, 40.0, look);
    }
    pct_label(level, 36.0, look)
}

/// The rows of a list on their card.
fn listed<'a>(rows: Vec<Element<'a, Msg>>, look: &Look) -> Element<'a, Msg> {
    if nevoa() { card(rows, look) } else { card_ruled(rows, 14.0, 10.0, look) }
}

/// A list's card with nothing on it but why.
fn empty_card<'a>(why: &'a str, look: &Look) -> Element<'a, Msg> {
    if nevoa() {
        let why = styled::<Msg>(why, Style::Callout, false, look.fg_subtle).wrapping(Wrapping::None);
        return card(vec![widget::container(why).center_x(Length::Fill).into()], look);
    }
    card_pad(centered_empty(why, look), 14.0, look)
}

fn indented<'a>(content: impl Into<Element<'a, Msg>>, top: f32) -> Element<'a, Msg> {
    widget::container(content)
        .padding(Padding { top, right: 0.0, bottom: 0.0, left: 30.0 })
        .width(Length::Fill)
        .into()
}

/// Under the title in the new look; today set in, as far as a device's name.
fn indented_today<'a>(content: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
    if crate::widgets::nevoa() { content.into() } else { indented(content, 2.0) }
}

fn centered_empty<'a>(msg: &'a str, look: &Look) -> Element<'a, Msg> {
    widget::container(label(msg, 12.0, look.fg_subtle)).center_x(Length::Fill).padding([4, 0]).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_and_sorts_app_streams() {
        let streams = vec![
            shell_audio::Stream {
                index: 10,
                app: "Spotify".into(),
                icon: Some("spotify".into()),
                binary: Some("spotify".into()),
                volume: 0.4,
                muted: true,
            },
            shell_audio::Stream {
                index: 11,
                app: "Firefox".into(),
                icon: None,
                binary: Some("firefox".into()),
                volume: 0.3,
                muted: true,
            },
            shell_audio::Stream {
                index: 12,
                app: "Firefox".into(),
                icon: Some("firefox".into()),
                binary: Some("firefox".into()),
                volume: 0.8,
                muted: false,
            },
        ];
        let groups = group_streams(&streams);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "Firefox");
        assert_eq!(groups[0].indices, vec![11, 12]);
        assert!((groups[0].volume - 0.8).abs() < 1e-6);
        assert!(!groups[0].muted);
        assert_eq!(groups[0].icon.as_deref(), Some("firefox"));

        assert_eq!(groups[1].name, "Spotify");
        assert_eq!(groups[1].indices, vec![10]);
        assert!(groups[1].muted);
    }
}
