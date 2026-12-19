//! Media players over MPRIS: the players on the session bus, which one the
//! bar follows (the one playing, else the last that played; the wheel picks
//! another), its track and state; transport controls, seek, shuffle, loop and
//! cached cover art.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use futures_util::StreamExt;
use tokio::sync::{mpsc, watch};
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// [`PREFIX`] as a match rule's namespace.
const NAMESPACE: &str = "org.mpris.MediaPlayer2";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_IFACE: &str = "org.mpris.MediaPlayer2.Player";
const ART_CACHE_MAX: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Loop {
    #[default]
    None,
    Track,
    Playlist,
}

impl Loop {
    pub fn from_mpris(s: &str) -> Option<Self> {
        match s {
            "None" => Some(Self::None),
            "Track" => Some(Self::Track),
            "Playlist" => Some(Self::Playlist),
            _ => None,
        }
    }

    pub fn as_mpris(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Track => "Track",
            Self::Playlist => "Playlist",
        }
    }

    /// Cycles None → Playlist → Track → None (Media.qml `cycleLoop`).
    pub fn next(self) -> Self {
        match self {
            Self::None => Self::Playlist,
            Self::Playlist => Self::Track,
            Self::Track => Self::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    pub bus: String,
    pub identity: String,
    pub desktop: String,
    pub playing: bool,
    /// PlaybackStatus is neither Playing nor Paused.
    pub stopped: bool,
    pub title: String,
    pub artist: String,
    pub art_url: String,
    /// Track length in microseconds (0 when unknown).
    pub length_us: i64,
    /// Position in microseconds read at `position_at`.
    pub position_us: i64,
    /// Instant when `position_us` was sampled.
    pub position_at: Instant,
    /// Playback rate (defaults to 1.0).
    pub rate: f64,
    /// `None` when the player does not advertise Shuffle.
    pub shuffle: Option<bool>,
    /// `None` when the player does not advertise LoopStatus.
    pub loop_status: Option<Loop>,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    pub can_seek: bool,
    pub can_control: bool,
    pub track_id: String,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            bus: String::new(),
            identity: String::new(),
            desktop: String::new(),
            playing: false,
            stopped: true,
            title: String::new(),
            artist: String::new(),
            art_url: String::new(),
            length_us: 0,
            position_us: 0,
            position_at: Instant::now(),
            rate: 1.0,
            shuffle: None,
            loop_status: None,
            can_go_next: false,
            can_go_previous: false,
            can_seek: false,
            can_control: false,
            track_id: String::new(),
        }
    }
}

impl Player {
    /// Estimated current position in microseconds, interpolating while playing
    /// and clamped to `length_us` when known.
    pub fn position_now(&self) -> i64 {
        let pos = if self.playing {
            let elapsed = self.position_at.elapsed().as_secs_f64();
            let rate = if self.rate.is_finite() && self.rate > 0.0 { self.rate } else { 1.0 };
            self.position_us.saturating_add((elapsed * 1_000_000.0 * rate) as i64)
        } else {
            self.position_us
        };
        let pos = pos.max(0);
        if self.length_us > 0 { pos.min(self.length_us) } else { pos }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub players: Vec<Player>,
    /// The followed player's index.
    pub active: Option<usize>,
}

impl State {
    pub fn current(&self) -> Option<&Player> {
        self.active.and_then(|i| self.players.get(i))
    }
}

/// How far the shown clock may be off before a new reading of it counts.
const POSITION_SLACK_US: u64 = 500_000;

/// Whether `next` shows nothing `shown` does not: a player's position is read
/// again with every signal, and the one on screen already runs on its own
/// ([`Player::position_now`]); only a jump (a seek, a stall) is news.
fn shows_the_same(shown: &State, next: &State) -> bool {
    shown.active == next.active
        && shown.players.len() == next.players.len()
        && shown.players.iter().zip(&next.players).all(|(a, b)| {
            a.position_now().abs_diff(b.position_now()) <= POSITION_SLACK_US
                && *b == Player { position_us: b.position_us, position_at: b.position_at, ..a.clone() }
        })
}

#[derive(Debug, Clone, Copy)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    /// Follow the next (+1) or previous (-1) player.
    Cycle(i32),
    /// Seek to an absolute position in microseconds.
    Seek(i64),
    SetShuffle(bool),
    SetLoop(Loop),
    /// Re-read every player's state and position.
    Resync,
}

/// Extracts an integer microsecond value tolerating non-compliant players that
/// send `u64`, `i32`, `u32` or `f64` instead of `i64`.
fn value_to_i64(v: &OwnedValue) -> Option<i64> {
    if let Ok(x) = v.try_clone().and_then(i64::try_from) {
        return Some(x);
    }
    if let Ok(x) = v.try_clone().and_then(u64::try_from) {
        return Some(x.min(i64::MAX as u64) as i64);
    }
    if let Ok(x) = v.try_clone().and_then(i32::try_from) {
        return Some(i64::from(x));
    }
    if let Ok(x) = v.try_clone().and_then(u32::try_from) {
        return Some(i64::from(x));
    }
    if let Ok(x) = v.try_clone().and_then(f64::try_from)
        && x.is_finite()
    {
        return Some(x as i64);
    }
    None
}

fn prop_i64(p: &HashMap<String, OwnedValue>, k: &str) -> Option<i64> {
    value_to_i64(p.get(k)?)
}

fn prop_f64(p: &HashMap<String, OwnedValue>, k: &str) -> Option<f64> {
    let v = p.get(k)?;
    v.try_clone().and_then(f64::try_from).ok().filter(|r| r.is_finite() && *r > 0.0)
}

fn prop_bool(p: &HashMap<String, OwnedValue>, k: &str) -> Option<bool> {
    let v = p.get(k)?;
    v.try_clone().and_then(bool::try_from).ok()
}

async fn read_position(conn: &zbus::Connection, bus: &str) -> Option<i64> {
    let reply = conn
        .call_method(Some(bus), PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(PLAYER_IFACE, "Position"))
        .await
        .ok()?;
    let val: OwnedValue = reply.body().deserialize().ok()?;
    value_to_i64(&val)
}

async fn read_player(conn: &zbus::Connection, bus: &str) -> Option<Player> {
    let root = crate::dbus::props(conn, bus, PATH, "org.mpris.MediaPlayer2").await;
    let p = crate::dbus::props(conn, bus, PATH, PLAYER_IFACE).await;
    let mut position_at = Instant::now();
    if p.is_empty() {
        return None;
    }
    let status = crate::dbus::s(&p, "PlaybackStatus");
    if status.is_empty() {
        return None;
    }
    let meta = p
        .get("Metadata")
        .and_then(|v| HashMap::<String, OwnedValue>::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default();
    let artist = meta
        .get("xesam:artist")
        .and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
        .map(|a| a.join(", "))
        .unwrap_or_default();
    let length_us = prop_i64(&meta, "mpris:length").unwrap_or(0).max(0);
    // Some players omit Position from GetAll; fall back to an explicit Get.
    let position_us = match prop_i64(&p, "Position") {
        Some(pos) => pos.max(0),
        None => {
            let pos = read_position(conn, bus).await.unwrap_or(0).max(0);
            position_at = Instant::now();
            pos
        }
    };
    let rate = prop_f64(&p, "Rate").unwrap_or(1.0);
    let shuffle = prop_bool(&p, "Shuffle");
    let loop_status = p
        .get("LoopStatus")
        .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
        .and_then(|s| Loop::from_mpris(&s));
    let mut track_id = crate::dbus::path(&meta, "mpris:trackid");
    if track_id.is_empty() {
        track_id = crate::dbus::s(&meta, "mpris:trackid");
    }
    Some(Player {
        bus: bus.to_string(),
        identity: crate::dbus::s(&root, "Identity"),
        desktop: crate::dbus::s(&root, "DesktopEntry"),
        playing: status == "Playing",
        stopped: status != "Playing" && status != "Paused",
        title: crate::dbus::s(&meta, "xesam:title"),
        artist,
        art_url: crate::dbus::s(&meta, "mpris:artUrl"),
        length_us,
        position_us,
        position_at,
        rate,
        shuffle,
        loop_status,
        can_go_next: crate::dbus::b(&p, "CanGoNext"),
        can_go_previous: crate::dbus::b(&p, "CanGoPrevious"),
        can_seek: crate::dbus::b(&p, "CanSeek"),
        can_control: prop_bool(&p, "CanControl").unwrap_or(true),
        track_id,
    })
}

async fn names(conn: &zbus::Connection) -> Vec<String> {
    let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await else { return Vec::new() };
    let mut out: Vec<String> = dbus
        .list_names()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|n| n.to_string())
        .filter(|n| n.starts_with(PREFIX) && !n.ends_with(".playerctld"))
        .collect();
    out.sort();
    out
}

/// A browser skipping a track reports Stopped with empty metadata for about
/// half a second (Brave: 520 ms, the same player throughout), then Playing
/// with the new track. A listed player that stops stays this long, showing
/// its last track: otherwise every skip closed the pill and the island.
pub const STOPPED_GRACE: Duration = Duration::from_secs(3);

/// Which players are listed and which one the bar follows (Media.qml
/// `_refresh` and `_pick`).
#[derive(Default)]
struct Follow {
    /// The followed player, by bus name.
    followed: Option<String>,
    /// Chosen by hand (the wheel): kept while it exists.
    manual: bool,
    /// The players that stopped while listed: since when, and their last track.
    lingering: HashMap<String, (Instant, Player)>,
    /// The last list published.
    listed: Vec<Player>,
}

impl Follow {
    /// The players just read (Stopped ones included) → the state to publish.
    fn settle(&mut self, read: Vec<Player>, now: Instant) -> State {
        let mut lingering = std::mem::take(&mut self.lingering);
        let mut players = Vec::with_capacity(read.len());
        for mut p in read {
            if !p.stopped {
                players.push(p);
                continue;
            }
            // One that resumed, left or was never listed does not linger;
            // anything else Stopped stays out, as a dead entry.
            let held = match lingering.remove(&p.bus) {
                Some(l) => Some(l),
                None => self.listed.iter().find(|l| l.bus == p.bus).map(|l| (now, l.clone())),
            };
            let Some((since, last)) = held.filter(|(since, _)| now.saturating_duration_since(*since) < STOPPED_GRACE)
            else {
                continue;
            };
            if p.title.is_empty() {
                p.title = last.title.clone();
                p.artist = last.artist.clone();
                p.art_url = last.art_url.clone();
                p.length_us = last.length_us;
                p.position_us = last.position_us;
            }
            self.lingering.insert(p.bus.clone(), (since, if last.title.is_empty() { p.clone() } else { last }));
            players.push(p);
        }

        let has = |bus: &String| players.iter().any(|p| &p.bus == bus);
        let current = self.followed.clone().filter(has);
        self.followed = if players.is_empty() {
            None
        } else if current.as_ref().is_some_and(|f| self.lingering.contains_key(f)) {
            // A skip in progress keeps the card, even with another player going.
            current
        } else if self.manual && current.is_some() {
            current
        } else if let Some(p) = players.iter().find(|p| p.playing) {
            self.manual = false;
            Some(p.bus.clone())
        } else {
            self.manual = false;
            current.or_else(|| players.first().map(|p| p.bus.clone()))
        };
        if self.followed.is_none() {
            self.manual = false;
        }
        let active = self.followed.as_ref().and_then(|f| players.iter().position(|p| &p.bus == f));
        self.listed = players.clone();
        State { players, active }
    }

    /// When the first lingering player is let go: read everything again then.
    fn deadline(&self) -> Option<Instant> {
        self.lingering.values().map(|(since, _)| *since + STOPPED_GRACE).min()
    }
}

pub struct Handle {
    pub rx: watch::Receiver<State>,
    pub tx: mpsc::UnboundedSender<Command>,
}

pub fn spawn() -> Handle {
    let (tx, rx) = watch::channel(State::default());
    let (ctx, mut crx) = mpsc::unbounded_channel::<Command>();
    tokio::spawn(async move {
        let mut follow = Follow::default();
        loop {
            let Ok(conn) = zbus::Connection::session().await else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let rule = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .path(PATH)
                .map(|r| r.build());
            let owners = zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender("org.freedesktop.DBus")
                .and_then(|r| r.member("NameOwnerChanged"))
                // Players only: every program connecting to the bus changes an
                // owner, and each change read all the players again.
                .and_then(|r| r.arg0ns(NAMESPACE))
                .map(|r| r.build());
            let (Ok(rule), Ok(owners)) = (rule, owners) else { return };
            let (Ok(a), Ok(b)) = (
                zbus::MessageStream::for_match_rule(rule, &conn, Some(64)).await,
                zbus::MessageStream::for_match_rule(owners, &conn, Some(64)).await,
            ) else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let mut events = futures_util::stream::select(a, b);
            let mut refresh = true;
            loop {
                if refresh {
                    let mut players = Vec::new();
                    for n in names(&conn).await {
                        if let Some(p) = read_player(&conn, &n).await {
                            players.push(p);
                        }
                    }
                    let next = follow.settle(players, Instant::now());
                    tx.send_if_modified(|shown| {
                        let news = !shows_the_same(shown, &next);
                        if news {
                            *shown = next;
                        }
                        news
                    });
                    refresh = false;
                }
                let grace = follow.deadline();
                tokio::select! {
                    // A one-shot wake at the end of a stopped player's grace.
                    _ = tokio::time::sleep_until(grace.unwrap_or_else(Instant::now).into()), if grace.is_some() => {
                        refresh = true;
                    }
                    m = events.next() => {
                        if m.is_none() { break; }
                        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(60), events.next()).await {}
                        refresh = true;
                    }
                    c = crx.recv() => {
                        let Some(c) = c else { return };
                        if matches!(c, Command::Resync) {
                            refresh = true;
                            continue;
                        }
                        let state = tx.borrow().clone();
                        let Some(cur) = state.current() else { continue };
                        match c {
                            Command::PlayPause | Command::Next | Command::Previous => {
                                let method = match c {
                                    Command::PlayPause => "PlayPause",
                                    Command::Next => "Next",
                                    Command::Previous => "Previous",
                                    _ => unreachable!(),
                                };
                                let _ = conn
                                    .call_method(Some(cur.bus.as_str()), PATH, Some(PLAYER_IFACE), method, &())
                                    .await;
                            }
                            Command::Cycle(d) => {
                                let n = state.players.len() as i32;
                                if n > 1 {
                                    let i = (state.active.unwrap_or(0) as i32 + d).rem_euclid(n) as usize;
                                    follow.followed = Some(state.players[i].bus.clone());
                                    follow.manual = true;
                                    refresh = true;
                                }
                            }
                            Command::Seek(pos) => {
                                if let Ok(tid) = ObjectPath::try_from(cur.track_id.as_str()) {
                                    let _ = conn
                                        .call_method(
                                            Some(cur.bus.as_str()),
                                            PATH,
                                            Some(PLAYER_IFACE),
                                            "SetPosition",
                                            &(tid, pos.max(0)),
                                        )
                                        .await;
                                }
                                refresh = true;
                            }
                            Command::SetShuffle(on) => {
                                let _ = conn
                                    .call_method(
                                        Some(cur.bus.as_str()),
                                        PATH,
                                        Some("org.freedesktop.DBus.Properties"),
                                        "Set",
                                        &(PLAYER_IFACE, "Shuffle", Value::from(on)),
                                    )
                                    .await;
                                refresh = true;
                            }
                            Command::SetLoop(mode) => {
                                let _ = conn
                                    .call_method(
                                        Some(cur.bus.as_str()),
                                        PATH,
                                        Some("org.freedesktop.DBus.Properties"),
                                        "Set",
                                        &(PLAYER_IFACE, "LoopStatus", Value::from(mode.as_mpris())),
                                    )
                                    .await;
                                refresh = true;
                            }
                            Command::Resync => unreachable!(),
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    Handle { rx, tx: ctx }
}

/// Resolves an MPRIS `mpris:artUrl` to a local file path:
/// - `file://`: percent-decoded path if it exists on disk.
/// - `http(s)://`: downloaded once into `$XDG_RUNTIME_DIR/lume-bar-art/<hash>`,
///   keeping at most ~20 cached files.
/// - anything else: `None`.
pub async fn art_file(url: &str) -> Option<PathBuf> {
    if let Some(rest) = url.strip_prefix("file://") {
        let raw = rest.strip_prefix("localhost").unwrap_or(rest);
        let path = PathBuf::from(OsString::from_vec(percent_decode(raw)));
        if path.is_file() {
            return Some(path);
        }
        // Retry without URI query/fragment if the player appended a cache-buster.
        let clean = raw.split(['?', '#']).next().unwrap_or(raw);
        if clean.len() < raw.len() {
            let trimmed = PathBuf::from(OsString::from_vec(percent_decode(clean)));
            if trimmed.is_file() {
                return Some(trimmed);
            }
        }
        return None;
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }

    let dir = art_cache_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{:016x}", fnv1a_64(url.as_bytes())));
    if std::fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Some(dest);
    }

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{:016x}.{}.{seq}.tmp", fnv1a_64(url.as_bytes()), std::process::id()));
    let ok = tokio::process::Command::new("curl")
        .args(["-sfL", "--max-time", "10", "-o"])
        .arg(&tmp)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success());
    if !ok || !std::fs::metadata(&tmp).is_ok_and(|m| m.is_file() && m.len() > 0) {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    if std::fs::rename(&tmp, &dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    prune_art_cache(&dir, &dest);
    Some(dest)
}

fn art_cache_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("lume-bar-art")
}

fn prune_art_cache(dir: &Path, keep: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(PathBuf, SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().is_some_and(|ext| ext == "tmp") {
                return None;
            }
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            Some((p, meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
        })
        .collect();
    if files.len() <= ART_CACHE_MAX {
        return;
    }
    files.sort_by_key(|(_, t)| *t);
    let excess = files.len() - ART_CACHE_MAX;
    let mut removed = 0;
    for (p, _) in files {
        if removed >= excess {
            break;
        }
        if p == keep {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(b[i + 1]), hex_nibble(b[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player(bus: &str, status: &str, title: &str) -> Player {
        Player {
            bus: bus.into(),
            playing: status == "Playing",
            stopped: status != "Playing" && status != "Paused",
            title: title.into(),
            artist: if title.is_empty() { String::new() } else { format!("{title} artist") },
            ..Player::default()
        }
    }

    fn followed(s: &State) -> Option<(&str, &str)> {
        s.current().map(|p| (p.bus.as_str(), p.title.as_str()))
    }

    #[test]
    fn only_a_jump_of_the_clock_is_news() {
        let at = Instant::now().checked_sub(Duration::from_secs(10)).unwrap();
        let playing = |position_us: i64, position_at: Instant| State {
            players: vec![Player { position_us, position_at, length_us: 200_000_000, ..player("a", "Playing", "A") }],
            active: Some(0),
        };
        // Read at 5 s ten seconds ago: 15 s now.
        let shown = playing(5_000_000, at);
        let now = Instant::now();
        assert!(shows_the_same(&shown, &playing(15_200_000, now)), "the same clock, read again");
        assert!(!shows_the_same(&shown, &playing(60_000_000, now)), "a seek");
        let mut paused = playing(15_000_000, now);
        paused.players[0].playing = false;
        assert!(!shows_the_same(&shown, &paused));
        let mut renamed = playing(15_000_000, now);
        renamed.players[0].title = "B".into();
        assert!(!shows_the_same(&shown, &renamed));
        assert!(!shows_the_same(&shown, &State::default()));
    }

    #[test]
    fn a_browser_skipping_a_track_keeps_the_card() {
        let t0 = Instant::now();
        let mut f = Follow::default();
        let chrome = "org.mpris.MediaPlayer2.chromium.instance7";
        let spotify = "org.mpris.MediaPlayer2.spotify";
        let s = f.settle(vec![player(chrome, "Playing", "Song A"), player(spotify, "Paused", "Other")], t0);
        assert_eq!(followed(&s), Some((chrome, "Song A")));

        // The skip: Stopped, no metadata, for ~520 ms; Spotify starts meanwhile.
        let t = t0 + Duration::from_millis(100);
        let s = f.settle(vec![player(chrome, "Stopped", ""), player(spotify, "Playing", "Other")], t);
        assert_eq!(s.players.len(), 2, "the stopped browser stays listed");
        assert_eq!(followed(&s), Some((chrome, "Song A")), "its last track, still followed");
        assert_eq!(s.current().unwrap().artist, "Song A artist");
        assert!(!s.current().unwrap().playing);
        assert_eq!(f.deadline(), Some(t + STOPPED_GRACE));

        let s = f.settle(vec![player(chrome, "Stopped", ""), player(spotify, "Playing", "Other")], t + Duration::from_millis(300));
        assert_eq!(followed(&s), Some((chrome, "Song A")));
        assert_eq!(f.deadline(), Some(t + STOPPED_GRACE), "the grace runs from the stop");

        let s = f.settle(vec![player(chrome, "Playing", "Song B"), player(spotify, "Playing", "Other")], t + Duration::from_millis(520));
        assert_eq!(followed(&s), Some((chrome, "Song B")));
        assert_eq!(f.deadline(), None, "resumed: no longer lingering");
    }

    #[test]
    fn a_stopped_player_goes_when_its_grace_ends() {
        let t0 = Instant::now();
        let mut f = Follow::default();
        let mpv = "org.mpris.MediaPlayer2.mpv";
        let vlc = "org.mpris.MediaPlayer2.vlc";
        f.settle(vec![player(mpv, "Playing", "Film"), player(vlc, "Paused", "Clip")], t0);
        let s = f.settle(vec![player(mpv, "Stopped", ""), player(vlc, "Paused", "Clip")], t0 + Duration::from_secs(1));
        assert_eq!(followed(&s), Some((mpv, "Film")));

        let end = f.deadline().expect("a wake at the end of the grace");
        assert_eq!(end, t0 + Duration::from_secs(1) + STOPPED_GRACE);
        let s = f.settle(vec![player(mpv, "Stopped", ""), player(vlc, "Paused", "Clip")], end);
        assert_eq!(s.players.len(), 1, "the dead entry left");
        assert_eq!(followed(&s), Some((vlc, "Clip")));
        assert_eq!(f.deadline(), None);

        // A player that was never listed while stopped does not linger.
        let s = f.settle(vec![player(mpv, "Stopped", ""), player(vlc, "Stopped", "")], end + Duration::from_secs(1));
        assert_eq!(s.players.len(), 1, "vlc was listed, mpv was not");
        let s = f.settle(vec![], end + Duration::from_secs(2));
        assert_eq!(s.active, None);
        assert!(s.players.is_empty());
    }

    #[test]
    fn the_wheel_choice_holds_until_it_goes() {
        let t0 = Instant::now();
        let mut f = Follow::default();
        let a = "org.mpris.MediaPlayer2.a";
        let b = "org.mpris.MediaPlayer2.b";
        f.settle(vec![player(a, "Playing", "A"), player(b, "Paused", "B")], t0);
        f.followed = Some(b.into());
        f.manual = true;
        let s = f.settle(vec![player(a, "Playing", "A"), player(b, "Paused", "B")], t0);
        assert_eq!(followed(&s), Some((b, "B")), "a player playing elsewhere does not steal it");
        let s = f.settle(vec![player(a, "Playing", "A")], t0);
        assert_eq!(followed(&s), Some((a, "A")));
        assert!(!f.manual);
    }
}
