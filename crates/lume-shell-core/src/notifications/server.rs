//! The D-Bus side: `org.freedesktop.Notifications` on the session bus (or a
//! private one), feeding the model and running its effects.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use serde::Serialize;
use tokio::sync::{mpsc, watch};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};

use crate::hypr::publish;

use super::model::{CLOSED, Effect, Model};
use super::{Command, Hint, Image, Notification, State, Urgency, activate, apps, in_use};

const PATH: &str = "/org/freedesktop/Notifications";

/// Capabilities advertised to senders. Chromium requires `body` and `actions`
/// to use D-Bus notifications at all, `x-kde-origin-name` makes it attach the
/// site's host as a hint, and `inline-reply` enables direct quick replies from
/// the Dynamic Island banner.
const CAPABILITIES: &[&str] = &["body", "body-markup", "actions", "inline-reply", "icon-static", "x-kde-origin-name"];

#[derive(Debug, Clone)]
pub struct Options {
    /// The bus name to own. The real one belongs to the QML shell until the
    /// switch: tests use another.
    pub bus_name: String,
    /// The mirror the Settings app reads ({dnd, apps}); None writes none.
    pub mirror: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Options {
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
        Options {
            bus_name: "org.freedesktop.Notifications".into(),
            mirror: Some(PathBuf::from(format!("{runtime}/lumeos-notif-state.json"))),
        }
    }
}

pub struct Handle {
    /// The service's state. The server runs while a receiver of it (this one
    /// or a [`Handle::watch`] clone) is alive; the last one dropped stops it
    /// and lets go of its bus name.
    pub state: watch::Receiver<State>,
    pub commands: mpsc::UnboundedSender<Command>,
    /// Screenshot notifications clicked by the user: path to open.
    pub shot_open: mpsc::UnboundedReceiver<String>,
    /// Hands out more receivers without keeping the server alive itself.
    pub out: watch::Sender<State>,
}

/// Starts the notification server on the caller's tokio runtime. It stops
/// when every receiver of `Handle::state` is gone: its tasks end, the bus
/// name is released (the QML shell, queued, takes it back).
pub fn start(opts: Options) -> Handle {
    // Inside: the model's publications (the mirror reads them). Outside: a
    // copy for the frontends, whose receivers alone keep the server alive.
    let (tx, mut inner) = watch::channel(State::default());
    let (out, state) = watch::channel(State::default());
    let (commands, cmd_rx) = mpsc::unbounded_channel();
    let (shot, shot_open) = mpsc::unbounded_channel();
    let (own, own_rx) = mpsc::unbounded_channel();
    let outs = Outs { shot, own };

    let model = Arc::new(Mutex::new(Model::new()));
    let active_conn: Arc<Mutex<Option<zbus::Connection>>> = Arc::new(Mutex::new(None));

    let mut tasks = Vec::new();
    if let Some(path) = opts.mirror.clone() {
        let mirror_rx = tx.subscribe();
        tasks.push(tokio::spawn(mirror_loop(path, mirror_rx)));
    }
    {
        let model = model.clone();
        let tx = tx.clone();
        let outs = outs.clone();
        let active_conn = active_conn.clone();
        tasks.push(tokio::spawn(command_loop(cmd_rx, model, tx, outs, active_conn)));
    }
    tasks.push(tokio::spawn(in_use_loop(model.clone(), tx.clone(), outs.clone(), own_rx, active_conn.clone())));
    let bus_name = opts.bus_name.clone();
    tasks.push(tokio::spawn(dbus_loop(opts.bus_name, model, tx, outs, active_conn.clone())));

    // The bridge: copies the state out and, once nobody reads it, stops
    // everything and gives the name back at once (not when the bus notices
    // the socket closing).
    let bridge = out.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = bridge.closed() => break,
                res = inner.changed() => {
                    if res.is_err() {
                        break;
                    }
                    bridge.send_replace(inner.borrow_and_update().clone());
                }
            }
        }
        super::stopped(&bridge);
        for t in &tasks {
            t.abort();
        }
        let conn = active_conn.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(conn) = conn {
            if let Err(err) = conn.release_name(bus_name.as_str()).await {
                log::warn!("notifications release {bus_name}: {err}");
            }
            let _ = conn.object_server().remove::<NotificationServer, _>(PATH).await;
        }
        log::info!("notifications: server stopped, {bus_name} released");
    });

    Handle { state, commands, shot_open, out }
}

/// Where the effects go that are not the bus's.
#[derive(Clone)]
struct Outs {
    shot: mpsc::UnboundedSender<String>,
    own: mpsc::UnboundedSender<in_use::Own>,
}

// ===== D-Bus interface =====

struct NotificationServer {
    model: Arc<Mutex<Model>>,
    index: Arc<apps::Index>,
    tx: watch::Sender<State>,
    outs: Outs,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationServer {
    fn get_capabilities(&self) -> Vec<&'static str> {
        CAPABILITIES.to_vec()
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("lumeos", "lume", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let mut n = build_notification(app_name, app_icon, summary, body, actions, &hints);
        n.expire_timeout = expire_timeout;
        n.app = self.index.info(&n);
        let muted = muted_apps();
        let screen = focused_monitor().await;
        let now = now_ms();
        let (id, fx) = {
            let mut m = self.model.lock().unwrap_or_else(|e| e.into_inner());
            m.notify(n, replaces_id, now, &muted, &screen)
        };
        run_effects(Some(conn), &self.outs, fx).await;
        publish_current(&self.model, &self.tx);
        id
    }

    async fn close_notification(&self, #[zbus(connection)] conn: &zbus::Connection, id: u32) {
        let fx = {
            let mut m = self.model.lock().unwrap_or_else(|e| e.into_inner());
            m.close(id, CLOSED)
        };
        run_effects(Some(conn), &self.outs, fx).await;
        publish_current(&self.model, &self.tx);
    }

    #[zbus(signal)]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(emitter: &SignalEmitter<'_>, id: u32, action_key: &str) -> zbus::Result<()>;
}

// ===== tasks =====

async fn dbus_loop(
    bus_name: String,
    model: Arc<Mutex<Model>>,
    tx: watch::Sender<State>,
    outs: Outs,
    active_conn: Arc<Mutex<Option<zbus::Connection>>>,
) {
    let index = Arc::new(tokio::task::spawn_blocking(apps::Index::load).await.unwrap_or_default());

    loop {
        let conn = match zbus::Connection::session().await {
            Ok(c) => c,
            Err(err) => {
                log::warn!("notifications session bus: {err}");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };

        let iface = NotificationServer {
            model: model.clone(),
            index: index.clone(),
            tx: tx.clone(),
            outs: outs.clone(),
        };
        // Serve the object BEFORE requesting the bus name so calls arriving
        // the moment ownership transfers never hit an empty object server.
        if let Err(err) = conn.object_server().at(PATH, iface).await {
            log::warn!("notifications serve {PATH}: {err}");
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }

        let dbus = match zbus::fdo::DBusProxy::new(&conn).await {
            Ok(p) => p,
            Err(err) => {
                log::warn!("notifications DBusProxy: {err}");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        // Subscribe before RequestName so an immediate NameAcquired cannot be missed.
        let (mut acquired, mut lost) = match (dbus.receive_name_acquired().await, dbus.receive_name_lost().await) {
            (Ok(a), Ok(l)) => (a, l),
            (Err(err), _) | (_, Err(err)) => {
                log::warn!("notifications name streams: {err}");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };

        *active_conn.lock().unwrap_or_else(|e| e.into_inner()) = Some(conn.clone());

        // Queue without DoNotQueue and without ReplaceExisting: wait quietly
        // until the current owner (e.g. Quickshell) lets go.
        let flags = std::iter::empty::<zbus::fdo::RequestNameFlags>().collect();
        match conn.request_name_with_flags(bus_name.as_str(), flags).await {
            Ok(reply) => {
                let owned = matches!(
                    reply,
                    zbus::fdo::RequestNameReply::PrimaryOwner | zbus::fdo::RequestNameReply::AlreadyOwner
                );
                set_owner(&model, &tx, owned);
            }
            Err(err) => {
                log::warn!("notifications request_name {bus_name}: {err}");
                *active_conn.lock().unwrap_or_else(|e| e.into_inner()) = None;
                set_owner(&model, &tx, false);
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        }

        loop {
            tokio::select! {
                msg = acquired.next() => match msg {
                    Some(sig) => {
                        if let Ok(args) = sig.args() && args.name.as_str() == bus_name {
                            set_owner(&model, &tx, true);
                        }
                    }
                    None => break,
                },
                msg = lost.next() => match msg {
                    Some(sig) => {
                        if let Ok(args) = sig.args() && args.name.as_str() == bus_name {
                            set_owner(&model, &tx, false);
                        }
                    }
                    None => break,
                },
            }
        }

        *active_conn.lock().unwrap_or_else(|e| e.into_inner()) = None;
        set_owner(&model, &tx, false);
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn command_loop(
    mut rx: mpsc::UnboundedReceiver<Command>,
    model: Arc<Mutex<Model>>,
    tx: watch::Sender<State>,
    outs: Outs,
    active_conn: Arc<Mutex<Option<zbus::Connection>>>,
) {
    while let Some(cmd) = rx.recv().await {
        let now = now_ms();
        let fx = {
            let mut m = model.lock().unwrap_or_else(|e| e.into_inner());
            m.command(cmd, now)
        };
        let conn = active_conn.lock().unwrap_or_else(|e| e.into_inner()).clone();
        run_effects(conn.as_ref(), &outs, fx).await;
        publish_current(&model, &tx);
    }
}

/// Keeps what is in use in the list (`in_use.rs`), and turns it off.
async fn in_use_loop(
    model: Arc<Mutex<Model>>,
    tx: watch::Sender<State>,
    outs: Outs,
    mut asked: mpsc::UnboundedReceiver<in_use::Own>,
    active_conn: Arc<Mutex<Option<zbus::Connection>>>,
) {
    let run = in_use::runtime_dir();
    let (touch, mut touched) = mpsc::unbounded_channel::<()>();
    for dir in in_use::folders(&run) {
        // It ends with `touched`, when this does.
        tokio::spawn(crate::file_watch::watch_dir_to_channel("in use", dir, touch.clone(), || ()));
    }
    let (told, mut heard) = mpsc::unbounded_channel();
    let mut watch = in_use::Watch::default();
    let (fails, mut failed) = mpsc::unbounded_channel();
    let mut say = Vec::new();
    let mut last = Vec::new();
    loop {
        let in_use::Found { seen, paused, over } = in_use::read(&run);
        // Before `see`: what is so when the bar starts is no news.
        say.extend(watch.see_paused(paused, &over));
        let ended = watch.see(&seen, std::time::Instant::now());
        say.extend(ended.iter().filter_map(in_use::Ended::notification));
        let shown = watch.shown();
        if shown != last || !say.is_empty() {
            let (muted, screen, now) = (muted_apps(), focused_monitor().await, now_ms());
            let fx = {
                let mut m = model.lock().unwrap_or_else(|e| e.into_inner());
                let mut fx = m.set_in_use(&shown, now, &muted, &screen);
                for n in say.drain(..) {
                    fx.extend(m.notify(n, 0, now, &muted, &screen).1);
                }
                fx
            };
            let conn = active_conn.lock().unwrap_or_else(|e| e.into_inner()).clone();
            run_effects(conn.as_ref(), &outs, fx).await;
            publish_current(&model, &tx);
            last = shown;
        }
        let next = watch.next(std::time::Instant::now());
        let later = async {
            match next {
                Some(at) => tokio::time::sleep_until(at.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            got = touched.recv() => {
                if got.is_none() {
                    return;
                }
                // A file written whole is a few of these.
                while touched.try_recv().is_ok() {}
            }
            own = asked.recv() => match own {
                Some(in_use::Own::InUse(kind)) => {
                    if let Some(devices) = watch.end(kind, std::time::Instant::now()) {
                        let run = run.clone();
                        let told = told.clone();
                        tokio::task::spawn_blocking(move || told.send((kind, in_use::turn_off(&run, kind, &devices))));
                    }
                }
                Some(own) => {
                    let fails = fails.clone();
                    tokio::task::spawn_blocking(move || in_use::turn_on(own).map(|n| fails.send(n)));
                }
                None => return,
            },
            Some((kind, well)) = heard.recv() => watch.done(kind, well, std::time::Instant::now()),
            Some(n) = failed.recv() => say.push(n),
            () = later => {}
        }
    }
}

async fn emit_replied(conn: &zbus::Connection, id: u32, text: &str) {
    if let Err(err) = conn
        .emit_signal(
            Option::<&str>::None,
            PATH,
            "org.freedesktop.Notifications",
            "NotificationReplied",
            &(id, text),
        )
        .await
    {
        log::warn!("notifications NotificationReplied({id}): {err}");
    }
}

async fn run_effects(
    conn: Option<&zbus::Connection>,
    outs: &Outs,
    fx: Vec<Effect>,
) {
    if fx.is_empty() {
        return;
    }
    let emitter = conn.and_then(|c| {
        SignalEmitter::new(c, PATH)
            .map_err(|err| log::warn!("notifications signal emitter: {err}"))
            .ok()
    });
    for effect in fx {
        match effect {
            Effect::Closed { id, reason } => {
                if let Some(em) = &emitter
                    && let Err(err) = NotificationServer::notification_closed(em, id, reason).await
                {
                    log::warn!("notifications NotificationClosed({id}, {reason}): {err}");
                }
            }
            Effect::ActionInvoked { id, action } => {
                if let Some(em) = &emitter
                    && let Err(err) = NotificationServer::action_invoked(em, id, &action).await
                {
                    log::warn!("notifications ActionInvoked({id}, {action}): {err}");
                }
            }
            Effect::NotificationReplied { id, text } => {
                if let Some(c) = conn {
                    emit_replied(c, id, &text).await;
                }
            }
            Effect::Focus(target) => {
                // Delay a beat so the app switches its tab/view first.
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    activate::focus(target).await;
                });
            }
            Effect::Own(own) => {
                let _ = outs.own.send(own);
            }
            Effect::ShotOpen(path) => {
                let _ = outs.shot.send(path);
            }
        }
    }
}

fn publish_current(model: &Mutex<Model>, tx: &watch::Sender<State>) {
    let m = model.lock().unwrap_or_else(|e| e.into_inner());
    publish(tx, m.state());
}

fn set_owner(model: &Mutex<Model>, tx: &watch::Sender<State>, owner: bool) {
    let mut m = model.lock().unwrap_or_else(|e| e.into_inner());
    m.set_owner(owner);
    publish(tx, m.state());
}

// ===== settings mirror =====

#[derive(Serialize)]
struct Mirror {
    dnd: bool,
    apps: Vec<MirrorApp>,
}

#[derive(Serialize)]
struct MirrorApp {
    key: String,
    name: String,
    icon: String,
}

fn mirror_text(state: &State) -> String {
    let mirror = Mirror {
        dnd: state.dnd,
        apps: state
            .groups()
            .into_iter()
            // The shell's own are no app to be muted.
            .filter(|g| g.members.iter().any(|n| n.own.is_none()))
            .map(|g| MirrorApp { key: g.key, name: g.name, icon: g.icon })
            .collect(),
    };
    let mut s = serde_json::to_string(&mirror).unwrap_or_default();
    s.push('\n');
    s
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn write_mirror(path: &Path, text: &str) {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        log::warn!("notifications mirror mkdir {}: {err}", parent.display());
        return;
    }
    let tmp = tmp_path(path);
    if let Err(err) = std::fs::write(&tmp, text) {
        log::warn!("notifications mirror write {}: {err}", tmp.display());
        return;
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        log::warn!("notifications mirror rename {}: {err}", path.display());
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Writes `{dnd, apps}` atomically once at start and on every change,
/// debounced over 300 ms, with no timer running at rest.
async fn mirror_loop(path: PathBuf, mut rx: watch::Receiver<State>) {
    let mut last: Option<String> = None;
    let mut pending = mirror_text(&rx.borrow_and_update());

    loop {
        let mut deadline = Box::pin(tokio::time::sleep(Duration::from_millis(300)));
        loop {
            tokio::select! {
                _ = &mut deadline => {
                    if last.as_deref() != Some(pending.as_str()) {
                        write_mirror(&path, &pending);
                        last = Some(pending.clone());
                    }
                    break;
                }
                res = rx.changed() => {
                    if res.is_err() {
                        if last.as_deref() != Some(pending.as_str()) {
                            write_mirror(&path, &pending);
                        }
                        return;
                    }
                    let next = mirror_text(&rx.borrow_and_update());
                    if next != pending {
                        pending = next;
                        deadline.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(300));
                    }
                }
            }
        }

        loop {
            if rx.changed().await.is_err() {
                return;
            }
            let next = mirror_text(&rx.borrow_and_update());
            if last.as_deref() != Some(next.as_str()) {
                pending = next;
                break;
            }
        }
    }
}

// ===== Notify parsing =====

fn build_notification(
    app_name: String,
    app_icon: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    raw_hints: &HashMap<String, OwnedValue>,
) -> Notification {
    let mut pairs = Vec::with_capacity(actions.len() / 2);
    let mut it = actions.into_iter();
    while let (Some(k), Some(v)) = (it.next(), it.next()) {
        pairs.push((k, v));
    }

    let hints: BTreeMap<String, Hint> = raw_hints.iter().map(|(k, v)| (k.clone(), hint_from_value(v))).collect();

    let urgency = match hints.get("urgency") {
        Some(Hint::Int(n)) => u8::try_from(*n).map(Urgency::from_byte).unwrap_or(Urgency::Normal),
        _ => Urgency::Normal,
    };

    let desktop_entry = match hints.get("desktop-entry") {
        Some(Hint::Str(s)) => strip_desktop(s),
        _ => String::new(),
    };

    let transient = hint_flag(&hints, "transient");
    let resident = hint_flag(&hints, "resident");
    let image = parse_image(raw_hints);

    Notification {
        app_name,
        app_icon,
        summary,
        body,
        desktop_entry,
        actions: pairs,
        hints,
        urgency,
        transient,
        resident,
        image,
        ..Notification::default()
    }
}

fn unwrap_value<'a>(mut v: &'a Value<'a>) -> &'a Value<'a> {
    while let Value::Value(inner) = v {
        v = inner;
    }
    v
}

fn hint_from_value(v: &Value<'_>) -> Hint {
    match unwrap_value(v) {
        Value::Str(s) => Hint::Str(s.to_string()),
        Value::Bool(b) => Hint::Bool(*b),
        Value::U8(n) => Hint::Int(*n as i64),
        Value::I16(n) => Hint::Int(*n as i64),
        Value::U16(n) => Hint::Int(*n as i64),
        Value::I32(n) => Hint::Int(*n as i64),
        Value::U32(n) => Hint::Int(*n as i64),
        Value::I64(n) => Hint::Int(*n),
        Value::U64(n) => Hint::Int(i64::try_from(*n).unwrap_or(i64::MAX)),
        _ => Hint::Other,
    }
}

fn hint_flag(hints: &BTreeMap<String, Hint>, key: &str) -> bool {
    match hints.get(key) {
        Some(Hint::Bool(b)) => *b,
        Some(Hint::Int(n)) => *n != 0,
        _ => false,
    }
}

fn strip_desktop(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 8 && b[b.len() - 8..].eq_ignore_ascii_case(b".desktop") {
        s[..s.len() - 8].to_string()
    } else {
        s.to_string()
    }
}

fn parse_image(raw: &HashMap<String, OwnedValue>) -> Image {
    raw.get("image-data")
        .and_then(|v| parse_pixels(v))
        .or_else(|| raw.get("image_data").and_then(|v| parse_pixels(v)))
        .or_else(|| raw.get("image-path").and_then(|v| parse_image_path(v)))
        .or_else(|| raw.get("image_path").and_then(|v| parse_image_path(v)))
        .or_else(|| raw.get("icon_data").and_then(|v| parse_pixels(v)))
        .unwrap_or(Image::None)
}

fn parse_pixels(v: &Value<'_>) -> Option<Image> {
    let Value::Structure(s) = unwrap_value(v) else { return None };
    let [w, h, stride, has_alpha, bits, channels, data] = s.fields() else { return None };
    let (Value::I32(w), Value::I32(h), Value::I32(stride)) = (unwrap_value(w), unwrap_value(h), unwrap_value(stride))
    else {
        return None;
    };
    let Value::Bool(has_alpha) = unwrap_value(has_alpha) else { return None };
    let (Value::I32(bits), Value::I32(channels)) = (unwrap_value(bits), unwrap_value(channels)) else { return None };
    let Value::Array(arr) = unwrap_value(data) else { return None };
    let mut bytes = Vec::with_capacity(arr.len());
    for elem in arr.inner() {
        let Value::U8(b) = unwrap_value(elem) else { return None };
        bytes.push(*b);
    }
    pixels_to_rgba(*w, *h, *stride, *has_alpha, *bits, *channels, &bytes)
}

/// Notification avatars render in a 34×34 square (`ICON_SIZE`) with
/// `ContentFit::Cover` and are only shown when `min(width, height) >= 34`.
/// Capping the centered square to 128 px preserves the exact visible crop and
/// visibility rule for any aspect ratio (with >2× HiDPI headroom) while
/// bounding stored RGBA memory to <= 64 KiB per notification.
const MAX_PIXEL_SIDE: u32 = 128;

/// Returns `(crop_x, crop_y, crop_w, crop_h, dst_w, dst_h)` for an image of
/// size `(w, h)`. Images already within `max_side × max_side` stay untouched;
/// larger ones are center-cropped to `min(w, h) × min(w, h)` (matching
/// `ContentFit::Cover` on a square avatar) and scaled only when `min(w, h)`
/// exceeds `max_side`, so the shorter side never drops below `min(w, h).min(max_side)`.
fn fitted_pixel_region(w: u32, h: u32, max_side: u32) -> (usize, usize, usize, usize, u32, u32) {
    if w <= max_side && h <= max_side {
        return (0, 0, w as usize, h as usize, w, h);
    }
    let side = w.min(h);
    let crop_x = ((w - side) / 2) as usize;
    let crop_y = ((h - side) / 2) as usize;
    let dst = side.min(max_side);
    (crop_x, crop_y, side as usize, side as usize, dst, dst)
}

fn copy_pixel_region(
    data: &[u8],
    stride: usize,
    ch: usize,
    has_alpha: bool,
    crop_x: usize,
    crop_y: usize,
    crop_w: usize,
    crop_h: usize,
) -> Vec<u8> {
    let row_bytes = crop_w * ch;
    let x_off = crop_x * ch;
    let mut rgba = Vec::with_capacity(crop_w * crop_h * 4);
    for y in 0..crop_h {
        let start = (crop_y + y) * stride + x_off;
        let row = &data[start..start + row_bytes];
        match (ch, has_alpha) {
            (4, true) => rgba.extend_from_slice(row),
            (4, false) => {
                for px in row.chunks_exact(4) {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            (3, false) => {
                for px in row.chunks_exact(3) {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            _ => unreachable!(),
        }
    }
    rgba
}

fn reduce_pixel_row(row: &[u8], ch: usize, has_alpha: bool, src_w: u64, dst_w: u64, out: &mut [[u64; 4]]) {
    for (dx, slot) in out.iter_mut().enumerate() {
        let x0 = (dx as u64) * src_w;
        let x1 = x0 + src_w;
        let sx0 = (x0 / dst_w) as usize;
        let sx1 = ((x1 - 1) / dst_w) as usize;
        let mut acc = [0u64; 4];
        for sx in sx0..=sx1 {
            let wx = if sx0 == sx1 {
                src_w
            } else if sx == sx0 {
                (sx0 as u64 + 1) * dst_w - x0
            } else if sx == sx1 {
                x1 - (sx1 as u64) * dst_w
            } else {
                dst_w
            };
            let off = sx * ch;
            let r = row[off] as u64;
            let g = row[off + 1] as u64;
            let b = row[off + 2] as u64;
            if has_alpha {
                let a = row[off + 3] as u64;
                let wa = a * wx;
                acc[0] += r * wa;
                acc[1] += g * wa;
                acc[2] += b * wa;
                acc[3] += wa;
            } else {
                acc[0] += r * wx;
                acc[1] += g * wx;
                acc[2] += b * wx;
            }
        }
        *slot = acc;
    }
}

#[allow(clippy::too_many_arguments)]
fn downscale_pixels_to_rgba(
    data: &[u8],
    crop_x: usize,
    crop_y: usize,
    crop_w: usize,
    crop_h: usize,
    stride: usize,
    ch: usize,
    has_alpha: bool,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let src_w = crop_w as u64;
    let src_h = crop_h as u64;
    let dw = dst_w as u64;
    let dh = dst_h as u64;
    let total = src_w * src_h;
    let half = total / 2;
    let x_off = crop_x * ch;
    let crop_row_bytes = crop_w * ch;

    let mut hrow = vec![[0u64; 4]; dst_w as usize];
    let mut vrow = vec![[0u64; 4]; dst_w as usize];
    let mut rgba = Vec::with_capacity(dst_w as usize * dst_h as usize * 4);

    for dy in 0..dst_h as usize {
        let y0 = (dy as u64) * src_h;
        let y1 = y0 + src_h;
        let sy0 = (y0 / dh) as usize;
        let sy1 = ((y1 - 1) / dh) as usize;
        vrow.fill([0u64; 4]);
        for sy in sy0..=sy1 {
            let wy = if sy0 == sy1 {
                src_h
            } else if sy == sy0 {
                (sy0 as u64 + 1) * dh - y0
            } else if sy == sy1 {
                y1 - (sy1 as u64) * dh
            } else {
                dh
            };
            let start = (crop_y + sy) * stride + x_off;
            let row = &data[start..start + crop_row_bytes];
            reduce_pixel_row(row, ch, has_alpha, src_w, dw, &mut hrow);
            for (v, h_px) in vrow.iter_mut().zip(hrow.iter()) {
                v[0] += h_px[0] * wy;
                v[1] += h_px[1] * wy;
                v[2] += h_px[2] * wy;
                v[3] += h_px[3] * wy;
            }
        }
        for v in &vrow {
            if has_alpha {
                let sum_a = v[3];
                let a = ((sum_a + half) / total).min(255) as u8;
                if sum_a == 0 || a == 0 {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    let r = ((v[0] + sum_a / 2) / sum_a).min(255) as u8;
                    let g = ((v[1] + sum_a / 2) / sum_a).min(255) as u8;
                    let b = ((v[2] + sum_a / 2) / sum_a).min(255) as u8;
                    rgba.extend_from_slice(&[r, g, b, a]);
                }
            } else {
                let r = ((v[0] + half) / total).min(255) as u8;
                let g = ((v[1] + half) / total).min(255) as u8;
                let b = ((v[2] + half) / total).min(255) as u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
    }
    rgba
}

fn pixels_to_rgba(
    width: i32,
    height: i32,
    rowstride: i32,
    has_alpha: bool,
    bits: i32,
    channels: i32,
    data: &[u8],
) -> Option<Image> {
    if width <= 0 || height <= 0 || rowstride <= 0 || bits != 8 {
        return None;
    }
    // Reject absurd dimensions before allocating.
    if width > 8192 || height > 8192 {
        return None;
    }
    if !matches!((channels, has_alpha), (3, false) | (4, true) | (4, false)) {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let stride = rowstride as usize;
    let ch = channels as usize;
    let row_bytes = w.checked_mul(ch)?;
    if stride < row_bytes {
        return None;
    }
    // GdkPixbuf allows the last row to omit trailing rowstride padding.
    let min_len = (h - 1).checked_mul(stride)?.checked_add(row_bytes)?;
    if data.len() < min_len {
        return None;
    }
    let (crop_x, crop_y, crop_w, crop_h, dst_w, dst_h) =
        fitted_pixel_region(width as u32, height as u32, MAX_PIXEL_SIDE);
    let rgba = if dst_w as usize == crop_w && dst_h as usize == crop_h {
        copy_pixel_region(data, stride, ch, has_alpha, crop_x, crop_y, crop_w, crop_h)
    } else {
        downscale_pixels_to_rgba(data, crop_x, crop_y, crop_w, crop_h, stride, ch, has_alpha, dst_w, dst_h)
    };
    Some(Image::Pixels { width: dst_w, height: dst_h, rgba: Arc::new(rgba) })
}

fn parse_image_path(v: &Value<'_>) -> Option<Image> {
    let Value::Str(s) = unwrap_value(v) else { return None };
    let s = s.as_str();
    if s.is_empty() {
        return None;
    }
    if s.len() >= 7 && s.as_bytes()[..7].eq_ignore_ascii_case(b"file://") {
        let rest = &s[7..];
        let rest = rest.strip_prefix("localhost").filter(|r| r.starts_with('/')).unwrap_or(rest);
        if rest.is_empty() {
            return None;
        }
        return Some(Image::File(percent_decode_path(rest)));
    }
    if s.starts_with('/') {
        return Some(Image::File(PathBuf::from(s)));
    }
    Some(Image::Icon(s.to_string()))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_path(s: &str) -> PathBuf {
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
    PathBuf::from(OsString::from_vec(out))
}

// ===== environment helpers =====

fn muted_apps() -> Vec<String> {
    crate::shell::settings()
        .and_then(|v| v.get("muted_apps")?.as_array().cloned())
        .map(|a| a.into_iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

async fn focused_monitor() -> String {
    let Ok(raw) = crate::hypr::request("j/monitors").await else { return String::new() };
    let Ok(list) = serde_json::from_str::<Vec<crate::hypr::Monitor>>(&raw) else { return String::new() };
    list.into_iter().find(|m| m.focused).map(|m| m.name).unwrap_or_default()
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::AppInfo;
    use zbus::zvariant::StructureBuilder;

    fn owned<T: Into<Value<'static>>>(v: T) -> OwnedValue {
        OwnedValue::try_from(v.into()).unwrap()
    }

    fn pixel_struct(w: i32, h: i32, stride: i32, alpha: bool, bits: i32, ch: i32, data: Vec<u8>) -> OwnedValue {
        let s = StructureBuilder::new()
            .add_field(w)
            .add_field(h)
            .add_field(stride)
            .add_field(alpha)
            .add_field(bits)
            .add_field(ch)
            .add_field(data)
            .build()
            .unwrap();
        OwnedValue::try_from(Value::Structure(s)).unwrap()
    }

    #[test]
    fn hints_and_flags_parse_all_integer_types() {
        let mut raw = HashMap::new();
        raw.insert("urgency".into(), owned(2i32));
        raw.insert("desktop-entry".into(), owned("org.gnome.Nautilus.DESKTOP"));
        raw.insert("transient".into(), owned(1u8));
        raw.insert("resident".into(), owned(true));
        raw.insert("u16".into(), owned(42u16));
        raw.insert("i64".into(), owned(-7i64));
        raw.insert("f64".into(), owned(3.5f64));

        let n = build_notification(
            "App".into(),
            "icon".into(),
            "Sum".into(),
            "Body".into(),
            vec!["default".into(), "Open".into(), "reply".into(), "Reply".into(), "dangling".into()],
            &raw,
        );
        assert_eq!(n.actions, vec![("default".into(), "Open".into()), ("reply".into(), "Reply".into())]);
        assert_eq!(n.urgency, Urgency::Critical);
        assert_eq!(n.desktop_entry, "org.gnome.Nautilus");
        assert!(n.transient);
        assert!(n.resident);
        assert_eq!(n.hints.get("u16"), Some(&Hint::Int(42)));
        assert_eq!(n.hints.get("i64"), Some(&Hint::Int(-7)));
        assert_eq!(n.hints.get("f64"), Some(&Hint::Other));
    }

    #[test]
    fn pixels_respect_rowstride_and_channels_and_reject_bad_data() {
        // 2x2 RGB with 8-byte rowstride (2 bytes padding on row 0; last row unpadded).
        let rgb = vec![
            1, 2, 3, 4, 5, 6, 99, 99, // row 0 + padding
            7, 8, 9, 10, 11, 12, // row 1 (no trailing padding)
        ];
        let img = pixels_to_rgba(2, 2, 8, false, 8, 3, &rgb);
        assert_eq!(
            img,
            Some(Image::Pixels {
                width: 2,
                height: 2,
                rgba: Arc::new(vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]),
            })
        );

        // 1x1 RGBA
        assert_eq!(
            pixels_to_rgba(1, 1, 4, true, 8, 4, &[10, 20, 30, 40]),
            Some(Image::Pixels { width: 1, height: 1, rgba: Arc::new(vec![10, 20, 30, 40]) })
        );

        // Bad inputs → None
        assert_eq!(pixels_to_rgba(0, 1, 4, true, 8, 4, &[0; 4]), None);
        assert_eq!(pixels_to_rgba(2, 2, 4, true, 8, 4, &[0; 16]), None); // stride < w * ch
        assert_eq!(pixels_to_rgba(1, 1, 4, true, 16, 4, &[0; 8]), None); // bits != 8
        assert_eq!(pixels_to_rgba(1, 1, 3, true, 8, 3, &[0; 3]), None); // alpha with 3 ch
        assert_eq!(pixels_to_rgba(1, 2, 4, true, 8, 4, &[0; 7]), None); // truncated
    }

    #[test]
    fn pixels_downscale_large_images_preserving_avatar_visibility_and_center_crop() {
        const AVATAR_MIN: u32 = 34;

        // Wide banner 1920x400 RGB (4-byte rowstride padding, last row unpadded):
        // margins are dark, centered 400x400 square is cyan -> must remain >= 34 px
        // (128x128) and keep the centered ContentFit::Cover crop.
        let (w, h, stride) = (1920usize, 400usize, 1920 * 3 + 4);
        let mut wide = vec![10u8; (h - 1) * stride + w * 3];
        let x0 = (w - h) / 2;
        for y in 0..h {
            let row = &mut wide[y * stride..y * stride + w * 3];
            for x in x0..x0 + h {
                let o = x * 3;
                row[o] = 20;
                row[o + 1] = 140;
                row[o + 2] = 220;
            }
        }
        let Some(Image::Pixels { width, height, rgba }) =
            pixels_to_rgba(w as i32, h as i32, stride as i32, false, 8, 3, &wide)
        else {
            panic!("expected cropped/downscaled wide banner");
        };
        assert_eq!((width, height), (128, 128));
        assert!(width.min(height) >= AVATAR_MIN);
        assert_eq!(rgba.len(), 128 * 128 * 4);
        assert_eq!(&rgba[0..4], &[20, 140, 220, 255]);
        assert_eq!(&rgba[rgba.len() - 4..], &[20, 140, 220, 255]);

        // Tall banner 400x1920 RGBA: margins dark, centered 400x400 orange -> 128x128.
        let (tw, th) = (400usize, 1920usize);
        let mut tall = vec![0u8; tw * th * 4];
        let y0 = (th - tw) / 2;
        for y in y0..y0 + tw {
            for x in 0..tw {
                let o = (y * tw + x) * 4;
                tall[o..o + 4].copy_from_slice(&[210, 80, 40, 255]);
            }
        }
        let Some(Image::Pixels { width, height, rgba }) =
            pixels_to_rgba(tw as i32, th as i32, (tw * 4) as i32, true, 8, 4, &tall)
        else {
            panic!("expected cropped/downscaled tall banner");
        };
        assert_eq!((width, height), (128, 128));
        assert!(width.min(height) >= AVATAR_MIN);
        assert_eq!(rgba.len(), 128 * 128 * 4);
        assert_eq!(&rgba[0..4], &[210, 80, 40, 255]);
        assert_eq!(&rgba[rgba.len() - 4..], &[210, 80, 40, 255]);

        // Wide banner whose shorter side is between 34 and 128 (1920x40): keeps 40x40
        // center crop (never shrinks below 34, never upscales, memory bounded).
        let (bw, bh) = (1920usize, 40usize);
        let mut mid = vec![0u8; bw * bh * 3];
        let bx0 = (bw - bh) / 2;
        for y in 0..bh {
            for x in bx0..bx0 + bh {
                let o = (y * bw + x) * 3;
                mid[o..o + 3].copy_from_slice(&[50, 200, 90]);
            }
        }
        let Some(Image::Pixels { width, height, rgba }) =
            pixels_to_rgba(bw as i32, bh as i32, (bw * 3) as i32, false, 8, 3, &mid)
        else {
            panic!("expected 40x40 center crop");
        };
        assert_eq!((width, height), (40, 40));
        assert!(width.min(height) >= AVATAR_MIN);
        assert_eq!(&rgba[0..4], &[50, 200, 90, 255]);
        assert_eq!(&rgba[rgba.len() - 4..], &[50, 200, 90, 255]);

        // Shorter side already < 34 stays < 34 so avatar() continues to skip it.
        let sub_wide = vec![99u8; 1920 * 24 * 4];
        let Some(Image::Pixels { width, height, rgba }) =
            pixels_to_rgba(1920, 24, 1920 * 4, true, 8, 4, &sub_wide)
        else {
            panic!("expected sub-threshold wide image");
        };
        assert_eq!((width, height), (24, 24));
        assert!(width.min(height) < AVATAR_MIN);
        assert_eq!(rgba.len(), 24 * 24 * 4);

        let sub_small = vec![99u8; 24 * 24 * 4];
        let Some(Image::Pixels { width, height, .. }) =
            pixels_to_rgba(24, 24, 24 * 4, true, 8, 4, &sub_small)
        else {
            panic!("expected unchanged sub-threshold small image");
        };
        assert_eq!((width, height), (24, 24));
        assert!(width.min(height) < AVATAR_MIN);

        // 256x512 RGBA with 1/4 opaque red and 3/4 transparent -> 128x128 without dark fringe.
        let (aw, ah) = (256usize, 512usize);
        let mut alpha = vec![0u8; aw * ah * 4];
        for y in (0..ah).step_by(2) {
            for x in (0..aw).step_by(2) {
                let o = (y * aw + x) * 4;
                alpha[o..o + 4].copy_from_slice(&[255, 0, 0, 255]);
            }
        }
        let Some(Image::Pixels { width, height, rgba }) =
            pixels_to_rgba(aw as i32, ah as i32, (aw * 4) as i32, true, 8, 4, &alpha)
        else {
            panic!("expected downscaled alpha pixels");
        };
        assert_eq!((width, height), (128, 128));
        assert_eq!(rgba.len(), 128 * 128 * 4);
        assert_eq!(&rgba[0..4], &[255, 0, 0, 64]);

        // Images already within 128x128 keep their exact dimensions.
        let small = vec![12u8; 128 * 96 * 4];
        let Some(Image::Pixels { width, height, .. }) =
            pixels_to_rgba(128, 96, 128 * 4, true, 8, 4, &small)
        else {
            panic!("expected unchanged small image");
        };
        assert_eq!((width, height), (128, 96));
    }

    #[test]
    fn image_precedence_and_paths() {
        let px = pixel_struct(1, 1, 4, true, 8, 4, vec![1, 2, 3, 4]);
        let mut raw = HashMap::new();
        raw.insert("icon_data".into(), pixel_struct(1, 1, 4, true, 8, 4, vec![9, 9, 9, 9]));
        raw.insert("image_path".into(), owned("dialog-information"));
        assert_eq!(parse_image(&raw), Image::Icon("dialog-information".into()));

        raw.insert("image-path".into(), owned("file:///tmp/my%20pic%20%C3%A9.png"));
        assert_eq!(parse_image(&raw), Image::File(PathBuf::from("/tmp/my pic é.png")));

        raw.insert("image-data".into(), px);
        assert_eq!(
            parse_image(&raw),
            Image::Pixels { width: 1, height: 1, rgba: Arc::new(vec![1, 2, 3, 4]) }
        );

        // file://localhost and absolute path
        assert_eq!(
            parse_image_path(&Value::from("file://localhost/var/tmp/a%20b.png")),
            Some(Image::File(PathBuf::from("/var/tmp/a b.png")))
        );
        assert_eq!(
            parse_image_path(&Value::from("/tmp/plain.png")),
            Some(Image::File(PathBuf::from("/tmp/plain.png")))
        );
    }

    #[test]
    fn mirror_json_matches_qml_key_order() {
        let mut state = State::default();
        assert_eq!(mirror_text(&state), "{\"dnd\":false,\"apps\":[]}\n");

        state.dnd = true;
        state.list.push(Arc::new(Notification {
            id: 1,
            app: AppInfo { key: "teams".into(), name: "Teams".into(), icon: "teams-icon".into(), ..AppInfo::default() },
            ..Notification::default()
        }));
        assert_eq!(
            mirror_text(&state),
            "{\"dnd\":true,\"apps\":[{\"key\":\"teams\",\"name\":\"Teams\",\"icon\":\"teams-icon\"}]}\n"
        );
        assert_eq!(tmp_path(Path::new("/run/user/1000/state.json")), PathBuf::from("/run/user/1000/state.json.tmp"));
    }
}
