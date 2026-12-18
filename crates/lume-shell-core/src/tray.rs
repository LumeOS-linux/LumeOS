//! The system tray (StatusNotifierItem): the items registered with the
//! session's watcher (today the QML shell's), their icons and titles, and
//! their activation.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;
use zbus::zvariant::OwnedValue;

use crate::hypr::publish;

pub use crate::dbusmenu::{MenuEntry, find_quit, menu, menu_click, menu_label, quit_app};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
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

async fn read(conn: &zbus::Connection) -> State {
    let mouseless = probe_mouseless();
    let w = crate::dbus::props(conn, WATCHER, "/StatusNotifierWatcher", WATCHER).await;
    let Some(list) = w.get("RegisteredStatusNotifierItems").and_then(|v| Vec::<String>::try_from(v.try_clone().ok()?).ok())
    else {
        return State { watcher: false, items: Vec::new(), mouseless };
    };
    let mut items = Vec::new();
    for entry in list {
        if let Some(item) = read_item(conn, &entry).await
            && item.status != "Passive"
        {
            items.push(item);
        }
    }
    State { watcher: true, items, mouseless }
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
            publish(&tx, read(&conn).await);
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
                        publish(&tx, read(&conn).await);
                    }
                    _ = retry.tick() => {
                        if !tx.borrow().watcher {
                            publish(&tx, read(&conn).await);
                        }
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

/// Opens Mouseless's settings window on the running instance via its deep
/// link (as Mouseless.qml does), falling back to `gtk-launch`.
pub async fn open_mouseless() {
    let ok = tokio::process::Command::new("gio")
        .args(["open", "mouseless://settings"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success());
    if !ok {
        let r = tokio::process::Command::new("gtk-launch")
            .arg(MOUSELESS_ID)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
        if let Err(err) = r {
            log::warn!("tray open mouseless: {err}");
        }
    }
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
}
