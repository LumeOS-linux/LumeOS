// SPDX-License-Identifier: GPL-3.0-only
//! Session D-Bus integration: single-instance ownership (`org.lumeos.Player`),
//! MPRIS (`org.mpris.MediaPlayer2.lumeplayer`), the idle inhibitor
//! (`org.freedesktop.ScreenSaver`), and the file chooser portal
//! (`org.freedesktop.portal.FileChooser`).
//!
//! Ownership is claimed before `cosmic::app::run` so a second launch forwards
//! its arguments and exits without starting a window or GPU context. Every
//! interface is registered before requesting any bus name and the connection
//! stays parked on a dedicated single-thread tokio runtime (no polling, no UI
//! thread blocking).

use std::any::TypeId;
use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

use cosmic::iced::{
    Subscription,
    futures::{SinkExt, StreamExt},
    stream,
};
use tokio::sync::mpsc;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Str, Value};

use crate::queue::Repeat;

const APP_BUS_NAME: &str = "org.lumeos.Player";
const APP_OBJECT_PATH: &str = "/org/lumeos/Player";
const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.lumeplayer";
const MPRIS_OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
const SCREENSAVER_BUS_NAME: &str = "org.freedesktop.ScreenSaver";
const SCREENSAVER_OBJECT_PATH: &str = "/org/freedesktop/ScreenSaver";
const SCREENSAVER_INTERFACE: &str = "org.freedesktop.ScreenSaver";
const PORTAL_BUS_NAME: &str = "org.freedesktop.portal.Desktop";
const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_FILE_CHOOSER_INTERFACE: &str = "org.freedesktop.portal.FileChooser";
const PORTAL_REQUEST_INTERFACE: &str = "org.freedesktop.portal.Request";

const SUPPORTED_URI_SCHEMES: &[&str] = &["file", "http", "https"];
const SUPPORTED_MIME_TYPES: &[&str] = &[
    "video/mp4",
    "video/x-matroska",
    "video/webm",
    "video/quicktime",
    "video/x-msvideo",
    "video/mpeg",
    "video/ogg",
    "video/x-flv",
    "video/mp2t",
    "video/3gpp",
    "audio/mpeg",
    "audio/flac",
    "audio/ogg",
    "audio/opus",
    "audio/mp4",
    "audio/aac",
    "audio/wav",
    "audio/x-wav",
    "audio/webm",
    "audio/x-matroska",
];

#[derive(Clone, Debug)]
pub enum Event {
    Open(Vec<url::Url>),
    Raise,
    PlayPause,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    /// Seconds, relative (MPRIS Seek).
    SeekBy(f64),
    /// Seconds, absolute (MPRIS SetPosition).
    SetPosition(f64),
    /// Linear, 1.0 = 100 %.
    Volume(f64),
    Repeat(Repeat),
    Shuffle(bool),
    Fullscreen(bool),
    Quit,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Playback {
    #[default]
    Stopped,
    Playing,
    Paused,
}

/// What MPRIS shows (all but the position, which changes every frame).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub url: Option<url::Url>,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub art_url: Option<url::Url>,
    /// Seconds.
    pub length: f64,
    pub playback: Playback,
    pub volume: f64,
    pub can_next: bool,
    pub can_prev: bool,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub fullscreen: bool,
}

enum Command {
    Publish(Snapshot),
    Seeked(i64),
    InhibitIdle(bool),
    OpenDialog(Option<PathBuf>),
}

struct Ready {
    events: mpsc::UnboundedReceiver<Event>,
    commands: mpsc::UnboundedSender<Command>,
}

/// Hands the event receiver from `start_or_forward` (in `main`) to the iced
/// `Subscription` once the UI runtime starts.
static RECEIVER: OnceLock<Mutex<Option<mpsc::UnboundedReceiver<Event>>>> = OnceLock::new();
/// Non-blocking channel into the D-Bus thread for state updates and idle inhibition.
static COMMANDS: OnceLock<mpsc::UnboundedSender<Command>> = OnceLock::new();
/// Playback position in microseconds, updated every frame without messaging.
static POSITION_US: AtomicI64 = AtomicI64::new(0);
/// Last idle-inhibition state requested from the UI thread to skip duplicates.
static INHIBITED: AtomicBool = AtomicBool::new(false);

struct PlayerApp {
    tx: mpsc::UnboundedSender<Event>,
}

#[zbus::interface(name = "org.lumeos.Player")]
impl PlayerApp {
    fn open(&self, uris: Vec<String>) {
        if uris.is_empty() {
            let _ = self.tx.send(Event::Raise);
            return;
        }
        let urls: Vec<url::Url> = uris.iter().filter_map(|u| crate::to_url(u)).collect();
        let event = if urls.is_empty() { Event::Raise } else { Event::Open(urls) };
        let _ = self.tx.send(event);
    }
}

struct MediaPlayer2 {
    tx: mpsc::UnboundedSender<Event>,
    fullscreen: bool,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl MediaPlayer2 {
    fn raise(&self) {
        let _ = self.tx.send(Event::Raise);
    }

    fn quit(&self) {
        let _ = self.tx.send(Event::Quit);
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_set_fullscreen(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn fullscreen(&self) -> bool {
        self.fullscreen
    }

    #[zbus(property)]
    fn set_fullscreen(&self, on: bool) {
        let _ = self.tx.send(Event::Fullscreen(on));
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &'static str {
        "Player"
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> &'static str {
        APP_BUS_NAME
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> &'static [&'static str] {
        SUPPORTED_URI_SCHEMES
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> &'static [&'static str] {
        SUPPORTED_MIME_TYPES
    }
}

struct MediaPlayer2Player {
    tx: mpsc::UnboundedSender<Event>,
    snapshot: Snapshot,
    track_id: Option<OwnedObjectPath>,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl MediaPlayer2Player {
    fn next(&self) {
        let _ = self.tx.send(Event::Next);
    }

    fn previous(&self) {
        let _ = self.tx.send(Event::Previous);
    }

    fn pause(&self) {
        let _ = self.tx.send(Event::Pause);
    }

    fn play_pause(&self) {
        let _ = self.tx.send(Event::PlayPause);
    }

    fn stop(&self) {
        let _ = self.tx.send(Event::Stop);
    }

    fn play(&self) {
        let _ = self.tx.send(Event::Play);
    }

    fn seek(&self, offset: i64) {
        let _ = self.tx.send(Event::SeekBy(offset as f64 / 1_000_000.0));
    }

    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        if self.track_id.as_ref().is_some_and(|cur| cur.as_str() == track_id.as_str()) {
            let _ = self.tx.send(Event::SetPosition(position as f64 / 1_000_000.0));
        }
    }

    fn open_uri(&self, uri: String) {
        if let Some(url) = crate::to_url(&uri) {
            let _ = self.tx.send(Event::Open(vec![url]));
        }
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> &'static str {
        match self.snapshot.playback {
            Playback::Playing => "Playing",
            Playback::Paused => "Paused",
            Playback::Stopped => "Stopped",
        }
    }

    #[zbus(property)]
    fn loop_status(&self) -> &'static str {
        match self.snapshot.repeat {
            Repeat::Off => "None",
            Repeat::One => "Track",
            Repeat::All => "Playlist",
        }
    }

    #[zbus(property)]
    fn set_loop_status(&self, status: &str) -> zbus::fdo::Result<()> {
        let repeat = match status {
            "None" => Repeat::Off,
            "Track" => Repeat::One,
            "Playlist" => Repeat::All,
            _ => return Err(zbus::fdo::Error::InvalidArgs(format!("unknown LoopStatus: {status}"))),
        };
        let _ = self.tx.send(Event::Repeat(repeat));
        Ok(())
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.snapshot.shuffle
    }

    #[zbus(property)]
    fn set_shuffle(&self, on: bool) {
        let _ = self.tx.send(Event::Shuffle(on));
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let mut map = HashMap::new();
        if let Some(track_id) = &self.track_id
            && let Ok(val) = OwnedValue::try_from(Value::ObjectPath(track_id.clone().into_inner()))
        {
            map.insert("mpris:trackid".to_owned(), val);
        }
        if let Some(length_us) = length_us(self.snapshot.length) {
            map.insert("mpris:length".to_owned(), OwnedValue::from(length_us));
        }
        if !self.snapshot.title.is_empty() {
            map.insert("xesam:title".to_owned(), OwnedValue::from(Str::from(self.snapshot.title.clone())));
        }
        let artists: Vec<String> =
            self.snapshot.artists.iter().filter(|a| !a.is_empty()).cloned().collect();
        if !artists.is_empty()
            && let Ok(val) = OwnedValue::try_from(Value::from(artists))
        {
            map.insert("xesam:artist".to_owned(), val);
        }
        if !self.snapshot.album.is_empty() {
            map.insert("xesam:album".to_owned(), OwnedValue::from(Str::from(self.snapshot.album.clone())));
        }
        if let Some(art_url) = &self.snapshot.art_url {
            map.insert("mpris:artUrl".to_owned(), OwnedValue::from(Str::from(art_url.as_str().to_owned())));
        }
        if let Some(url) = &self.snapshot.url {
            map.insert("xesam:url".to_owned(), OwnedValue::from(Str::from(url.as_str().to_owned())));
        }
        map
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.snapshot.volume
    }

    #[zbus(property)]
    fn set_volume(&self, volume: f64) {
        let _ = self.tx.send(Event::Volume(volume.max(0.0)));
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        POSITION_US.load(Ordering::Relaxed)
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.snapshot.can_next
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.snapshot.can_prev
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.snapshot.playback != Playback::Stopped
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.snapshot.playback != Playback::Stopped
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.snapshot.playback != Playback::Stopped
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

/// Attempts to claim `org.lumeos.Player` on the session bus without queuing.
///
/// If another instance already owns the name, forwards `urls` to
/// `org.lumeos.Player.Open` (or an empty list to raise it) and returns `true`,
/// signaling `main()` to exit with code 0.
///
/// Otherwise serves `org.lumeos.Player`, claims `org.mpris.MediaPlayer2.lumeplayer`
/// if unclaimed, and returns `false` so the app runs normally.
pub fn start_or_forward(urls: &[url::Url]) -> bool {
    let open_uris: Vec<String> = urls.iter().map(|u| u.as_str().to_owned()).collect();

    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<Option<Ready>, ()>>(1);
    let spawned = std::thread::Builder::new()
        .name("lume-player-dbus".into())
        .spawn(move || run_dbus_thread(open_uris, ready_tx));
    if let Err(err) = spawned {
        log::warn!("failed to spawn D-Bus thread: {err}");
        return false;
    }

    match ready_rx.recv() {
        Ok(Ok(Some(ready))) => {
            let _ = RECEIVER.set(Mutex::new(Some(ready.events)));
            let _ = COMMANDS.set(ready.commands);
            false
        }
        Ok(Ok(None)) => true,
        Ok(Err(())) | Err(_) => false,
    }
}

fn run_dbus_thread(
    open_uris: Vec<String>,
    ready_tx: std::sync::mpsc::SyncSender<Result<Option<Ready>, ()>>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(err) => {
            log::warn!("failed to start D-Bus runtime: {err}");
            let _ = ready_tx.send(Err(()));
            return;
        }
    };

    rt.block_on(async move {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let builder = match zbus::connection::Builder::session() {
            Ok(b) => b,
            Err(err) => {
                log::warn!("session D-Bus unavailable: {err}");
                let _ = ready_tx.send(Err(()));
                return;
            }
        };
        let builder = match builder
            .serve_at(APP_OBJECT_PATH, PlayerApp { tx: event_tx.clone() })
            .and_then(|b| b.serve_at(MPRIS_OBJECT_PATH, MediaPlayer2 { tx: event_tx.clone(), fullscreen: false }))
            .and_then(|b| {
                b.serve_at(
                    MPRIS_OBJECT_PATH,
                    MediaPlayer2Player { tx: event_tx.clone(), snapshot: Snapshot::default(), track_id: None },
                )
            }) {
            Ok(b) => b,
            Err(err) => {
                log::warn!("failed to register D-Bus interfaces: {err}");
                let _ = ready_tx.send(Err(()));
                return;
            }
        };
        let conn = match builder.build().await {
            Ok(c) => c,
            Err(err) => {
                log::warn!("failed to connect to session D-Bus: {err}");
                let _ = ready_tx.send(Err(()));
                return;
            }
        };

        let no_queue = RequestNameFlags::DoNotQueue.into();
        match conn.request_name_with_flags(APP_BUS_NAME, no_queue).await {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                let mpris_active = match conn.request_name_with_flags(MPRIS_BUS_NAME, no_queue).await {
                    Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                        log::info!("acquired {MPRIS_BUS_NAME}");
                        true
                    }
                    // zbus reports a taken name as Err(NameTaken), not Ok(Exists).
                    Ok(reply) => {
                        log::info!("{MPRIS_BUS_NAME} already owned ({reply:?}); continuing without MPRIS");
                        false
                    }
                    Err(zbus::Error::NameTaken) => {
                        log::info!("{MPRIS_BUS_NAME} already owned; continuing without MPRIS");
                        false
                    }
                    Err(err) => {
                        log::warn!("could not acquire {MPRIS_BUS_NAME}: {err}");
                        false
                    }
                };
                let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
                let _ = ready_tx.send(Ok(Some(Ready { events: event_rx, commands: cmd_tx })));
                run_command_loop(&conn, cmd_rx, event_tx, mpris_active).await;
            }
            // Another instance: zbus reports a taken name as Err(NameTaken)
            // (never Ok(Exists) with DoNotQueue).
            Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
                match conn
                    .call_method(
                        Some(APP_BUS_NAME),
                        APP_OBJECT_PATH,
                        Some(APP_BUS_NAME),
                        "Open",
                        &(open_uris,),
                    )
                    .await
                {
                    Ok(_) => {
                        let _ = ready_tx.send(Ok(None));
                    }
                    Err(err) => {
                        log::warn!("failed to forward open request to {APP_BUS_NAME}: {err}");
                        let _ = ready_tx.send(Err(()));
                    }
                }
            }
            Err(err) => {
                log::warn!("failed to request {APP_BUS_NAME}: {err}");
                let _ = ready_tx.send(Err(()));
            }
        }
    });
}

async fn run_command_loop(
    conn: &zbus::Connection,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::UnboundedSender<Event>,
    mpris_active: bool,
) {
    let root_ref = if mpris_active {
        match conn.object_server().interface::<_, MediaPlayer2>(MPRIS_OBJECT_PATH).await {
            Ok(r) => Some(r),
            Err(err) => {
                log::warn!("failed to obtain MediaPlayer2 interface ref: {err}");
                None
            }
        }
    } else {
        None
    };
    let player_ref = if mpris_active {
        match conn.object_server().interface::<_, MediaPlayer2Player>(MPRIS_OBJECT_PATH).await {
            Ok(r) => Some(r),
            Err(err) => {
                log::warn!("failed to obtain MediaPlayer2.Player interface ref: {err}");
                None
            }
        }
    } else {
        None
    };

    let mut last = Snapshot::default();
    let mut track_seq: u64 = 0;
    let mut dialog_seq: u64 = 0;
    let mut inhibit_cookie: Option<u32> = None;

    // Parks on the channel + D-Bus socket reactor until process exit.
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            Command::Publish(next) => {
                if next == last {
                    continue;
                }
                if let Some(root_ref) = &root_ref
                    && next.fullscreen != last.fullscreen
                {
                    let mut root = root_ref.get_mut().await;
                    root.fullscreen = next.fullscreen;
                    log_signal("Fullscreen", root.fullscreen_changed(root_ref.signal_emitter()).await);
                }
                if let Some(player_ref) = &player_ref {
                    let meta_changed = metadata_changed(&last, &next);
                    let url_changed = next.url != last.url;
                    let old_has_media = last.playback != Playback::Stopped;
                    let new_has_media = next.playback != Playback::Stopped;

                    let mut player = player_ref.get_mut().await;
                    if url_changed {
                        player.track_id = if next.url.is_some() {
                            track_seq += 1;
                            OwnedObjectPath::try_from(format!("/org/lumeos/Player/track/{track_seq}")).ok()
                        } else {
                            None
                        };
                    }
                    player.snapshot = next.clone();

                    let emitter = player_ref.signal_emitter();
                    if next.playback != last.playback {
                        log_signal("PlaybackStatus", player.playback_status_changed(emitter).await);
                    }
                    if next.repeat != last.repeat {
                        log_signal("LoopStatus", player.loop_status_changed(emitter).await);
                    }
                    if next.shuffle != last.shuffle {
                        log_signal("Shuffle", player.shuffle_changed(emitter).await);
                    }
                    if meta_changed {
                        log_signal("Metadata", player.metadata_changed(emitter).await);
                    }
                    if next.volume.to_bits() != last.volume.to_bits() {
                        log_signal("Volume", player.volume_changed(emitter).await);
                    }
                    if next.can_next != last.can_next {
                        log_signal("CanGoNext", player.can_go_next_changed(emitter).await);
                    }
                    if next.can_prev != last.can_prev {
                        log_signal("CanGoPrevious", player.can_go_previous_changed(emitter).await);
                    }
                    if new_has_media != old_has_media {
                        log_signal("CanPlay", player.can_play_changed(emitter).await);
                        log_signal("CanPause", player.can_pause_changed(emitter).await);
                        log_signal("CanSeek", player.can_seek_changed(emitter).await);
                    }
                }
                last = next;
            }
            Command::Seeked(position_us) => {
                if let Some(player_ref) = &player_ref {
                    log_signal("Seeked", player_ref.seeked(position_us).await);
                }
            }
            Command::InhibitIdle(true) => {
                if inhibit_cookie.is_some() {
                    continue;
                }
                match conn
                    .call_method(
                        Some(SCREENSAVER_BUS_NAME),
                        SCREENSAVER_OBJECT_PATH,
                        Some(SCREENSAVER_INTERFACE),
                        "Inhibit",
                        &("Player", "Playing video"),
                    )
                    .await
                {
                    Ok(reply) => match reply.body().deserialize::<u32>() {
                        Ok(cookie) => inhibit_cookie = Some(cookie),
                        Err(err) => log::warn!("invalid ScreenSaver.Inhibit reply: {err}"),
                    },
                    Err(err) => log::warn!("failed to inhibit idle via {SCREENSAVER_BUS_NAME}: {err}"),
                }
            }
            Command::InhibitIdle(false) => {
                let Some(cookie) = inhibit_cookie.take() else {
                    continue;
                };
                if let Err(err) = conn
                    .call_method(
                        Some(SCREENSAVER_BUS_NAME),
                        SCREENSAVER_OBJECT_PATH,
                        Some(SCREENSAVER_INTERFACE),
                        "UnInhibit",
                        &(cookie,),
                    )
                    .await
                {
                    log::warn!("failed to uninhibit idle via {SCREENSAVER_BUS_NAME}: {err}");
                }
            }
            Command::OpenDialog(current_folder) => {
                dialog_seq += 1;
                let token = format!("lume_player_{}_{dialog_seq}", std::process::id());
                let conn = conn.clone();
                let tx = event_tx.clone();
                tokio::spawn(async move {
                    run_file_dialog(conn, tx, current_folder, token).await;
                });
            }
        }
    }
}

async fn run_file_dialog(
    conn: zbus::Connection,
    tx: mpsc::UnboundedSender<Event>,
    current_folder: Option<PathBuf>,
    token: String,
) {
    let Some(unique_name) = conn.unique_name() else {
        log::warn!("session D-Bus connection has no unique name; cannot open file chooser");
        return;
    };
    let expected_path = portal_request_path(unique_name.as_str(), &token);

    // Subscribe before calling OpenFile so a fast Response is never missed.
    let mut stream = match subscribe_portal_response(&conn, &expected_path).await {
        Ok(stream) => stream,
        Err(err) => {
            log::warn!("failed to subscribe to portal response at {expected_path}: {err}");
            return;
        }
    };

    let mut options: HashMap<&str, Value<'_>> = HashMap::with_capacity(5);
    options.insert("handle_token", Value::from(token.as_str()));
    options.insert("multiple", Value::from(true));
    options.insert("modal", Value::from(true));
    options.insert("filters", portal_filters());
    if let Some(folder) = current_folder.filter(|p| !p.as_os_str().is_empty()) {
        options.insert("current_folder", Value::from(encode_portal_path(&folder)));
    }

    let reply = match conn
        .call_method(
            Some(PORTAL_BUS_NAME),
            PORTAL_OBJECT_PATH,
            Some(PORTAL_FILE_CHOOSER_INTERFACE),
            "OpenFile",
            &("", "Open", options),
        )
        .await
    {
        Ok(reply) => reply,
        Err(err) => {
            log::warn!("failed to open file chooser via {PORTAL_BUS_NAME}: {err}");
            return;
        }
    };

    match reply.body().deserialize::<OwnedObjectPath>() {
        Ok(actual_path) if actual_path.as_str() != expected_path => {
            match subscribe_portal_response(&conn, actual_path.as_str()).await {
                Ok(new_stream) => stream = new_stream,
                Err(err) => {
                    log::warn!("failed to subscribe to portal response at {actual_path}: {err}");
                    return;
                }
            }
        }
        Ok(_) => {}
        Err(err) => {
            log::warn!("invalid FileChooser.OpenFile reply: {err}");
            return;
        }
    }

    let Some(msg) = stream.next().await else {
        log::warn!("file chooser portal response stream ended unexpectedly");
        return;
    };
    let msg = match msg {
        Ok(msg) => msg,
        Err(err) => {
            log::warn!("error reading file chooser portal response: {err}");
            return;
        }
    };
    let (response, results) = match msg.body().deserialize::<(u32, HashMap<String, OwnedValue>)>() {
        Ok(payload) => payload,
        Err(err) => {
            log::warn!("invalid file chooser portal Response payload: {err}");
            return;
        }
    };
    match response {
        0 => {
            let urls = extract_portal_uris(&results);
            if !urls.is_empty() {
                let _ = tx.send(Event::Open(urls));
            }
        }
        1 => {}
        other => log::warn!("file chooser portal finished with error code {other}"),
    }
}

async fn subscribe_portal_response(
    conn: &zbus::Connection,
    path: &str,
) -> zbus::Result<zbus::MessageStream> {
    // No sender: the signal comes from the portal's unique name, and the
    // request path (our handle token) is unique already.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .path(path)?
        .interface(PORTAL_REQUEST_INTERFACE)?
        .member("Response")?
        .build();
    zbus::MessageStream::for_match_rule(rule, conn, Some(4)).await
}

fn portal_request_path(unique_name: &str, token: &str) -> String {
    let sender = unique_name.trim_start_matches(':').replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sender}/{token}")
}

fn portal_filters() -> Value<'static> {
    let glob = |ext: &str| (0u32, format!("*.{ext}"));
    let media: Vec<(u32, String)> = crate::queue::VIDEO_EXTS
        .iter()
        .chain(crate::queue::AUDIO_EXTS.iter())
        .copied()
        .map(glob)
        .collect();
    let videos: Vec<(u32, String)> = crate::queue::VIDEO_EXTS.iter().copied().map(glob).collect();
    let audio: Vec<(u32, String)> = crate::queue::AUDIO_EXTS.iter().copied().map(glob).collect();
    let all: Vec<(u32, String)> = vec![(0u32, "*".to_owned())];
    let filters: Vec<(String, Vec<(u32, String)>)> = vec![
        ("Media".to_owned(), media),
        ("Videos".to_owned(), videos),
        ("Audio".to_owned(), audio),
        ("All files".to_owned(), all),
    ];
    Value::from(filters)
}

fn encode_portal_path(path: &Path) -> Vec<u8> {
    let mut bytes = path.as_os_str().as_bytes().to_vec();
    if bytes.last() != Some(&0) {
        bytes.push(0);
    }
    bytes
}

fn extract_portal_uris(results: &HashMap<String, OwnedValue>) -> Vec<url::Url> {
    let Some(val) = results.get("uris") else {
        return Vec::new();
    };
    let mut inner: &Value<'_> = val;
    while let Value::Value(v) = inner {
        inner = v;
    }
    let Value::Array(arr) = inner else {
        log::warn!("file chooser portal 'uris' field is not an array");
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| match item {
            Value::Str(s) => crate::to_url(s.as_str()),
            _ => None,
        })
        .collect()
}

/// Iced subscription delivering D-Bus calls into the app's update loop.
pub fn subscription() -> Subscription<Event> {
    struct DbusEvents;
    Subscription::run_with(TypeId::of::<DbusEvents>(), |_| {
        stream::channel(32, |mut output: cosmic::iced::futures::channel::mpsc::Sender<Event>| async move {
            let rx = RECEIVER.get().and_then(|m| m.lock().ok().and_then(|mut g| g.take()));
            if let Some(mut rx) = rx {
                while let Some(event) = rx.recv().await {
                    if output.send(event).await.is_err() {
                        break;
                    }
                }
            }
            std::future::pending::<()>().await;
        })
    })
}

/// Publishes a new MPRIS state snapshot without blocking the UI thread.
pub fn publish(snapshot: Snapshot) {
    send_command(Command::Publish(snapshot));
}

/// Updates the playback position read by MPRIS `Position` (no D-Bus traffic).
pub fn position(secs: f64) {
    POSITION_US.store(secs_to_us(secs), Ordering::Relaxed);
}

/// Updates the position and emits the MPRIS `Seeked` signal.
pub fn seeked(secs: f64) {
    let us = secs_to_us(secs);
    POSITION_US.store(us, Ordering::Relaxed);
    send_command(Command::Seeked(us));
}

/// Inhibits or releases idle timeout via `org.freedesktop.ScreenSaver` on state transitions.
pub fn inhibit_idle(on: bool) {
    if INHIBITED.swap(on, Ordering::Relaxed) != on {
        send_command(Command::InhibitIdle(on));
    }
}

/// Opens the system file chooser portal without blocking the UI thread.
pub fn open_file_dialog(current_folder: Option<PathBuf>) {
    send_command(Command::OpenDialog(current_folder));
}

fn send_command(cmd: Command) {
    if let Some(tx) = COMMANDS.get() {
        let _ = tx.send(cmd);
    }
}

fn secs_to_us(secs: f64) -> i64 {
    if secs.is_finite() && secs > 0.0 {
        (secs * 1_000_000.0).round().min(i64::MAX as f64) as i64
    } else {
        0
    }
}

fn length_us(secs: f64) -> Option<i64> {
    if secs.is_finite() && secs > 0.0 { Some(secs_to_us(secs)) } else { None }
}

fn metadata_changed(old: &Snapshot, new: &Snapshot) -> bool {
    old.url != new.url
        || old.title != new.title
        || old.artists != new.artists
        || old.album != new.album
        || old.art_url != new.art_url
        || length_us(old.length) != length_us(new.length)
}

fn log_signal(name: &str, res: zbus::Result<()>) {
    if let Err(err) = res {
        log::warn!("failed to emit D-Bus signal {name}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_request_path_formats_sender_and_token() {
        assert_eq!(
            portal_request_path(":1.42", "lume_player_123_1"),
            "/org/freedesktop/portal/desktop/request/1_42/lume_player_123_1"
        );
    }

    #[test]
    fn portal_filters_has_expected_dbus_signature() {
        let val = portal_filters();
        assert_eq!(val.value_signature().to_string(), "a(sa(us))");
    }

    #[test]
    fn encode_portal_path_is_nul_terminated_ay() {
        let bytes = encode_portal_path(Path::new("/tmp/videos"));
        assert_eq!(bytes, b"/tmp/videos\0");
        assert_eq!(Value::from(bytes).value_signature().to_string(), "ay");
    }

    #[test]
    fn extract_portal_uris_parses_file_urls() {
        let mut results = HashMap::new();
        let uris = vec!["file:///tmp/a.mp4".to_owned(), "file:///tmp/b.flac".to_owned()];
        results.insert("uris".to_owned(), OwnedValue::try_from(Value::from(uris)).unwrap());
        let urls = extract_portal_uris(&results);
        assert_eq!(
            urls.iter().map(url::Url::as_str).collect::<Vec<_>>(),
            vec!["file:///tmp/a.mp4", "file:///tmp/b.flac"]
        );
    }

    #[test]
    fn extract_portal_uris_handles_empty_and_missing() {
        let mut results = HashMap::new();
        assert!(extract_portal_uris(&results).is_empty());
        let empty: Vec<String> = Vec::new();
        results.insert("uris".to_owned(), OwnedValue::try_from(Value::from(empty)).unwrap());
        assert!(extract_portal_uris(&results).is_empty());
    }
}
