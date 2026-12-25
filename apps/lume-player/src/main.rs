// SPDX-License-Identifier: GPL-3.0-only
//! lume-player: the lume video and music player.
//!
//! The backend is COSMIC Player's, used as a library (fork
//! third_party/cosmic-player, branch lume-lib): a GStreamer playbin with
//! scaletempo, drawn by iced_video_player. Everything on screen is ours, in
//! the lume look: a video under controls that hide after two seconds, or,
//! for an audio file, the music view (cover, tags, the folder as a queue).
//!
//! Keys follow mpv's (Celluloid's): Space play/pause, ←/→ 5 s, ↑/↓ 60 s,
//! Shift+←/→ 1 s exact, [ ] speed, Backspace normal speed, m mute, 9/0 and
//! the wheel the volume, . , frame step, j subtitles, # audio track, v
//! subtitles on/off, < > previous/next file, f or double click fullscreen,
//! Esc leaves fullscreen, q closes.
//!
//!   lume-player [FILE|URI...]

mod dbus;
mod media;
mod music;
mod nevoa;
mod preview;
mod queue;
mod view;

use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use cosmic::iced::mouse::{Event as MouseEvent, ScrollDelta};
use cosmic::iced::{self, Event, Limits, Subscription, event, window};
use cosmic::{Application, ApplicationExt, Element, executor};
use cosmic_player::iced_video_player::gst;

use crate::media::Media;
use crate::queue::{Queue, Repeat};

/// The controls hide after this long without the pointer moving.
const CONTROLS_TIMEOUT: Duration = Duration::from_secs(2);
/// What is said of a file that does not open or stops playing. GStreamer's
/// own words are for the log.
const CANNOT_PLAY: &str = "This file cannot be played";
/// Two clicks this close on the video make a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Volume ceiling, linear (2.0 = 200 %, Celluloid's volume-max=200).
pub const VOLUME_MAX: f64 = 2.0;
/// One wheel notch or 9/0: 2 % (mpv).
const VOLUME_STEP: f64 = 0.02;
/// How often the music view reads the position while playing (there are
/// no frames to drive it); nothing runs while paused. A chained tokio
/// sleep, not `iced::time::every`: that one spun the event loop here
/// (2500 wakeups a second, a third of a core).
const AUDIO_TICK: Duration = Duration::from_millis(250);

fn main() -> cosmic::iced::Result {
    // RUST_LOG=lume_player=info for more; warnings by default.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let urls: Vec<url::Url> = std::env::args().skip(1).filter_map(|a| to_url(&a)).collect();
    if dbus::start_or_forward(&urls) {
        return Ok(());
    }
    let settings = Settings::default().size_limits(Limits::NONE.min_width(360.0).min_height(240.0));
    let settings = lume_ui::settings(settings);
    if nevoa::on() {
        lume_ui::sidebar::init(App::APP_ID);
    }
    cosmic::app::run::<App>(settings, Flags { urls })
}

/// An argument as a URL: a URI as is, anything else as a path.
pub fn to_url(arg: &str) -> Option<url::Url> {
    match url::Url::parse(arg) {
        Ok(url) if url.scheme().len() > 1 => Some(url),
        _ => {
            let url = std::path::absolute(arg).ok().and_then(|p| url::Url::from_file_path(p).ok());
            if url.is_none() {
                log::warn!("ignored argument {arg:?}");
            }
            url
        }
    }
}

pub struct Flags {
    urls: Vec<url::Url>,
}

/// The popover open over the controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Menu {
    Tracks,
    Speed,
}

#[derive(Clone, Debug)]
pub enum Message {
    /// Files to play: the arguments, a second launch (D-Bus) or a drop.
    Open(Vec<url::Url>),
    /// Open the system file chooser dialog (Ctrl+O or the empty-state button).
    OpenDialog,
    /// Play the queue's item at this index.
    Jump(usize),
    NewFrame,
    AudioTick,
    EndOfStream,
    MissingPlugin(gst::Message),
    PlaybackError(String),
    Tags(gst::TagList),
    PlayPause,
    Play,
    Pause,
    Stop,
    /// Dragging the seek bar to this many seconds.
    Seek(f64),
    SeekRelease,
    /// Seconds forward (negative: back); `true`: exact, not keyframe.
    SeekBy(f64, bool),
    SetPosition(f64),
    Next,
    Previous,
    Volume(f64),
    VolumeBy(f64),
    ToggleMute,
    Speed(f64),
    AudioTrack(i32),
    TextTrack(Option<i32>),
    FrameStep(bool),
    Repeat(Repeat),
    Shuffle(bool),
    Fullscreen(bool),
    ToggleFullscreen,
    Menu(Option<Menu>),
    PointerEntered,
    PointerMoved(f32),
    HideControls,
    ControlsHover(bool),
    /// Pointer moved over the video seek bar (`x` inside the slider, slider width).
    PreviewMove(f32, f32),
    PreviewExit,
    PreviewDebounce,
    PreviewOutcome(preview::Outcome),
    VideoClick,
    Key(Modifiers, Key),
    Scrolled(ScrollDelta),
    Dbus(dbus::Event),
    Close,
    /// A press on the header's empty part: moves the window.
    Drag,
    /// The window's traffic lights (`lume_ui::lights`): the pointer over
    /// them, the window's focus, a light pressed.
    Lights(lume_ui::lights::Event),
    /// The `⌄` at the header's right end: the compositor's window menu.
    WindowMenu,
    /// A double-click on the header: maximized ↔ not.
    ToggleMaximize,
    /// The window's state, as the compositor says it (every configure).
    WindowMode(lume_ui::window_state::Mode),
    /// The shell's look changed (light/dark, accent): `lume_ui::theme`.
    Look(lume_ui::palette::Palette),
}

pub struct App {
    core: Core,
    media: Option<Media>,
    queue: Queue,
    /// Tags and cover of the current item (music view, MPRIS).
    meta: music::Meta,
    position: f64,
    duration: f64,
    /// Scrubbing: the bar shows `position`, not the pipeline's.
    dragging: bool,
    paused_on_scrub: bool,
    volume: f64,
    muted: bool,
    speed: f64,
    /// The subtitle track `v` brings back.
    last_text: Option<i32>,
    fullscreen: bool,
    controls: bool,
    /// The last activity that showed the controls.
    controls_at: Instant,
    /// One hide timer in flight at most: pointer motion only moves
    /// `controls_at`, the timer looks at it when it fires.
    hide_armed: bool,
    /// The audio position tick is in flight.
    tick_armed: bool,
    controls_hovered: bool,
    /// Last pointer x in window coordinates, for positioning the seek preview.
    cursor_x: f32,
    preview: preview::Preview,
    menu: Option<Menu>,
    /// The button that opened the menu, when the keyboard did.
    before_menu: lume_ui::shell::focus::Kept,
    last_click: Option<Instant>,
    error: Option<String>,
    /// The shell's live palette; the local colours pick by its mode.
    pub look: lume_ui::palette::Palette,
    /// The traffic lights' state: the window's focus, the pointer on them.
    lights: lume_ui::lights::State,
}

impl App {
    fn window_id(&self) -> Option<window::Id> {
        self.core.main_window_id()
    }

    fn paused(&self) -> bool {
        // Not `eos()` too: played again from the end, it is over until a
        // frame comes. The end itself pauses it.
        self.media.as_ref().is_none_or(Media::paused)
    }

    fn has_video(&self) -> bool {
        self.media.as_ref().is_some_and(Media::has_video)
    }

    /// Opens the queue's current item.
    fn load(&mut self) -> Task<Message> {
        self.media = None;
        self.preview.reset();
        self.error = None;
        self.position = 0.0;
        self.duration = 0.0;
        self.dragging = false;
        self.menu = None;
        let Some(url) = self.queue.current().cloned() else {
            self.meta = music::Meta::default();
            self.publish();
            return self.update_title();
        };
        log::info!("loading {url}");
        self.meta = music::Meta::from_url(&url);
        let mut tasks = vec![self.update_title()];
        match Media::open(&url, self.volume, self.muted, self.speed) {
            Ok(media) => {
                self.duration = media.duration();
                self.media = Some(media);
            }
            Err(task) => {
                self.error = Some(CANNOT_PLAY.into());
                tasks.push(task);
            }
        }
        self.publish();
        tasks.push(self.show_controls());
        Task::batch(tasks)
    }

    fn update_title(&mut self) -> Task<Message> {
        let title = self.meta.window_title();
        match self.window_id() {
            Some(id) => self.set_window_title(title, id),
            None => Task::none(),
        }
    }

    /// Shows the controls; they hide `CONTROLS_TIMEOUT` after the last call.
    fn show_controls(&mut self) -> Task<Message> {
        self.controls = true;
        self.controls_at = Instant::now();
        if self.hide_armed {
            return Task::none();
        }
        self.hide_armed = true;
        hide_after(CONTROLS_TIMEOUT)
    }

    /// MPRIS and the idle inhibitor follow the state.
    fn publish(&self) {
        dbus::publish(dbus::Snapshot {
            url: self.queue.current().cloned(),
            title: self.meta.title_or_name().unwrap_or_default(),
            artists: self.meta.artists.clone(),
            album: self.meta.album.clone(),
            art_url: self.meta.cover_url.clone(),
            length: self.duration,
            playback: if self.media.is_none() {
                dbus::Playback::Stopped
            } else if self.paused() {
                dbus::Playback::Paused
            } else {
                dbus::Playback::Playing
            },
            volume: if self.muted { 0.0 } else { self.volume },
            can_next: self.queue.can_next(),
            can_prev: self.media.is_some(),
            repeat: self.queue.repeat,
            shuffle: self.queue.shuffle,
            fullscreen: self.fullscreen,
        });
        dbus::position(self.position);
        dbus::inhibit_idle(self.has_video() && !self.paused());
    }

    fn set_paused(&mut self, paused: bool) {
        if let Some(media) = &mut self.media {
            if !paused && media.video.eos() {
                media.seek(0.0, false);
            }
            media.set_paused(paused);
        }
        self.publish();
    }

    /// The file gave an error: it stays, paused, under what is said of it.
    fn failed(&mut self) -> Task<Message> {
        if let Some(media) = &mut self.media {
            media.fail();
        }
        self.publish();
        self.show_controls()
    }

    fn seek_to(&mut self, secs: f64, exact: bool) {
        // Some do not say how long they are: `duration` is 0 then.
        let secs = if self.duration > 0.0 { secs.clamp(0.0, self.duration) } else { secs.max(0.0) };
        if let Some(media) = &mut self.media {
            media.seek(secs, exact);
            self.position = secs;
            dbus::seeked(secs);
        }
    }

    fn set_volume(&mut self, volume: f64) {
        self.volume = volume.clamp(0.0, VOLUME_MAX);
        self.muted = false;
        if let Some(media) = &mut self.media {
            media.set_volume(self.volume);
            media.video.set_muted(false);
        }
        self.publish();
    }

    /// Asks the compositor for full screen `on`. `fullscreen` follows its
    /// answer ([`Message::WindowMode`]), as it follows Super+F and the window
    /// menu: one request, from whatever state the window is really in.
    fn set_fullscreen(&mut self, on: bool) -> Task<Message> {
        let now = lume_ui::window_state::Mode { fullscreen: self.fullscreen, maximized: false };
        let (Some(mode), Some(id)) = (now.fullscreen_request(on), self.window_id()) else {
            return Task::none();
        };
        Task::batch([window::set_mode(id, mode), self.show_controls()])
    }

    fn on_key(&mut self, mods: Modifiers, key: Key) -> Task<Message> {
        let ch = |c: &str| matches!(key.as_ref(), Key::Character(k) if k == c);
        let named = |n: Named| matches!(key.as_ref(), Key::Named(k) if k == n);
        let shift = mods.shift();
        if mods.control() {
            return if ch("o") || ch("O") {
                self.update(Message::OpenDialog)
            } else if ch("w") || ch("q") {
                self.update(Message::Close)
            } else {
                Task::none()
            };
        }
        if mods.alt() {
            return if named(Named::Enter) { self.update(Message::ToggleFullscreen) } else { Task::none() };
        }
        // Under a menu these are its own, or nothing: the film goes on.
        if self.menu.is_some() && under_menu(&key) {
            return Task::none();
        }
        let message = if ch(" ") || ch("p") {
            Message::PlayPause
        } else if named(Named::ArrowLeft) {
            Message::SeekBy(if shift { -1.0 } else { -5.0 }, shift)
        } else if named(Named::ArrowRight) {
            Message::SeekBy(if shift { 1.0 } else { 5.0 }, shift)
        } else if named(Named::ArrowUp) {
            Message::SeekBy(60.0, false)
        } else if named(Named::ArrowDown) {
            Message::SeekBy(-60.0, false)
        } else if ch("[") {
            Message::Speed(self.speed / 1.1)
        } else if ch("]") {
            Message::Speed(self.speed * 1.1)
        } else if ch("{") {
            Message::Speed(self.speed / 2.0)
        } else if ch("}") {
            Message::Speed(self.speed * 2.0)
        } else if named(Named::Backspace) {
            Message::Speed(1.0)
        } else if ch("m") {
            Message::ToggleMute
        } else if ch("9") || ch("/") {
            Message::VolumeBy(-VOLUME_STEP)
        } else if ch("0") || ch("*") {
            Message::VolumeBy(VOLUME_STEP)
        } else if ch(".") {
            Message::FrameStep(true)
        } else if ch(",") {
            Message::FrameStep(false)
        } else if ch("j") || ch("J") {
            let next = self.media.as_ref().map(|m| {
                let mut ids: Vec<Option<i32>> = m.text.iter().map(|t| Some(t.id)).collect();
                ids.push(None);
                let at = ids.iter().position(|i| *i == m.current_text).unwrap_or(ids.len() - 1);
                let step = if ch("J") { ids.len() - 1 } else { 1 };
                ids[(at + step) % ids.len()]
            });
            match next {
                Some(id) => Message::TextTrack(id),
                None => return Task::none(),
            }
        } else if ch("v") {
            let current = self.media.as_ref().and_then(|m| m.current_text);
            Message::TextTrack(if current.is_some() { None } else { self.last_text.or(Some(0)) })
        } else if ch("#") {
            match &self.media {
                Some(m) if m.audio.len() > 1 => {
                    Message::AudioTrack((m.current_audio + 1).rem_euclid(m.audio.len() as i32))
                }
                _ => return Task::none(),
            }
        } else if ch(">") || named(Named::Enter) {
            Message::Next
        } else if ch("<") {
            Message::Previous
        } else if ch("f") || named(Named::F11) {
            Message::ToggleFullscreen
        } else if ch("q") {
            Message::Close
        } else {
            return Task::none();
        };
        Task::batch([self.update(message), self.show_controls()])
    }
}

impl Application for App {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Player";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        core.window.content_container = false;
        // The header is ours (view). The line around the window is the
        // compositor's in the set `nevoa`, and `libcosmic`'s in the others.
        core.window.show_headerbar = false;
        lume_ui::shell::window::own_frame(&mut core.window);
        // F11 is full screen here.
        core.set_f11_maximizes(false);
        let mut app = App {
            core,
            media: None,
            queue: Queue::default(),
            meta: music::Meta::default(),
            position: 0.0,
            duration: 0.0,
            dragging: false,
            paused_on_scrub: false,
            volume: 1.0,
            muted: false,
            speed: 1.0,
            last_text: None,
            fullscreen: false,
            controls: true,
            controls_at: Instant::now(),
            hide_armed: false,
            tick_armed: false,
            controls_hovered: false,
            cursor_x: 0.0,
            preview: preview::Preview::default(),
            menu: None,
            before_menu: Default::default(),
            last_click: None,
            error: None,
            look: lume_ui::theme::current(),
            lights: lume_ui::lights::State::default(),
        };
        let task = if flags.urls.is_empty() { app.update_title() } else { app.update(Message::Open(flags.urls)) };
        (app, task)
    }

    fn on_escape(&mut self) -> Task<Message> {
        if self.menu.take().is_some() {
            return self.before_menu.back();
        }
        if self.fullscreen {
            return self.set_fullscreen(false);
        }
        Task::none()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        Task::batch([task, self.arm_tick()])
    }

    fn style(&self) -> Option<iced::theme::Style> {
        // In the new look the bar, which may be clear, and the page paint all
        // of the window.
        nevoa::on().then_some(iced::theme::Style {
            background_color: iced::Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    fn view(&self) -> Element<'_, Message> {
        view::view(self)
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            event::listen_with(|event, status, _| heard(event, status)),
            dbus::subscription().map(Message::Dbus),
            lume_ui::theme::subscription().map(Message::Look),
            lume_ui::lights::focus().map(|f| Message::Lights(lume_ui::lights::Event::Focus(f))),
            lume_ui::window_state::subscription().map(Message::WindowMode),
        ])
    }
}

impl App {
    /// Audio only and playing: the next position tick, unless one is on its way.
    fn arm_tick(&mut self) -> Task<Message> {
        if self.tick_armed || self.media.is_none() || self.has_video() || self.paused() {
            return Task::none();
        }
        self.tick_armed = true;
        cosmic::task::future(async {
            tokio::time::sleep(AUDIO_TICK).await;
            Message::AudioTick
        })
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Open(urls) => {
                if urls.is_empty() {
                    return Task::none();
                }
                self.queue = Queue::open(urls, self.queue.repeat, self.queue.shuffle);
                return self.load();
            }
            Message::OpenDialog => {
                let folder = self
                    .queue
                    .current()
                    .filter(|u| u.scheme() == "file")
                    .and_then(|u| u.to_file_path().ok())
                    .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
                dbus::open_file_dialog(folder);
            }
            Message::Jump(index) => {
                if self.queue.jump(index) {
                    return self.load();
                }
            }
            Message::NewFrame | Message::AudioTick => {
                if matches!(message, Message::AudioTick) {
                    self.tick_armed = false;
                }
                if let Some(media) = &self.media
                    && !self.dragging
                {
                    self.position = media.position();
                    dbus::position(self.position);
                    // Some streams know their length only once playing.
                    if self.duration <= 0.0 {
                        self.duration = media.duration();
                        if self.duration > 0.0 {
                            self.publish();
                        }
                    }
                }
            }
            Message::EndOfStream => {
                if self.queue.repeat == Repeat::One {
                    self.seek_to(0.0, false);
                    self.set_paused(false);
                } else if (!self.has_video() || !self.queue.from_folder) && self.queue.advance() {
                    // Music goes on through the folder; a video's folder is
                    // only for < and > (Celluloid stops at the end of the
                    // file unless it was given a list).
                    return self.load();
                } else {
                    // The last frame stays, paused (Celluloid).
                    if let Some(media) = &mut self.media {
                        media.set_paused(true);
                    }
                    self.publish();
                    return self.show_controls();
                }
            }
            Message::MissingPlugin(msg) => {
                log::warn!("missing plugin: {msg:?}");
                self.error = Some("A codec this file needs is not installed".into());
                return self.failed();
            }
            Message::PlaybackError(err) => {
                log::warn!("playback error: {err}");
                self.error = Some(CANNOT_PLAY.into());
                return self.failed();
            }
            Message::Tags(tags) => {
                if self.meta.merge(&tags) {
                    self.publish();
                    return self.update_title();
                }
            }
            Message::PlayPause => {
                let paused = self.paused();
                self.set_paused(!paused);
                return self.show_controls();
            }
            Message::Play => {
                self.set_paused(false);
                return self.show_controls();
            }
            Message::Pause => self.set_paused(true),
            Message::Stop => {
                self.set_paused(true);
                self.seek_to(0.0, false);
            }
            Message::Seek(secs) => {
                self.menu = None;
                self.preview.exit();
                if let Some(media) = &mut self.media {
                    if !self.dragging {
                        self.paused_on_scrub = media.paused();
                        media.set_paused(true);
                    }
                    self.dragging = true;
                    self.position = secs;
                    media.seek(secs, false);
                }
                return self.show_controls();
            }
            Message::SeekRelease => {
                if self.dragging {
                    self.dragging = false;
                    let (secs, paused) = (self.position, self.paused_on_scrub);
                    self.seek_to(secs, true);
                    self.set_paused(paused);
                }
                return self.show_controls();
            }
            Message::SeekBy(by, exact) => {
                let from = self.media.as_ref().map_or(0.0, Media::position);
                self.seek_to(from + by, exact);
            }
            Message::SetPosition(secs) => self.seek_to(secs, true),
            Message::Next => {
                if self.queue.advance() {
                    return self.load();
                }
            }
            Message::Previous => {
                // Back to the start first, then the previous file (3 s, as
                // every player).
                if self.position > 3.0 || !self.queue.back() {
                    self.seek_to(0.0, false);
                } else {
                    return self.load();
                }
            }
            Message::Volume(volume) => self.set_volume(volume),
            Message::VolumeBy(by) => self.set_volume(self.volume + by),
            Message::ToggleMute => {
                self.muted = !self.muted;
                if let Some(media) = &mut self.media {
                    media.video.set_muted(self.muted);
                }
                self.publish();
            }
            Message::Speed(speed) => {
                // Round to the hundredth so [ and ] come back to 1.00.
                self.speed = ((speed.clamp(0.25, 4.0)) * 100.0).round() / 100.0;
                self.menu = None;
                if let Some(media) = &mut self.media {
                    media.set_speed(self.speed);
                }
            }
            Message::AudioTrack(id) => {
                if let Some(media) = &mut self.media {
                    media.set_audio(id);
                }
            }
            Message::TextTrack(id) => {
                if let Some(media) = &mut self.media {
                    if let Some(current) = media.current_text {
                        self.last_text = Some(current);
                    }
                    media.set_text(id);
                }
            }
            Message::FrameStep(forward) => {
                if let Some(media) = &mut self.media {
                    if forward { media.step_forward() } else { media.step_back() }
                    self.position = media.position();
                    dbus::seeked(self.position);
                }
                self.publish();
            }
            Message::Repeat(repeat) => {
                self.queue.repeat = repeat;
                self.publish();
            }
            Message::Shuffle(on) => {
                self.queue.set_shuffle(on);
                self.publish();
            }
            Message::Fullscreen(on) => return self.set_fullscreen(on),
            Message::ToggleFullscreen => return self.set_fullscreen(!self.fullscreen),
            Message::Menu(menu) => {
                self.menu = if self.menu == menu { None } else { menu };
                let let_go = if self.menu.is_some() {
                    self.preview.exit();
                    self.before_menu.let_go()
                } else {
                    Task::none()
                };
                return Task::batch([self.show_controls(), let_go, nevoa::show_chosen(self)]);
            }
            Message::PointerEntered => return self.show_controls(),
            Message::PointerMoved(x) => {
                self.cursor_x = x;
                self.preview.set_pointer_x(x);
                return self.show_controls();
            }
            Message::PreviewMove(x, width) => {
                if self.has_video()
                    && !self.dragging
                    && self.duration > 0.0
                    && let Some(delay) = self.preview.on_move(x, width, self.duration, self.cursor_x)
                {
                    return preview_debounce_after(delay);
                }
            }
            Message::PreviewExit => self.preview.exit(),
            Message::PreviewDebounce => {
                let (url, size) = match &self.media {
                    Some(media) if media.has_video() => (self.queue.current(), Some(media.video.size())),
                    _ => (None, None),
                };
                match self.preview.on_debounce(url, size) {
                    preview::Debounce::None => {}
                    preview::Debounce::Rearm(delay) => return preview_debounce_after(delay),
                    preview::Debounce::Wait { rx, generation, secs } => {
                        return cosmic::task::future(async move {
                            let outcome = rx.await.unwrap_or(preview::Outcome::Miss { generation, secs });
                            Message::PreviewOutcome(outcome)
                        });
                    }
                }
            }
            Message::PreviewOutcome(outcome) => self.preview.on_outcome(outcome),
            Message::HideControls => {
                self.hide_armed = false;
                let left = CONTROLS_TIMEOUT.saturating_sub(self.controls_at.elapsed());
                if !left.is_zero() {
                    self.hide_armed = true;
                    return hide_after(left);
                }
                // Over the controls, in a menu, paused or with no picture
                // they stay; the next activity arms the timer again.
                if !self.controls_hovered
                    && !self.preview.is_active()
                    && self.menu.is_none()
                    && self.has_video()
                    && !self.paused()
                {
                    self.controls = false;
                    self.preview.exit();
                }
            }
            Message::ControlsHover(on) => {
                self.controls_hovered = on;
                // Out of them, and it may be out of the window with no move
                // told: the time they have starts now.
                if !on {
                    return self.show_controls();
                }
            }
            Message::VideoClick => {
                if self.menu.take().is_some() {
                    return Task::none();
                }
                let now = Instant::now();
                if self.last_click.is_some_and(|t| now.duration_since(t) < DOUBLE_CLICK) {
                    self.last_click = None;
                    return self.set_fullscreen(!self.fullscreen);
                }
                self.last_click = Some(now);
                return self.show_controls();
            }
            Message::Key(mods, key) => return self.on_key(mods, key),
            Message::Scrolled(delta) => {
                let notches = match delta {
                    ScrollDelta::Lines { y, .. } => y as f64,
                    ScrollDelta::Pixels { y, .. } => y as f64 / 20.0,
                };
                if notches != 0.0 {
                    return Task::batch([self.update(Message::VolumeBy(notches * VOLUME_STEP)), self.show_controls()]);
                }
            }
            Message::Dbus(event) => return self.on_dbus(event),
            Message::Look(look) => {
                self.look = look;
                lume_ui::sidebar::reload();
            }
            Message::Drag => return self.core.drag(None),
            Message::Lights(event) => match self.lights.update(event) {
                Some(lume_ui::lights::Light::Close) => return self.handle(Message::Close),
                Some(lume_ui::lights::Light::Minimize) => {
                    self.lights.hovered = false;
                    lume_ui::lights::minimize();
                }
                Some(lume_ui::lights::Light::Zoom) => lume_ui::lights::zoom(),
                None => {}
            },
            Message::WindowMenu => return lume_ui::shell::window::menu(self.window_id()),
            Message::ToggleMaximize => {
                if let Some(id) = self.window_id() {
                    return window::toggle_maximize(id);
                }
            }
            Message::WindowMode(mode) => {
                if mode.fullscreen != self.fullscreen {
                    self.fullscreen = mode.fullscreen;
                    lume_ui::sidebar::set_fullscreen(mode.fullscreen);
                    self.publish();
                    return self.show_controls();
                }
            }
            Message::Close => {
                self.preview.reset();
                self.media = None;
                if let Some(id) = self.window_id() {
                    return window::close(id);
                }
            }
        }
        Task::none()
    }

}

/// The keys that go about a menu: not the film's while one is open.
fn under_menu(key: &Key) -> bool {
    use Named::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Enter, Home};
    matches!(key, Key::Named(ArrowDown | ArrowLeft | ArrowRight | ArrowUp | End | Enter | Home))
}

/// What an event of the window is to the player.
fn heard(event: Event, status: event::Status) -> Option<Message> {
    match event {
        Event::Keyboard(KeyEvent::KeyPressed { modifiers, key, .. })
            if status == event::Status::Ignored =>
        {
            Some(Message::Key(modifiers, key))
        }
        Event::Mouse(MouseEvent::CursorMoved { position }) => Some(Message::PointerMoved(position.x)),
        // Come in and still: no move is told, and the controls are wanted.
        Event::Mouse(MouseEvent::CursorEntered) => Some(Message::PointerEntered),
        Event::Mouse(MouseEvent::CursorLeft) => Some(Message::PreviewExit),
        // Files dropped on the window become the queue.
        Event::Window(window::Event::FileDropped(paths)) => {
            Some(Message::Open(paths.into_iter().filter_map(|p| url::Url::from_file_path(p).ok()).collect()))
        }
        Event::Mouse(MouseEvent::WheelScrolled { delta }) if status == event::Status::Ignored => {
            Some(Message::Scrolled(delta))
        }
        _ => None,
    }
}

fn hide_after(delay: Duration) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(delay).await;
        Message::HideControls
    })
}

fn preview_debounce_after(delay: Duration) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(delay).await;
        Message::PreviewDebounce
    })
}

impl App {
    fn on_dbus(&mut self, event: dbus::Event) -> Task<Message> {
        match event {
            dbus::Event::Open(urls) => {
                let open = self.update(Message::Open(urls));
                Task::batch([open, self.raise()])
            }
            dbus::Event::Raise => self.raise(),
            dbus::Event::PlayPause => self.update(Message::PlayPause),
            dbus::Event::Play => self.update(Message::Play),
            dbus::Event::Pause => self.update(Message::Pause),
            dbus::Event::Stop => self.update(Message::Stop),
            dbus::Event::Next => self.update(Message::Next),
            dbus::Event::Previous => self.update(Message::Previous),
            dbus::Event::SeekBy(by) => self.update(Message::SeekBy(by, true)),
            dbus::Event::SetPosition(secs) => self.update(Message::SetPosition(secs)),
            dbus::Event::Volume(volume) => self.update(Message::Volume(volume)),
            dbus::Event::Repeat(repeat) => self.update(Message::Repeat(repeat)),
            dbus::Event::Shuffle(on) => self.update(Message::Shuffle(on)),
            dbus::Event::Fullscreen(on) => self.update(Message::Fullscreen(on)),
            dbus::Event::Quit => self.update(Message::Close),
        }
    }

    /// Brings the window up (a second launch, MPRIS Raise).
    fn raise(&self) -> Task<Message> {
        match self.window_id() {
            Some(id) => window::minimize(id, false).chain(window::gain_focus(id)),
            None => Task::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_playback_error_is_said_in_words() {
        let (mut app, _) = App::init(Core::default(), Flags { urls: Vec::new() });
        let _ = app.update(Message::PlaybackError("gst-stream-error-quark: Internal data stream error. (1)".into()));
        assert_eq!(app.error.as_deref(), Some(CANNOT_PLAY));
    }

    #[test]
    fn the_arrows_under_a_menu_are_not_the_film_s() {
        let (mut app, _) = App::init(Core::default(), Flags { urls: Vec::new() });
        for key in [Named::ArrowDown, Named::ArrowUp, Named::ArrowLeft, Named::ArrowRight, Named::Enter] {
            app.menu = Some(Menu::Speed);
            let task = app.on_key(Modifiers::empty(), Key::Named(key));
            assert!(task.units() == 0 && app.menu == Some(Menu::Speed), "{key:?}");
        }
    }

    /// The pointer may come over the window in one step, and be still: the
    /// first press is on a control that is seen.
    #[test]
    fn a_pointer_that_comes_in_shows_the_controls() {
        let (mut app, _) = App::init(Core::default(), Flags { urls: Vec::new() });
        app.controls = false;
        let message = heard(Event::Mouse(MouseEvent::CursorEntered), event::Status::Ignored).expect("it is heard");
        let _ = app.update(message);
        assert!(app.controls);
        // Over them the time to hide passed and nobody waits for it: it
        // starts again as the pointer leaves them.
        let _ = app.update(Message::ControlsHover(true));
        app.hide_armed = false;
        let _ = app.update(Message::ControlsHover(false));
        assert!(app.hide_armed);
    }
}
