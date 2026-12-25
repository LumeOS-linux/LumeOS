//! The notification daemon (`org.freedesktop.Notifications`) and the
//! shell's view of it: the history, the app each notification belongs to,
//! the history grouped by app and the toasts, one pill per app.
//!
//! The port of the QML shell's `services/Notifications.qml`. The pieces:
//! - [`apps`]: WHICH APP a notification came from (desktop entries, Chromium
//!   web apps by the site's host, PWAs, the TMPDIR tag) and the text helpers;
//! - [`model`]: the history and the toasts as plain data, no I/O, tested;
//! - [`in_use`]: Sidecar, Phone Mirroring and Universal Control, in the list
//!   for as long as they are on;
//! - `server`: the D-Bus side, which feeds the model and runs its effects;
//! - [`activate`]: a click takes you to the app's window.
//!
//! WHICH APP is not what the fields say: almost every notification here
//! comes from a Chromium web app (`--app=` launchers), all of them sent as
//! app_name "Google Chrome" with Chrome's temp logo. Advertising the
//! `x-kde-origin-name` capability makes Chromium send the site's host as a
//! hint; the host maps to the installed web app through its StartupWMClass.
//! That resolved key groups toasts and history and is what per-app muting
//! (`muted_apps` in the shell's settings) stores.

pub mod activate;
pub mod apps;
pub mod in_use;
pub mod model;
mod server;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch};

pub use server::{Handle, Options, start};

/// Settings key storing the user's preferred notification card width (logical px).
pub const CARD_WIDTH_KEY: &str = "notification_width";
/// Canonical default notification card width (logical px), shared 1:1 by
/// Quick Toasts, the Notification Center, and Island actionable banners.
pub const CARD_WIDTH_DEFAULT: f32 = 400.0;
/// Minimum configurable notification card width (logical px).
pub const CARD_WIDTH_MIN: f32 = 320.0;
/// Maximum configurable notification card width (logical px).
pub const CARD_WIDTH_MAX: f32 = 600.0;
/// Slider step for notification card width (logical px).
pub const CARD_WIDTH_STEP: f32 = 10.0;

/// Rounds and clamps a notification card width into the supported range.
pub fn clamp_card_width(width: f32) -> f32 {
    if !width.is_finite() {
        return CARD_WIDTH_DEFAULT;
    }
    width.round().clamp(CARD_WIDTH_MIN, CARD_WIDTH_MAX)
}

/// The shell's notification service, for the bar's `services!` list, which
/// subscribes to it only while settings.json `rust_owns` lists the
/// `notifications` piece (docs/pieces.md): the server on the real bus name,
/// queued until the QML shell lets go, with the Settings mirror. Dropping
/// the receiver (the piece handed back) stops it and releases the name.
/// `LUME_NOTIFICATIONS_BUS` runs it on another name instead, to preview
/// beside the QML server (`gdbus call --dest <name>`; notify-send does not
/// reach it), without the mirror.
pub fn spawn() -> watch::Receiver<State> {
    let opts = match std::env::var("LUME_NOTIFICATIONS_BUS") {
        Ok(name) if !name.is_empty() => Options { bus_name: name, mirror: None },
        _ => Options::default(),
    };
    let handle = start(opts);
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    *live = Some(Live { out: handle.out.clone(), commands: handle.commands.clone() });
    handle.state
}

/// The running service's ends for frontends; a sender keeps nothing alive.
struct Live {
    out: watch::Sender<State>,
    commands: mpsc::UnboundedSender<Command>,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

/// Another receiver of the service [`spawn`] started (None before it, or
/// once it stopped): a frontend that must act on changes, not only draw
/// them. Holding it keeps the server running: drop it with the piece.
pub fn watch() -> Option<watch::Receiver<State>> {
    let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    live.as_ref().map(|l| l.out.subscribe())
}

/// The server behind `out` stopped: frontends find none until the next start.
pub(crate) fn stopped(out: &watch::Sender<State>) {
    let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    if live.as_ref().is_some_and(|l| l.out.same_channel(out)) {
        *live = None;
    }
}

/// A frontend's request to the service started by [`spawn`] (nothing when it
/// does not run).
pub fn send(cmd: Command) {
    if let Some(live) = LIVE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = live.commands.send(cmd);
    }
}

/// A notification's id in the history. The server's ids are positive (u32);
/// a FROZEN copy (what the history keeps of a notification the app closed
/// or replaced) has a negative one, never handed out by the server.
pub type Id = i64;

/// A hint's value, as far as the shell reads it.
#[derive(Debug, Clone, PartialEq)]
pub enum Hint {
    Str(String),
    Bool(bool),
    Int(i64),
    /// Anything else (byte arrays, structs): present, not read.
    Other,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

impl Urgency {
    pub fn from_byte(b: u8) -> Urgency {
        match b {
            0 => Urgency::Low,
            2 => Urgency::Critical,
            _ => Urgency::Normal,
        }
    }
}

/// The sender's picture (an avatar, a site's image, a screenshot): the
/// `image-data` / `image-path` hints, else the legacy `icon_data`.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Image {
    #[default]
    None,
    /// An image file (an `image-path` that is a path or a file:// URL).
    File(PathBuf),
    /// An `image-path` that is a themed icon name (libnotify's `-i name`).
    Icon(String),
    /// RGBA, straight alpha.
    Pixels { width: u32, height: u32, rgba: Arc<Vec<u8>> },
}

/// The app a notification belongs to, resolved once on arrival
/// (`apps::Index::info`, the QML's `info(n)`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppInfo {
    /// Groups the toasts and the history; what `muted_apps` stores.
    pub key: String,
    pub name: String,
    /// An `Icon=` value: a theme icon name or an absolute path.
    pub icon: String,
    /// The site's host, for a browser notification; empty otherwise.
    pub host: String,
    /// The desktop entry, when one was found (focus and launch read it).
    pub entry: Option<Arc<apps::Entry>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Notification {
    pub id: Id,
    pub app_name: String,
    /// As sent (a theme name, a path or a file:// URL).
    pub app_icon: String,
    pub summary: String,
    /// As sent: may carry markup and, from a browser that ignored the
    /// origin hint, the host as its first line. Pills read `apps::plain_body`.
    pub body: String,
    /// The `desktop-entry` hint, without ".desktop".
    pub desktop_entry: String,
    /// (identifier, label) pairs, in the order sent.
    pub actions: Vec<(String, String)>,
    pub hints: BTreeMap<String, Hint>,
    pub urgency: Urgency,
    /// Toast only: never enters the history.
    pub transient: bool,
    /// Survives its action being invoked (otherwise invoking closes it).
    pub resident: bool,
    pub image: Image,
    /// How long its toast stays, ms, as the app asked: 0 = until somebody
    /// closes it, less than 0 = as long as the shell likes (`Popup::life`).
    pub expire_timeout: i32,
    /// Arrival, ms since the Unix epoch; a replace with new text gets a new one.
    pub received_at: i64,
    /// A frozen copy: the app closed it (or replaced its text). No actions
    /// reach the app any more; clicking it still focuses the app's window.
    pub frozen: bool,
    /// The shell's own, not a program's: what it is of.
    pub own: Option<in_use::Own>,
    pub app: AppInfo,
}

impl Notification {
    pub fn hint_str(&self, k: &str) -> Option<&str> {
        match self.hints.get(k) {
            Some(Hint::Str(s)) => Some(s),
            _ => None,
        }
    }

    pub fn hint_bool(&self, k: &str) -> bool {
        matches!(self.hints.get(k), Some(Hint::Bool(true)))
    }

    /// The shell's screenshot results (common/Shot.qml): "image", "text",
    /// "error"; "" for everything else.
    pub fn shot_kind(&self) -> &str {
        if self.app_name == "Screenshot" { self.hint_str("x-lume-shot").unwrap_or("") } else { "" }
    }

    /// The file of an image screenshot result.
    pub fn shot_path(&self) -> &str {
        if self.shot_kind() == "image" { self.hint_str("image-path").unwrap_or("") } else { "" }
    }

    /// A screenshot saved to its folder (not the runtime copy).
    pub fn shot_saved(&self) -> bool {
        !self.shot_path().is_empty() && self.hint_bool("x-lume-shot-saved")
    }

    /// "#RRGGBB" of a colour picker result; None for everything else.
    pub fn color(&self) -> Option<String> {
        if self.app_name != "Color Picker" {
            return None;
        }
        let c = self.hint_str("x-lume-color")?;
        (c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|ch| ch.is_ascii_hexdigit()))
            .then(|| c.to_ascii_uppercase())
    }

    /// An entry the shell posted for itself (common/Notifs.qml).
    pub fn is_local(&self) -> bool {
        self.hint_str("x-lume-local").is_some_and(|s| !s.is_empty())
    }

    /// What it tells of is in use, and it stays until that is over: neither its
    /// × nor «Clear All» takes it.
    pub fn in_use(&self) -> Option<in_use::Kind> {
        match self.own {
            Some(in_use::Own::InUse(kind)) => Some(kind),
            _ => None,
        }
    }

    /// What decides a re-toast on replace: summary and body.
    pub fn text_key(&self) -> String {
        format!("{}\u{0}{}", self.summary, self.body)
    }

    /// True when the sender advertised the freedesktop/KDE `inline-reply` action.
    pub fn has_inline_reply(&self) -> bool {
        !self.frozen && self.actions.iter().any(|(k, _)| k == "inline-reply")
    }

    /// Optional custom placeholder/label for the `inline-reply` action.
    pub fn inline_reply_label(&self) -> Option<&str> {
        if self.frozen {
            return None;
        }
        self.hint_str("x-kde-reply-placeholder-text")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.actions
                    .iter()
                    .find(|(k, _)| k == "inline-reply")
                    .map(|(_, v)| v.as_str())
                    .filter(|s| !s.trim().is_empty())
            })
    }

    /// Browser boilerplate notification settings action (e.g. Chrome/Firefox's
    /// generic `"Settings"` / `"Configurações"` button), kept separate so it
    /// does not clutter `button_actions()`.
    pub fn settings_action(&self) -> Option<(&str, &str)> {
        if self.frozen {
            return None;
        }
        self.actions
            .iter()
            .find(|(k, label)| !label.trim().is_empty() && is_settings_noise(k, label))
            .map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Explicit interactive action buttons (excluding `default`, `inline-reply`,
    /// and generic browser boilerplate `"Settings"` / `"Configurações"` actions).
    pub fn button_actions(&self) -> Vec<(&str, &str)> {
        if self.frozen {
            return Vec::new();
        }
        self.actions
            .iter()
            .filter(|(k, label)| {
                !k.eq_ignore_ascii_case("default")
                    && k != "inline-reply"
                    && !label.trim().is_empty()
                    && !is_settings_noise(k, label)
            })
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }

    /// A question: it has buttons, and whoever sent it waits for one of them
    /// (it goes through Do Not Disturb, or never expires). Not a chat, which
    /// is answered when he likes.
    pub fn asks(&self) -> bool {
        self.own.is_none()
            && (self.expire_timeout == 0 || self.hint_bool("x-lume-pierce"))
            && !self.has_inline_reply()
            && !self.button_actions().is_empty()
    }

    /// A question he asked to be asked: in front of the other apps too. Not one
    /// that only never expires (a reminder, «restart to update»), which would
    /// keep what comes from the rest out of sight for hours.
    pub fn asks_first(&self) -> bool {
        self.asks() && self.hint_bool("x-lume-pierce")
    }

    /// True when this notification originates from a messaging/chat app (WhatsApp,
    /// Telegram, Slack, Teams, Discord, Signal).
    pub fn is_chat_app(&self) -> bool {
        let fields = [
            self.app.key.as_str(),
            self.app.name.as_str(),
            self.app.host.as_str(),
            self.app_name.as_str(),
            self.desktop_entry.as_str(),
        ];
        fields.iter().any(|raw| {
            let s = raw.to_ascii_lowercase();
            s.contains("whatsapp")
                || s.contains("telegram")
                || s.contains("slack")
                || s.contains("teams")
                || s.contains("discord")
                || s.contains("vesktop")
                || s.contains("signal")
        })
    }

    /// True when this notification should route through the Dynamic Island
    /// actionable banner (`TopCenter`) rather than the corner toast stack:
    /// strictly live notifications that offer an actual `inline-reply` input
    /// box. Regular app & web-app notifications (such as WhatsApp Web / Chrome
    /// notifications that only attach generic buttons like "Settings") stay in
    /// the standard top-right notification toast stack.
    pub fn is_island_actionable(&self) -> bool {
        if self.frozen || !self.shot_kind().is_empty() || self.color().is_some() {
            return false;
        }
        self.has_inline_reply()
    }
}

/// One toast pill: one app's notifications, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Popup {
    pub key: String,
    /// The monitor it shows on: the one focused when the app last notified.
    pub screen: String,
    /// The questions, then the rest, each newest first; at most 20.
    pub members: Vec<Arc<Notification>>,
    /// How many joined the pill (not capped).
    pub count: u32,
    /// When it last got one (ms): eviction picks the least recently active.
    pub touched: i64,
}

impl Popup {
    /// A question other than `id` is in it.
    pub fn asks_besides(&self, id: Id) -> bool {
        self.members.iter().any(|n| n.id != id && n.asks())
    }

    /// How long the pill stays: as long as the member that asked for most, so
    /// that what comes after a question does not take it away. `None` = until
    /// somebody closes it.
    pub fn life(&self, default: Duration) -> Option<Duration> {
        let mut life = Duration::ZERO;
        for n in &self.members {
            life = life.max(match n.expire_timeout {
                0 => return None,
                ms => u64::try_from(ms).map_or(default, Duration::from_millis),
            });
        }
        Some(if self.members.is_empty() { default } else { life })
    }
}

/// One history group: an app's notifications, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub key: String,
    pub name: String,
    pub icon: String,
    pub members: Vec<Arc<Notification>>,
}

/// Everything the frontends read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// The server holds its bus name (another daemon may own it).
    pub owner: bool,
    /// Do not disturb: no toasts (the history still fills). In memory only.
    pub dnd: bool,
    /// A screen freeze is up: screenshot results go to the history only.
    pub shot_toasts_held: bool,
    /// The history, newest first, at most 50.
    pub list: Vec<Arc<Notification>>,
    /// The toasts, newest app first, at most 3.
    pub popups: Vec<Popup>,
    /// Per popup key, the screens holding it open (hovered or expanded).
    pub holds: BTreeMap<String, BTreeSet<String>>,
}

impl State {
    /// The history grouped by app, ordered by each group's newest member.
    pub fn groups(&self) -> Vec<Group> {
        let mut out: Vec<Group> = Vec::new();
        for n in &self.list {
            match out.iter_mut().find(|g| g.key == n.app.key) {
                Some(g) => g.members.push(n.clone()),
                None => out.push(Group {
                    key: n.app.key.clone(),
                    name: n.app.name.clone(),
                    icon: n.app.icon.clone(),
                    members: vec![n.clone()],
                }),
            }
        }
        out
    }

    pub fn is_held(&self, key: &str) -> bool {
        self.holds.get(key).is_some_and(|s| !s.is_empty())
    }

    /// How many there are to be read or cleared: not what is in use.
    pub fn count(&self) -> usize {
        self.list.iter().filter(|n| n.in_use().is_none()).count()
    }

    /// What is in use now.
    pub fn in_use(&self) -> impl Iterator<Item = in_use::Kind> + '_ {
        self.list.iter().filter_map(|n| n.in_use())
    }
}

/// What the frontends ask of the service.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// The X of one notification: out of the history and its toast, and
    /// closed on the server.
    Dismiss(Id),
    /// The X of a history group.
    DismissGroup(String),
    ClearAll,
    /// A click: the "default" action, then the app's window is focused.
    Activate(Id),
    /// One of the notification's own buttons.
    InvokeAction(Id, String),
    /// Inline reply text (`NotificationReplied` D-Bus signal).
    Reply(Id, String),
    SetDnd(bool),
    /// A toast pill goes (its notifications stay in the history).
    DismissPopup(String),
    /// One notification leaves its pill only (the expanded pill's X).
    DropPopupMember(String, Id),
    /// A screen's toast is being read (hovered or expanded) or not.
    HoldPopup { key: String, screen: String, held: bool },
    /// A screen freeze starts or ends (Shot): screenshot toasts held back.
    HoldShotToasts(bool),
    /// The results that name this file (the runtime copy was overwritten).
    DismissShotsOf(String),
}

fn is_settings_noise(key: &str, label: &str) -> bool {
    let k = key.trim();
    let l = label.trim();
    k.eq_ignore_ascii_case("settings")
        || l.eq_ignore_ascii_case("settings")
        || l.to_lowercase() == "configurações"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_actions(actions: &[(&str, &str)]) -> Notification {
        Notification {
            id: 1,
            actions: actions.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect(),
            ..Notification::default()
        }
    }

    #[test]
    fn button_actions_filters_browser_settings_noise() {
        let chrome_wa = with_actions(&[("default", "Open"), ("settings", "Settings")]);
        assert!(chrome_wa.button_actions().is_empty());
        assert_eq!(chrome_wa.settings_action(), Some(("settings", "Settings")));

        let pt_br = with_actions(&[("default", "Abrir"), ("open-prefs", "Configurações")]);
        assert!(pt_br.button_actions().is_empty());
        assert_eq!(pt_br.settings_action(), Some(("open-prefs", "Configurações")));

        let mixed = with_actions(&[
            ("default", "Open"),
            ("join", "Join Call"),
            ("snooze", "Snooze 5m"),
            ("settings", "Settings"),
        ]);
        assert_eq!(mixed.button_actions(), vec![("join", "Join Call"), ("snooze", "Snooze 5m")]);
        assert_eq!(mixed.settings_action(), Some(("settings", "Settings")));

        let mut frozen = mixed.clone();
        frozen.frozen = true;
        assert!(frozen.button_actions().is_empty());
        assert!(frozen.settings_action().is_none());
    }

    #[test]
    fn clamp_card_width_enforces_bounds_and_handles_non_finite() {
        assert_eq!(clamp_card_width(400.0), CARD_WIDTH_DEFAULT);
        assert_eq!(clamp_card_width(120.0), CARD_WIDTH_MIN);
        assert_eq!(clamp_card_width(999.0), CARD_WIDTH_MAX);
        assert_eq!(clamp_card_width(452.6), 453.0);
        assert_eq!(clamp_card_width(f32::NAN), CARD_WIDTH_DEFAULT);
        assert_eq!(clamp_card_width(f32::INFINITY), CARD_WIDTH_DEFAULT);
    }
}
