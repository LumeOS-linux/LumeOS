//! The system tray (StatusNotifierItem): the items registered with the
//! session's watcher (today the QML shell's), their icons and titles, and
//! their activation.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedValue;

use crate::hypr::publish;

pub use crate::dbusmenu::{MenuEntry, find_quit, menu, menu_click, menu_label, quit_app};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MOUSELESS_ID: &str = "net.sonuscape.mouseless";

#[derive(Debug, Clone, PartialEq)]
pub enum Icon {
    None,
    File(PathBuf),
    /// RGBA, straight alpha.
    Pixels { width: u32, height: u32, rgba: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// The bus name and object path to call.
    pub service: String,
    pub path: String,
    /// The SNI id, lowercase, Electron's "_status_icon_N" suffix dropped
    /// (the QML tray's override key).
    pub key: String,
    pub title: String,
    pub icon: Icon,
    /// Monochrome glyph tinted with the bar's foreground color (TrayEntry.qml `monochrome`).
    pub monochrome: bool,
    /// "Passive" items hide.
    pub status: String,
    /// The item only opens a menu (no primary action).
    pub only_menu: bool,
    /// The item's dbusmenu object path ("/" or empty = none).
    pub menu: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// A watcher runs (without one, no app can show an item).
    pub watcher: bool,
    pub items: Vec<Item>,
    /// Mouseless (flatpak `net.sonuscape.mouseless`) icon path while running.
    pub mouseless: Option<PathBuf>,
}

fn key_of(id: &str) -> String {
    let id = id.to_lowercase();
    match id.rfind("_status_icon_") {
        Some(i) if id[i + 13..].chars().all(|c| c.is_ascii_digit()) => id[..i].to_string(),
        _ => id,
    }
}

const MAX_PIXMAP_DIM: usize = 1024;

fn expected_rgba_len(w: i32, h: i32) -> Option<usize> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let w = usize::try_from(w).ok()?;
    let h = usize::try_from(h).ok()?;
    if w > MAX_PIXMAP_DIM || h > MAX_PIXMAP_DIM {
        return None;
    }
    w.checked_mul(h)?.checked_mul(4)
}

fn decode_pixmap_list(list: Vec<(i32, i32, Vec<u8>)>, want: i32) -> Option<Icon> {
    let want = i64::from(want);
    let (w, h, argb, expected_len) = list
        .into_iter()
        .filter_map(|(w, h, d)| {
            let expected = expected_rgba_len(w, h)?;
            if d.len() < expected {
                return None;
            }
            Some((w, h, d, expected))
        })
        .min_by_key(|(w, _, _, _)| {
            let wi = i64::from(*w);
            if wi >= want { wi - want } else { (want - wi).saturating_mul(4) }
        })?;
    let mut rgba = Vec::with_capacity(expected_len);
    for px in argb[..expected_len].chunks_exact(4) {
        rgba.extend_from_slice(&[px[1], px[2], px[3], px[0]]);
    }
    Some(Icon::Pixels { width: w as u32, height: h as u32, rgba })
}

/// The pixmap closest to `want` px (ARGB32, network order) as RGBA.
fn pixmap(v: &OwnedValue, want: i32) -> Option<Icon> {
    let list = Vec::<(i32, i32, Vec<u8>)>::try_from(v.try_clone().ok()?).ok()?;
    decode_pixmap_list(list, want)
}

fn split(entry: &str) -> (String, String) {
    match entry.find('/') {
        Some(i) => (entry[..i].to_string(), entry[i..].to_string()),
        None => (entry.to_string(), "/StatusNotifierItem".to_string()),
    }
}

/// The title field (index 2) of SNI's `ToolTip` struct `(sa(iiay)ss)`.
fn tooltip_title(p: &crate::dbus::Props) -> &str {
    let Some(v) = p.get("ToolTip") else { return "" };
    match &**v {
        zbus::zvariant::Value::Structure(s) => match s.fields().get(2) {
            Some(zbus::zvariant::Value::Str(t)) => t.as_str(),
            _ => "",
        },
        _ => "",
    }
}

/// Matches TrayEntry.qml `monochrome`: icon name, title or tooltip title
/// contains "kdeconnect", "kde connect", "symbolic" or "steam".
fn is_monochrome(icon_name: &str, title: &str, tooltip: &str) -> bool {
    let ic = icon_name.to_lowercase();
    let txt = format!("{title} {tooltip}").to_lowercase();
    const NEEDLES: [&str; 4] = ["kdeconnect", "kde connect", "symbolic", "steam"];
    NEEDLES.iter().any(|n| ic.contains(n) || txt.contains(n))
}

/// Checks whether the Mouseless flatpak has a live instance by reading
/// `$XDG_RUNTIME_DIR/.flatpak/*/pid` and `info` directly (no process fork,
/// matching Mouseless.qml), on `FlatpakWatch`'s wake-ups. Returns
/// `Some(icon_path)` while running.
fn probe_mouseless() -> Option<PathBuf> {
    let entries = std::fs::read_dir(flatpak_dir()).ok()?;
    let needle = format!("name={MOUSELESS_ID}");
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(pid) = std::fs::read_to_string(path.join("pid")) else { continue };
        let pid = pid.trim();
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if !Path::new("/proc").join(pid).is_dir() {
            continue;
        }
        let Ok(info) = std::fs::read_to_string(path.join("info")) else { continue };
        if info.lines().any(|l| l.trim() == needle) {
            return Some(mouseless_icon());
        }
    }
    None
}

fn mouseless_icon() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    let candidates = [
        format!("{home}/.local/share/flatpak/exports/share/icons/hicolor/scalable/apps/{MOUSELESS_ID}.svg"),
        format!("/var/lib/flatpak/exports/share/icons/hicolor/scalable/apps/{MOUSELESS_ID}.svg"),
        format!("{home}/.local/share/flatpak/exports/share/icons/hicolor/256x256/apps/{MOUSELESS_ID}.png"),
        format!("/var/lib/flatpak/exports/share/icons/hicolor/128x128/apps/{MOUSELESS_ID}.png"),
        format!("/var/lib/flatpak/exports/share/icons/hicolor/256x256/apps/{MOUSELESS_ID}.png"),
        format!("{home}/.local/share/flatpak/exports/share/icons/hicolor/128x128/apps/{MOUSELESS_ID}.png"),
    ];
    candidates
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .or_else(|| crate::icons::lookup(MOUSELESS_ID))
        .unwrap_or_default()
}

async fn read_item(conn: &zbus::Connection, entry: &str) -> Option<Item> {
    let (service, path) = split(entry);
    let p = crate::dbus::props(conn, &service, &path, ITEM).await;
    if p.is_empty() {
        return None;
    }
    let id = crate::dbus::s(&p, "Id");
    let key = key_of(&id);
    let title = crate::dbus::s(&p, "Title");
    let name = crate::dbus::s(&p, "IconName");
    let theme_path = crate::dbus::s(&p, "IconThemePath");
    let from_name = if name.is_empty() {
        None
    } else if name.starts_with('/') {
        Some(PathBuf::from(&name)).filter(|p| p.exists())
    } else {
        let local = (!theme_path.is_empty())
            .then(|| {
                ["svg", "png"].iter().map(|e| PathBuf::from(&theme_path).join(format!("{name}.{e}"))).find(|p| p.exists())
            })
            .flatten();
        local.or_else(|| crate::icons::lookup(&name))
    };
    let icon = from_name
        .map(Icon::File)
        .or_else(|| p.get("IconPixmap").and_then(|v| pixmap(v, 36)))
        .or_else(|| {
            // Fallback (TrayEntry.qml `iconFallback`): when IconName fails to
            // resolve and there is no pixmap, try id (lowercase) then title.
            [id.to_lowercase(), title.to_lowercase()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .find_map(|s| crate::icons::lookup(&s))
                .map(Icon::File)
        })
        .unwrap_or(Icon::None);
    let monochrome = is_monochrome(&name, &title, tooltip_title(&p));
    Some(Item {
        service,
        path,
        key,
        title,
        icon,
        monochrome,
        status: crate::dbus::s(&p, "Status"),
        only_menu: crate::dbus::b(&p, "ItemIsMenu"),
        menu: crate::dbus::path(&p, "Menu"),
    })
}

// ---------------------------------------------------------------------------
// Built-in org.kde.StatusNotifierWatcher host

#[derive(Default)]
struct WatcherState {
    /// `(entry, sender_unique_name)` where `entry` is `<bus_name><object_path>`.
    items: Vec<(String, String)>,
    /// Registered host identifiers (seeded with our own bar host).
    hosts: Vec<String>,
}

fn normalize_sni_entry(service: &str, sender: Option<&str>) -> Option<String> {
    let service = service.trim();
    if service.is_empty() {
        return None;
    }
    if service.starts_with('/') {
        let sender = sender.map(str::trim).filter(|s| !s.is_empty())?;
        Some(format!("{sender}{service}"))
    } else if service.contains('/') {
        Some(service.to_string())
    } else {
        Some(format!("{service}/StatusNotifierItem"))
    }
}

impl WatcherState {
    fn register_item(&mut self, service: &str, sender: Option<&str>) -> Option<String> {
        let entry = normalize_sni_entry(service, sender)?;
        if self.items.iter().any(|(e, _)| e == &entry) {
            return None;
        }
        let owner = sender.unwrap_or_default().to_string();
        self.items.push((entry.clone(), owner));
        Some(entry)
    }

    fn register_host(&mut self, service: &str) -> bool {
        let service = service.trim();
        if service.is_empty() {
            return false;
        }
        if !self.hosts.iter().any(|h| h == service) {
            self.hosts.push(service.to_string());
        }
        true
    }

    fn remove_owner(&mut self, vanished: &str) -> Vec<String> {
        let mut removed = Vec::new();
        self.items.retain(|(entry, sender)| {
            let (svc, _) = split(entry);
            let gone = svc == vanished || (!sender.is_empty() && sender == vanished);
            if gone {
                removed.push(entry.clone());
            }
            !gone
        });
        self.hosts.retain(|h| h != vanished);
        removed
    }

    fn item_entries(&self) -> Vec<String> {
        self.items.iter().map(|(e, _)| e.clone()).collect()
    }

    fn has_host(&self) -> bool {
        !self.hosts.is_empty()
    }
}

struct LumeSniWatcher {
    state: Arc<Mutex<WatcherState>>,
    notify: Arc<tokio::sync::Notify>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl LumeSniWatcher {
    #[zbus(name = "RegisterStatusNotifierItem")]
    async fn register_status_notifier_item(
        &self,
        service: &str,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let sender = header.sender().map(|s| s.as_str());
        let added = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.register_item(service, sender)
        };
        if let Some(entry) = added {
            let _ = Self::status_notifier_item_registered(&emitter, &entry).await;
            let _ = self.registered_status_notifier_items_changed(&emitter).await;
            self.notify.notify_one();
        }
        Ok(())
    }

    #[zbus(name = "RegisterStatusNotifierHost")]
    async fn register_status_notifier_host(
        &self,
        service: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let ok = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.register_host(service)
        };
        if ok {
            let _ = Self::status_notifier_host_registered(&emitter).await;
            let _ = self.is_status_notifier_host_registered_changed(&emitter).await;
        }
        Ok(())
    }

    #[zbus(property, name = "RegisteredStatusNotifierItems")]
    async fn registered_status_notifier_items(&self) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.item_entries()
    }

    #[zbus(property, name = "IsStatusNotifierHostRegistered")]
    async fn is_status_notifier_host_registered(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.has_host()
    }

    #[zbus(property, name = "ProtocolVersion")]
    async fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal, name = "StatusNotifierItemRegistered")]
    async fn status_notifier_item_registered(emitter: &SignalEmitter<'_>, service: &str) -> zbus::Result<()>;

    #[zbus(signal, name = "StatusNotifierItemUnregistered")]
    async fn status_notifier_item_unregistered(emitter: &SignalEmitter<'_>, service: &str) -> zbus::Result<()>;

    #[zbus(signal, name = "StatusNotifierHostRegistered")]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

async fn try_host_watcher(
    conn: &zbus::Connection,
) -> Option<(Arc<Mutex<WatcherState>>, Arc<tokio::sync::Notify>)> {
    let state = Arc::new(Mutex::new(WatcherState::default()));
    {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let host_name = conn
            .unique_name()
            .map(|n| n.as_str().to_string())
            .unwrap_or_else(|| "org.lumeos.StatusNotifierHost".to_string());
        st.register_host(&host_name);
    }
    let notify = Arc::new(tokio::sync::Notify::new());
    let iface = LumeSniWatcher { state: Arc::clone(&state), notify: Arc::clone(&notify) };

    if let Err(err) = conn.object_server().at(WATCHER_PATH, iface).await {
        log::debug!("tray: failed to export built-in StatusNotifierWatcher: {err}");
        return None;
    }

    let flags = zbus::fdo::RequestNameFlags::DoNotQueue.into();
    match conn.request_name_with_flags(WATCHER, flags).await {
        Ok(zbus::fdo::RequestNameReply::PrimaryOwner | zbus::fdo::RequestNameReply::AlreadyOwner) => {
            log::info!("tray: hosting built-in {WATCHER}");
            Some((state, notify))
        }
        Ok(_) => {
            // Another watcher (e.g. Waybar or Quickshell) already owns the name.
            let _ = conn.object_server().remove::<LumeSniWatcher, _>(WATCHER_PATH).await;
            let host_name = conn
                .unique_name()
                .map(|n| n.as_str().to_string())
                .unwrap_or_else(|| "org.lumeos.StatusNotifierHost".to_string());
            let _ = conn
                .call_method(
                    Some(WATCHER),
                    WATCHER_PATH,
                    Some(WATCHER),
                    "RegisterStatusNotifierHost",
                    &(host_name,),
                )
                .await;
            None
        }
        Err(err) => {
            log::debug!("tray: could not claim {WATCHER} ({err}); using client mode");
            let _ = conn.object_server().remove::<LumeSniWatcher, _>(WATCHER_PATH).await;
            None
        }
    }
}

async fn read_entries(conn: &zbus::Connection, entries: Vec<String>) -> State {
    let mouseless = probe_mouseless();
    let mut items = Vec::new();
    for entry in entries {
        if let Some(item) = read_item(conn, &entry).await
            && item.status != "Passive"
        {
            items.push(item);
        }
    }
    State { watcher: true, items, mouseless }
}

async fn read(conn: &zbus::Connection) -> State {
    let mouseless = probe_mouseless();
    let w = crate::dbus::props(conn, WATCHER, WATCHER_PATH, WATCHER).await;
    let Some(list) = w.get("RegisteredStatusNotifierItems").and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
    else {
        return State { watcher: false, items: Vec::new(), mouseless };
    };
    read_entries(conn, list).await
}

async fn read_current(
    conn: &zbus::Connection,
    hosted: Option<&Arc<Mutex<WatcherState>>>,
) -> State {
    if let Some(st) = hosted {
        let entries = st.lock().unwrap_or_else(|e| e.into_inner()).item_entries();
        read_entries(conn, entries).await
    } else {
        read(conn).await
    }
}

/// Wakes on flatpak instances starting or stopping: inotify on
/// `$XDG_RUNTIME_DIR/.flatpak`, where flatpak keeps one directory per running
/// instance (Mouseless.qml watches the same folder). Idle, it costs nothing.
struct FlatpakWatch(Option<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>>);

impl FlatpakWatch {
    fn new() -> FlatpakWatch {
        use rustix::fs::inotify;
        let dir = flatpak_dir();
        // The folder must exist to be watched (flatpak makes it on its first run).
        let _ = std::fs::create_dir_all(&dir);
        let fd = inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).ok().filter(|fd| {
            let what = inotify::WatchFlags::CREATE
                | inotify::WatchFlags::DELETE
                | inotify::WatchFlags::MOVED_FROM
                | inotify::WatchFlags::MOVED_TO;
            inotify::add_watch(fd, &dir, what).is_ok()
        });
        // SAFETY: the AsyncFd owns this OwnedFd, so the descriptor stays open
        // and the same for as long as it is registered.
        FlatpakWatch(fd.and_then(|fd| unsafe { tokio::io::unix::AsyncFd::register(fd) }.ok()))
    }

    /// Resolves on the next change; never, without a watch.
    async fn changed(&self) {
        match &self.0 {
            Some(fd) => {
                if let Ok(mut guard) = fd.readable().await {
                    guard.clear_ready();
                    return;
                }
                std::future::pending().await
            }
            None => std::future::pending().await,
        }
    }

    /// Reads away the queued events (only their arrival matters).
    fn drain(&self) {
        let Some(fd) = &self.0 else { return };
        let mut buf = [0u8; 4096];
        while matches!(rustix::io::read(fd.get_ref(), &mut buf), Ok(n) if n > 0) {}
    }
}

fn flatpak_dir() -> PathBuf {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(runtime).join(".flatpak")
}

pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        let flatpaks = FlatpakWatch::new();
        loop {
            let Ok(conn) = zbus::Connection::session().await else {
                publish(&tx, State { mouseless: probe_mouseless(), ..State::default() });
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let hosted = try_host_watcher(&conn).await;
            let hosted_state = hosted.as_ref().map(|(s, _)| Arc::clone(s));
            let hosted_notify = hosted.as_ref().map(|(_, n)| Arc::clone(n));

            let mut name_owner_stream = if hosted_state.is_some() {
                match zbus::fdo::DBusProxy::new(&conn).await {
                    Ok(dbus) => dbus.receive_name_owner_changed().await.ok(),
                    Err(_) => None,
                }
            } else {
                None
            };

            publish(&tx, read_current(&conn, hosted_state.as_ref()).await);
            // The watcher's (un)registrations and the items' New* signals.
            let rules = [
                zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(WATCHER).map(|r| r.build()),
                zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface(ITEM).map(|r| r.build()),
            ];
            let mut streams = Vec::new();
            for rule in rules.into_iter().flatten() {
                if let Ok(s) = zbus::MessageStream::for_match_rule(rule, &conn, Some(64)).await {
                    streams.push(s);
                }
            }
            let mut all = futures_util::stream::select_all(streams);
            // No watcher yet (the shell starting): look again now and then.
            let mut retry = tokio::time::interval(Duration::from_secs(10));
            retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            retry.tick().await;
            loop {
                tokio::select! {
                    m = all.next() => {
                        if m.is_none() { break; }
                        // Let a burst (icon + title + status) land.
                        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(80), all.next()).await {}
                        publish(&tx, read_current(&conn, hosted_state.as_ref()).await);
                    }
                    _ = async {
                        if let Some(ref notify) = hosted_notify {
                            notify.notified().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        publish(&tx, read_current(&conn, hosted_state.as_ref()).await);
                    }
                    noc = async {
                        if let Some(ref mut stream) = name_owner_stream {
                            stream.next().await
                        } else {
                            std::future::pending().await
                        }
                    } => {
                        let Some(sig) = noc else {
                            name_owner_stream = None;
                            continue;
                        };
                        if let Ok(args) = sig.args()
                            && args.new_owner().is_none()
                            && let Some(ref st) = hosted_state
                        {
                            let vanished = args.name().as_str();
                            let removed = st.lock().unwrap_or_else(|e| e.into_inner()).remove_owner(vanished);
                            if !removed.is_empty() {
                                if let Ok(emitter) = SignalEmitter::new(&conn, WATCHER_PATH) {
                                    for entry in &removed {
                                        let _ = LumeSniWatcher::status_notifier_item_unregistered(&emitter, entry).await;
                                    }
                                    if let Ok(iface_ref) = conn.object_server().interface::<_, LumeSniWatcher>(WATCHER_PATH).await {
                                        let _ = iface_ref.get().await.registered_status_notifier_items_changed(&emitter).await;
                                    }
                                }
                                publish(&tx, read_current(&conn, hosted_state.as_ref()).await);
                            }
                        }
                    }
                    _ = retry.tick(), if !tx.borrow().watcher => {
                        publish(&tx, read_current(&conn, hosted_state.as_ref()).await);
                    }
                    _ = flatpaks.changed() => {
                        // An instance directory comes with a few files.
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        flatpaks.drain();
                        let ml = probe_mouseless();
                        tx.send_if_modified(|s| {
                            if s.mouseless == ml {
                                false
                            } else {
                                s.mouseless = ml;
                                true
                            }
                        });
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    rx
}

async fn call(service: &str, path: &str, method: &str, x: i32, y: i32) {
    let Ok(conn) = zbus::Connection::session().await else { return };
    let r = conn.call_method(Some(service), path, Some(ITEM), method, &(x, y)).await;
    if let Err(err) = r {
        log::warn!("tray {method} on {service}: {err}");
    }
}

/// The item's primary action (left click).
pub async fn activate(service: &str, path: &str, x: i32, y: i32) {
    call(service, path, "Activate", x, y).await;
}

/// Middle click.
pub async fn secondary_activate(service: &str, path: &str, x: i32, y: i32) {
    call(service, path, "SecondaryActivate", x, y).await;
}

/// Asks the item to show its own menu (right click).
pub async fn context_menu(service: &str, path: &str, x: i32, y: i32) {
    call(service, path, "ContextMenu", x, y).await;
}

async fn open_mouseless_with(open_cmd: &str, open_args: &[&str], fallback_cmd: &str, fallback_args: &[&str]) {
    let ok = crate::detached::run(open_cmd, open_args, b"")
        .await
        .is_ok_and(|f| f.status.success());
    if !ok {
        crate::detached::launch(fallback_cmd, fallback_args.iter().copied());
    }
}

/// Opens Mouseless's settings window on the running instance via its deep
/// link (as Mouseless.qml does), falling back to `gtk-launch`, detached in
/// `app.slice` so Mouseless never inherits `lume-ui.slice`.
pub async fn open_mouseless() {
    open_mouseless_with("gio", &["open", "mouseless://settings"], "gtk-launch", &[MOUSELESS_ID]).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixmap_rejects_malformed_and_overflowing_entries() {
        assert_eq!(decode_pixmap_list(vec![(0, 16, vec![0; 64])], 16), None);
        assert_eq!(decode_pixmap_list(vec![(-4, 16, vec![0; 64])], 16), None);
        assert_eq!(decode_pixmap_list(vec![(16, -4, vec![0; 64])], 16), None);
        assert_eq!(decode_pixmap_list(vec![(1025, 1, vec![0; 1025 * 4])], 16), None);
        assert_eq!(decode_pixmap_list(vec![(1, 1025, vec![0; 1025 * 4])], 16), None);
        // Classic 32-bit overflow: 65536 * 16384 * 4 wraps to 0 in i32.
        assert_eq!(decode_pixmap_list(vec![(65536, 16384, vec![])], 16), None);
        assert_eq!(decode_pixmap_list(vec![(i32::MAX, 2, vec![0; 16])], 16), None);
        // Truncated pixel buffer.
        assert_eq!(decode_pixmap_list(vec![(2, 2, vec![0; 15])], 16), None);
    }

    #[test]
    fn pixmap_decodes_valid_argb_to_rgba() {
        // 1x1 pixel ARGB=(0xFF, 0x11, 0x22, 0x33) with extra trailing padding bytes.
        let icon = decode_pixmap_list(
            vec![
                (i32::MAX, i32::MAX, vec![]),
                (1, 1, vec![0xFF, 0x11, 0x22, 0x33, 0x99, 0x88]),
            ],
            24,
        );
        assert_eq!(
            icon,
            Some(Icon::Pixels { width: 1, height: 1, rgba: vec![0x11, 0x22, 0x33, 0xFF] })
        );
    }

    #[test]
    fn sni_watcher_normalizes_and_cleans_up_vanished_owners() {
        let mut st = WatcherState::default();
        assert!(!st.has_host());
        assert!(st.register_host(":1.10"));
        assert!(st.has_host());

        // Object-path registration uses sender unique name.
        assert_eq!(
            st.register_item("/StatusNotifierItem", Some(":1.42")).as_deref(),
            Some(":1.42/StatusNotifierItem")
        );
        // Duplicate is ignored.
        assert_eq!(st.register_item("/StatusNotifierItem", Some(":1.42")), None);
        // Bus-name-only registration appends /StatusNotifierItem.
        assert_eq!(
            st.register_item("org.kde.StatusNotifierItem-99-1", Some(":1.55")).as_deref(),
            Some("org.kde.StatusNotifierItem-99-1/StatusNotifierItem")
        );
        // Full service/path registration preserved.
        assert_eq!(
            st.register_item(":1.77/org/ayatana/NotificationItem/app", Some(":1.77")).as_deref(),
            Some(":1.77/org/ayatana/NotificationItem/app")
        );
        assert_eq!(st.item_entries().len(), 3);

        // Removing vanished unique name cleans up items registered by that sender.
        let removed = st.remove_owner(":1.55");
        assert_eq!(removed, vec!["org.kde.StatusNotifierItem-99-1/StatusNotifierItem"]);
        assert_eq!(st.item_entries().len(), 2);

        let removed2 = st.remove_owner(":1.42");
        assert_eq!(removed2, vec![":1.42/StatusNotifierItem"]);
        assert_eq!(st.item_entries(), vec![":1.77/org/ayatana/NotificationItem/app"]);
    }

    #[tokio::test]
    async fn open_mouseless_runs_both_primary_and_fallback_in_app_slice() {
        let out_fb = std::env::temp_dir().join(format!("lume-tray-fb-{}.cg", std::process::id()));
        let _ = std::fs::remove_file(&out_fb);
        let out_str = out_fb.to_string_lossy().into_owned();
        open_mouseless_with(
            "false",
            &[],
            "sh",
            &["-c", "sleep 0.5; cat /proc/self/cgroup > \"$1\"", "sh", &out_str],
        )
        .await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while (!out_fb.exists() || std::fs::metadata(&out_fb).is_ok_and(|m| m.len() == 0))
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let cg = std::fs::read_to_string(&out_fb).unwrap_or_default();
        let _ = std::fs::remove_file(&out_fb);
        assert!(!cg.is_empty(), "tray fallback did not run");
        if crate::detached::has_user_manager() {
            assert!(cg.contains("/app.slice/") && !cg.contains("/lume-ui.slice/"), "tray fallback leaked cgroup: {cg}");
        }
    }
}
