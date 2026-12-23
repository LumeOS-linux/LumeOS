//! The Sound popover (SoundPopover.qml): the system volume, the notification
//! sounds' level, one slider per app playing, the output devices, the Buds
//! while they are the output (a compact BudsView), a link to the settings.
//!
//! Every slider shares the main one's TRACK (SoundMixerRow.qml): 18 + 10 px
//! of icon column on the left, 10 + 22 on the right; a mixer row puts its
//! icon in the left column and its name on a line above.

use std::cell::Cell;
use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length, Padding};
use cosmic::widget::{self, container, mouse_area, svg, text};
use lume_settings_core::audio::{self as notif_audio, NotificationAudio, SinkIconKind};
use lume_shell_core::{audio, buds, observer, shell};

use lume_ui::text::Style as TextStyle;

use super::bluetooth::{figures, panel_column};
use super::devices::{self, buds::buds_view};
use super::kit::{self, KNOB, PAD};
use super::{Cx, Screen, Shared, Surface, run};
use crate::Look;

/// SoundPopover.qml `labelGap`: a row's name to its slider.
const LABEL_GAP: f32 = 6.0;
/// The notification level is written this long after the last move.
const NOTIF_DEBOUNCE: Duration = Duration::from_millis(250);

#[derive(Debug, Clone)]
pub enum Msg {
    Mute,
    VolumeDrag(f32),
    VolumeRelease,
    /// An app (its group's key).
    GroupMute(String),
    GroupDrag(String, f32),
    GroupRelease,
    /// WirePlumber's Notification level, read on opening.
    Notif(NotificationAudio),
    NotifDrag(f32),
    /// Nothing to do: the writes are already debounced.
    NotifRelease,
    NotifMute,
    /// The debounced write; the number tells the newest apart.
    NotifCommit(u64),
    SetSink(String),
    OpenSettings,
    /// The compact Buds view's (its noise modes).
    Buds(devices::Msg),
}

#[derive(Default)]
pub struct Sound {
    /// A slider being dragged keeps its own value until it is let go.
    volume_drag: Option<f32>,
    group_drag: Option<(String, f32)>,
    notif: NotificationAudio,
    notif_gen: u64,
    /// The next write plays the chime (a move or an unmute, not a mute).
    notif_preview: bool,
    /// Moved or toggled since the opening: the read coming late loses.
    notif_touched: bool,
    /// True between `on_open` and `on_close`; stops `view()` during close
    /// fade-out (`popover_anim`) from re-enabling Buds watching.
    open: bool,
    /// What Buds watching was last asked for while open (SoundPopover.qml
    /// `Buds.watching: open && budsOut`, followed as the output changes).
    watching: Cell<Option<bool>>,
}

/// One app: every stream of it (common/Audio.qml `appGroups`).
#[derive(Debug, Clone, PartialEq)]
struct Group {
    key: String,
    name: String,
    icon: Option<String>,
    binary: Option<String>,
    indices: Vec<u32>,
    /// Those muted: a move unmutes them.
    muted_indices: Vec<u32>,
    /// The loudest stream stands for the app.
    volume: f32,
    /// Only when every stream is.
    muted: bool,
}

/// Ephemeral CLI audio preview players (e.g. `pw-play` triggered by dragging the
/// Notifications slider) should not appear as user apps in the mixer.
fn is_ephemeral_chime(s: &audio::Stream) -> bool {
    let check = |name: &str| {
        let base = name.rsplit('/').next().unwrap_or(name);
        matches!(base, "pw-play" | "pw-cat" | "paplay" | "canberra-gtk-play")
    };
    s.binary.as_deref().is_some_and(check) || check(s.app.trim())
}

/// The playing apps, by name.
fn groups(streams: &[audio::Stream]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for s in streams {
        if is_ephemeral_chime(s) {
            continue;
        }
        let key = if !s.app.is_empty() {
            s.app.clone()
        } else if let Some(bin) = &s.binary {
            bin.clone()
        } else {
            format!("stream:{}", s.index)
        };
        match out.iter_mut().find(|g| g.key == key) {
            Some(g) => {
                g.indices.push(s.index);
                if s.muted {
                    g.muted_indices.push(s.index);
                }
                g.volume = g.volume.max(s.volume);
                g.muted &= s.muted;
                g.icon = g.icon.take().or_else(|| s.icon.clone());
                g.binary = g.binary.take().or_else(|| s.binary.clone());
            }
            None => out.push(Group {
                key,
                name: if s.app.is_empty() { "(unnamed)".into() } else { s.app.clone() },
                icon: s.icon.clone(),
                binary: s.binary.clone(),
                indices: vec![s.index],
                muted_indices: if s.muted { vec![s.index] } else { Vec::new() },
                volume: s.volume,
                muted: s.muted,
            }),
        }
    }
    out.sort_by_key(|g| g.name.to_lowercase());
    out
}

/// The Buds' sink is the default output (SoundPopover.qml `budsOut`).
fn buds_out(shared: &Shared) -> bool {
    devices::buds_sink_name(shared).is_some_and(|n| n == shared.sv.audio.default)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

impl Surface for Sound {
    const NAMESPACE: &'static str = "lume_sound_popover";
    type Msg = Msg;
    const WIDTH: f32 = 290.0;
    const SERVICES: &'static [&'static str] = &["audio", "bt", "buds"];

    /// With the Buds and a few apps the card passes the default's height, and
    /// its last rows were cut.
    fn max_height(&self, screen: &Screen) -> f32 {
        (screen.height - 100.0).clamp(Self::MAX_HEIGHT, 960.0)
    }

    fn on_warm(&mut self, _: &Shared) -> Task<Msg> {
        cosmic::task::future(async {
            let n = tokio::task::spawn_blocking(notif_audio::read_notification).await.unwrap_or_default();
            Msg::Notif(n)
        })
    }

    fn on_open(&mut self, shared: &Shared, _: &Screen) -> Task<Msg> {
        // Keep the cached notification audio level warm across opens so the
        // slider never jumps on first frame, while refreshing silently.
        self.volume_drag = None;
        self.group_drag = None;
        self.notif_preview = false;
        self.notif_touched = false;
        self.open = true;
        self.watching.set(None);
        self.watch_buds(buds_out(shared));
        // The level lives in WirePlumber's metadata: refresh silently on each opening.
        cosmic::task::future(async {
            let n = tokio::task::spawn_blocking(notif_audio::read_notification).await.unwrap_or_default();
            Msg::Notif(n)
        })
    }

    fn on_close(&mut self) {
        self.open = false;
        buds::set_watching(false);
        self.watching.set(Some(false));
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Mute => return run(audio::toggle_mute()),
            Msg::VolumeDrag(v) => {
                self.volume_drag = Some(v);
                return run(audio::set_volume(v));
            }
            Msg::VolumeRelease => self.volume_drag = None,
            Msg::GroupMute(key) => {
                let Some(g) = groups(&cx.shared.sv.audio.streams).into_iter().find(|g| g.key == key) else {
                    return Task::none();
                };
                let muted = !g.muted;
                return run(async move {
                    for i in g.indices {
                        audio::set_stream_mute(i, muted).await;
                    }
                });
            }
            Msg::GroupDrag(key, v) => {
                self.group_drag = Some((key.clone(), v));
                let Some(g) = groups(&cx.shared.sv.audio.streams).into_iter().find(|g| g.key == key) else {
                    return Task::none();
                };
                return run(async move {
                    for i in g.muted_indices {
                        audio::set_stream_mute(i, false).await;
                    }
                    for i in g.indices {
                        audio::set_stream_volume(i, v).await;
                    }
                });
            }
            Msg::GroupRelease => self.group_drag = None,
            Msg::Notif(n) => {
                // A move made before the read came back wins over it.
                if !self.notif_touched {
                    self.notif = n;
                }
            }
            Msg::NotifDrag(v) => {
                self.notif.volume = v.clamp(0.0, 1.0);
                self.notif.muted = false;
                self.notif_preview = true;
                self.notif_touched = true;
                return self.notif_later();
            }
            Msg::NotifRelease => {}
            Msg::NotifMute => {
                self.notif.muted = !self.notif.muted;
                self.notif_preview = !self.notif.muted;
                self.notif_touched = true;
                return self.notif_later();
            }
            Msg::NotifCommit(n) => {
                if n != self.notif_gen || observer::on() {
                    return Task::none();
                }
                let notif = self.notif.clone();
                // The chime plays through the default output: not while it is muted.
                let preview = std::mem::take(&mut self.notif_preview) && !cx.shared.sv.audio.muted;
                return run(async move {
                    let wrote = tokio::task::spawn_blocking(move || notif_audio::write_notification(&notif, preview)).await;
                    if let Ok(Err(e)) = wrote {
                        log::warn!("sound: notification level: {e}");
                    }
                });
            }
            Msg::SetSink(name) => return run(async move { audio::set_default(&name).await }),
            Msg::OpenSettings => {
                cx.close();
                shell::open_settings("audio");
            }
            Msg::Buds(devices::Msg::SetBudsNoise(mode)) => buds::set_noise(mode),
            Msg::Buds(_) => {}
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let a = &shared.sv.audio;
        let buds_out = buds_out(shared);
        self.watch_buds(buds_out);
        let mut col: Vec<Element<'a, Msg>> = Vec::new();
        let v = self.volume_drag.unwrap_or(if a.muted { 0.0 } else { a.volume.min(1.0) });
        let vol_label = if a.muted { "Muted".to_string() } else { format!("{}%", (v * 100.0).round() as i32) };
        if kit::nevoa() {
            return self.panel(shared, v, vol_label, buds_out);
        }
        col.push(
            container(
                widget::row::with_children(vec![
                    container(kit::title("Sound", look.fg)).width(Length::Fill).into(),
                    mouse_area(
                        text(vol_label)
                            .size(lume_ui::text::px(12.0))
                            .font(cosmic::font::semibold())
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                    )
                    .on_press(Msg::Mute)
                    .into(),
                ])
                .align_y(Alignment::Center),
            )
            .padding([0, PAD as u16])
            .height(22)
            .into(),
        );
        col.push(kit::gap(8.0));
        col.push(
            container(
                text("System")
                    .size(lume_ui::text::px(11.0))
                    .font(cosmic::font::bold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.fg_subtle)),
            )
            .padding([0, PAD as u16])
            .height(16)
            .into(),
        );
        col.push(kit::gap(LABEL_GAP));
        col.push(volume_row(look, v, Msg::Mute, Msg::VolumeDrag, Msg::VolumeRelease));
        col.push(kit::gap(12.0));

        // Notification sounds: WirePlumber's Notification level; the bell mutes it.
        let n = &self.notif;
        col.push(mixer_row(
            look,
            "Notifications".into(),
            symbol(look, if n.muted { "bell_slash_fill" } else { "bell_fill" }, n.muted),
            n.muted,
            n.volume,
            Msg::NotifMute,
            Msg::NotifDrag,
            Msg::NotifRelease,
        ));
        col.push(kit::gap(12.0));

        // Apps: one slider per app; its icon mutes it.
        let apps = groups(&a.streams);
        if !apps.is_empty() {
            col.push(kit::divider(look));
            col.push(kit::gap(8.0));
            col.push(kit::section("Apps", look.fg));
            col.push(kit::gap(8.0));
            for g in apps {
                let value = match &self.group_drag {
                    Some((k, v)) if *k == g.key => *v,
                    _ => g.volume.min(1.0),
                };
                let key = g.key.clone();
                col.push(mixer_row(
                    look,
                    g.name.clone(),
                    app_icon(look, &g),
                    g.muted,
                    value,
                    Msg::GroupMute(g.key.clone()),
                    move |v| Msg::GroupDrag(key.clone(), v),
                    Msg::GroupRelease,
                ));
                col.push(kit::gap(6.0));
            }
            col.push(kit::gap(6.0));
        }

        col.push(kit::divider(look));
        col.push(kit::gap(8.0));
        col.push(kit::section("Output", look.fg_subtle));
        col.push(kit::gap(4.0));
        for s in &a.sinks {
            let active = s.name == a.default;
            col.push(kit::well_row(
                look,
                sink_icon(&s.name, &shared.sv.bt.connected),
                s.description.clone(),
                active.then(|| "Active output".to_string()),
                active,
                active,
                None,
                Msg::SetSink(s.name.clone()),
            ));
        }
        col.push(kit::gap(6.0));

        // The Buds, while they are the output: battery and noise modes.
        if buds_out {
            col.push(kit::divider(look));
            col.push(buds_view(shared, now_ms(), false, None, None, true).map(Msg::Buds));
        }

        col.push(kit::divider(look));
        col.push(kit::gap(4.0));
        col.push(kit::row_item(look, None, "Sound Settings…".into(), false, true, Msg::OpenSettings));
        col.push(kit::gap(8.0));
        widget::column::with_children(col)
            .padding(Padding { top: PAD, bottom: 0.0, left: 0.0, right: 0.0 })
            .width(Length::Fill)
            .into()
    }
}

impl Sound {
    /// The approved panel: the system's volume, the notifications', each
    /// app's, and where it plays.
    fn panel<'a>(&'a self, shared: &Shared<'a>, volume: f32, says: String, buds_out: bool) -> Element<'a, Msg> {
        let (look, a, n) = (&shared.look, &shared.sv.audio, &self.notif);
        let says = mouse_area(figures(says, TextStyle::Callout, true, look.fg_subtle)).on_press(Msg::Mute);
        let system = lume_ui::text::styled("System", TextStyle::Subheadline, true).class(cosmic::style::Text::Color(look.fg_subtle));
        let bell = symbol(look, if n.muted { "bell_slash_fill" } else { "bell_fill" }, n.muted);
        let mut col = vec![
            kit::head(look, "Sound", Some(says.into())),
            container(system).padding(Padding { top: 8.0, right: PAD, bottom: LABEL_GAP, left: PAD }).into(),
            volume_row(look, volume, Msg::Mute, Msg::VolumeDrag, Msg::VolumeRelease),
            kit::gap(12.0),
            mixer_row(look, "Notifications".into(), bell, n.muted, n.volume, Msg::NotifMute, Msg::NotifDrag, Msg::NotifRelease),
            kit::gap(12.0),
        ];
        let apps = groups(&a.streams);
        if !apps.is_empty() {
            col.push(kit::rule(look));
            // Of the panel's own ink: it is no group of rows.
            col.push(kit::heading(&Look { fg_subtle: look.fg, ..*look }, "Apps".into(), None));
            let last = apps.len() - 1;
            for (i, g) in apps.into_iter().enumerate() {
                let dragged = self.group_drag.as_ref().filter(|(key, _)| *key == g.key).map(|(_, v)| *v);
                let (mute, key) = (Msg::GroupMute(g.key.clone()), g.key.clone());
                let drag = move |v| Msg::GroupDrag(key.clone(), v);
                let value = dragged.unwrap_or(g.volume.min(1.0));
                col.push(mixer_row(look, g.name.clone(), app_icon(look, &g), g.muted, value, mute, drag, Msg::GroupRelease));
                col.push(kit::gap(if i == last { 12.0 } else { 6.0 }));
            }
        }
        col.push(kit::rule(look));
        col.push(kit::heading(look, "Output".into(), None));
        for s in &a.sinks {
            let on = s.name == a.default;
            let (icon, words) = (sink_icon(&s.name, &shared.sv.bt.connected), on.then(|| "Active output".to_string()));
            col.push(kit::well_row(look, icon, s.description.clone(), words, on, on, None, Msg::SetSink(s.name.clone())));
        }
        if buds_out {
            col.extend([kit::gap(6.0), kit::rule(look)]);
            col.push(buds_view(shared, now_ms(), false, None, None, true).map(Msg::Buds));
        }
        col.push(kit::rule(look));
        col.push(kit::row_item(look, None, "Sound Settings…".into(), false, true, Msg::OpenSettings));
        panel_column(col)
    }

    /// The write [`NOTIF_DEBOUNCE`] after this move, unless another comes first.
    fn notif_later(&mut self) -> Task<Msg> {
        self.notif_gen += 1;
        let n = self.notif_gen;
        cosmic::task::future(async move {
            tokio::time::sleep(NOTIF_DEBOUNCE).await;
            Msg::NotifCommit(n)
        })
    }

    /// The Buds' battery and noise mode are read while they show here.
    fn watch_buds(&self, on: bool) {
        let want = self.open && on;
        if self.watching.get() != Some(want) {
            self.watching.set(Some(want));
            buds::set_watching(want);
        }
    }
}

/// The column of the sliders' icons.
fn icon_w() -> f32 {
    if kit::nevoa() { 24.0 } else { 18.0 }
}

/// Between a slider's icon and its track, which in today's look has the
/// knob's room at its ends.
fn track_gap() -> f32 {
    if kit::nevoa() { 10.0 } else { 10.0 - KNOB / 2.0 }
}

/// The system volume: the speaker (a click mutes) · the track · the loud speaker.
fn volume_row<M: Clone + 'static>(
    look: &Look,
    value: f32,
    on_mute: M,
    on_change: impl Fn(f32) -> M + 'static,
    on_release: M,
) -> Element<'static, M> {
    // In the new look its track starts right after the speaker.
    let speaker_w = if kit::nevoa() { 15.0 } else { icon_w() };
    container(
        widget::row::with_children(vec![
            container(mouse_area(kit::icon("speaker_fill", 15.0, look.fg)).on_press(on_mute)).center_x(speaker_w).into(),
            container(kit::track(look, value, on_change, on_release)).width(Length::Fill).into(),
            container(kit::icon("speaker_3_fill", 17.0, look.fg)).center_x(22).into(),
        ])
        .spacing(track_gap())
        .align_y(Alignment::Center),
    )
    .padding([0, PAD as u16])
    .height(24)
    .into()
}

/// A mixer row (SoundMixerRow.qml): the name on a line, then the icon in the
/// main slider's left column (a click toggles mute) and a slider on the main
/// one's track. Muted: the name subtle, the icon faded (its caller's), the
/// slider at 0.
#[allow(clippy::too_many_arguments)]
fn mixer_row<M: Clone + 'static>(
    look: &Look,
    name: String,
    icon: Element<'static, M>,
    muted: bool,
    value: f32,
    on_toggle: M,
    on_change: impl Fn(f32) -> M + 'static,
    on_release: M,
) -> Element<'static, M> {
    let name = text(name)
        .size(lume_ui::text::px(12.0))
        .width(Length::Fill)
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(if muted { look.fg_subtle } else { look.fg }));
    widget::column::with_children(vec![
        container(name).padding([0, PAD as u16]).height(if kit::nevoa() { 15.0 } else { 16.0 }).width(Length::Fill).into(),
        kit::gap(LABEL_GAP),
        container(
            widget::row::with_children(vec![
                container(mouse_area(container(icon).center(18)).on_press(on_toggle)).center_x(icon_w()).into(),
                container(kit::track(look, if muted { 0.0 } else { value }, on_change, on_release))
                    .width(Length::Fill)
                    .into(),
                widget::Space::new().width(22).into(),
            ])
            .spacing(track_gap())
            .align_y(Alignment::Center),
        )
        .padding([0, PAD as u16])
        .height(24)
        .into(),
    ])
    .into()
}

/// A drawn symbol at 15 px, faded to 0.4 while muted (SoundMixerRow.qml).
fn symbol<M: 'static>(look: &Look, name: &'static str, muted: bool) -> Element<'static, M> {
    let fg = look.fg;
    svg(crate::symbols::get(name))
        .width(15)
        .height(15)
        .opacity(if muted { 0.4_f32 } else { 1.0 })
        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(fg) })))
        .into()
}

/// An app's icon (AppIcons: its icon name, then its binary), else the note.
fn app_icon<M: 'static>(look: &Look, g: &Group) -> Element<'static, M> {
    let fade = if g.muted { 0.4_f32 } else { 1.0 };
    g.icon
        .as_deref()
        .and_then(crate::icon_cache::lookup)
        .or_else(|| g.binary.as_deref().and_then(crate::icon_cache::for_class))
        .map(|p| -> Element<'static, M> {
            if p.extension().is_some_and(|e| e == "svg") {
                svg(svg::Handle::from_path(p)).width(18).height(18).opacity(fade).into()
            } else {
                widget::image(widget::image::Handle::from_path(p)).width(18).height(18).opacity(fade).into()
            }
        })
        .unwrap_or_else(|| symbol(look, "music_note", g.muted))
}

/// An output's icon (Bluetooth.qml `sinkIcon`): a Bluetooth one by what
/// BlueZ calls the device, the rest by ALSA's name for the output.
fn sink_icon(name: &str, bt: &[lume_shell_core::bluetooth::Device]) -> &'static str {
    let mac = name
        .strip_prefix("bluez_output.")
        .and_then(|r| r.get(..17))
        .map(|m| m.replace('_', ":"))
        .unwrap_or_default();
    let device_icon = bt.iter().find(|d| d.mac.eq_ignore_ascii_case(&mac)).map(|d| d.icon.to_lowercase());
    if name.to_lowercase().starts_with("bluez") {
        let audio = device_icon
            .as_deref()
            .is_some_and(|i| ["audio", "headset", "headphone", "speaker"].iter().any(|k| i.contains(k)));
        return if audio { devices::bt_icon(device_icon.as_deref().unwrap_or_default()) } else { "bluetooth" };
    }
    match notif_audio::sink_icon_kind(name, None) {
        SinkIconKind::Headphones => "headphones",
        SinkIconKind::Earbuds => "airpods",
        SinkIconKind::Tv => "tv",
        SinkIconKind::Laptop => "laptop",
        SinkIconKind::Bluetooth => "bluetooth",
        SinkIconKind::Speaker => "speaker",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(index: u32, app: &str, binary: Option<&str>, volume: f32, muted: bool) -> audio::Stream {
        audio::Stream {
            index,
            app: app.into(),
            icon: None,
            binary: binary.map(str::to_string),
            volume,
            muted,
        }
    }

    #[test]
    fn an_output_is_drawn_as_what_it_is() {
        let buds = lume_shell_core::bluetooth::Device {
            mac: "AA:BB:CC:DD:EE:FF".into(),
            name: "Galaxy Buds".into(),
            icon: "audio-headset".into(),
            battery: None,
        };
        assert_eq!(sink_icon("bluez_output.AA_BB_CC_DD_EE_FF.1", &[buds.clone()]), "airpods");
        assert_eq!(sink_icon("bluez_output.11_22_33_44_55_66.1", &[buds]), "bluetooth");
        assert_eq!(sink_icon("alsa_output.pci-0000_00_1f.3.analog-stereo", &[]), "speaker");
        assert_eq!(sink_icon("alsa_output.pci-0000_00_1f.3.hdmi-stereo", &[]), "tv");
        assert_eq!(sink_icon("alsa_output.pci-0000_00_1f.3.analog-stereo.speaker", &[]), "laptop");
        assert_eq!(sink_icon("alsa_output.usb-Focusrite-00.analog-stereo", &[]), "headphones");
    }

    #[test]
    fn an_app_is_every_stream_of_it() {
        let g = groups(&[
            stream(3, "Firefox", Some("firefox"), 0.3, true),
            stream(1, "Spotify", Some("spotify"), 0.5, false),
            stream(4, "Firefox", Some("firefox"), 0.8, false),
            stream(7, "", Some("mpv"), 0.2, true),
        ]);
        let names: Vec<&str> = g.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["(unnamed)", "Firefox", "Spotify"]);
        let firefox = &g[1];
        assert_eq!(firefox.indices, [3, 4]);
        assert_eq!(firefox.volume, 0.8, "the loudest stands for the app");
        assert!(!firefox.muted, "muted only when every stream is");
        assert!(g[0].muted && g[0].key == "mpv");
    }

    #[test]
    fn the_card_has_room_for_the_buds_and_two_apps() {
        // The approved panel's height, with both.
        for (height, room) in [(1440.0, 796.0), (1125.0, 796.0), (720.0, Sound::MAX_HEIGHT)] {
            let screen = Screen { height, ..Default::default() };
            assert!(Sound::default().max_height(&screen) >= room, "{height}");
        }
    }

    #[test]
    fn what_the_buds_say_redraws_the_card() {
        assert!(<Sound as Surface>::SERVICES.contains(&"buds"));
    }

    #[test]
    fn watch_buds_stays_off_after_close_during_fade() {
        let mut sound = Sound::default();
        // Closed initially: even if view runs while parked, watching stays off.
        sound.watch_buds(true);
        assert_eq!(sound.watching.get(), Some(false));

        // Open with Buds as default output: watching turns on.
        sound.open = true;
        sound.watching.set(None);
        sound.watch_buds(true);
        assert_eq!(sound.watching.get(), Some(true));

        // Close starts: on_close turns watching off; a view rendered during the
        // close fade-out must not re-enable it.
        sound.on_close();
        assert!(!sound.open);
        assert_eq!(sound.watching.get(), Some(false));
        sound.watch_buds(true);
        assert_eq!(sound.watching.get(), Some(false));
    }
}
