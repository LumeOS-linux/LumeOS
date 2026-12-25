//! Brightness: the built-in panel (sysfs, set through brightnessctl) and
//! external monitors over DDC/CI (ddcutil, addressed by i2c bus: a display
//! number makes ddcutil rescan every bus, seconds per call).
//!
//! Also provides [`spawn`], a long-lived watcher for the built-in backlight
//! driven by kernel `NETLINK_KOBJECT_UEVENT` `change` events on the
//! `backlight` subsystem (inotify does not fire on sysfs attributes; reading
//! netlink directly avoids forking `udevadm monitor`).
//!
//! Software dimming below the hardware minimum goes through `wl-gammarelay-rs`
//! over the session D-Bus (`rs.wl-gammarelay`, `/outputs/<name>`,
//! `rs.wl.gammarelay.Brightness`). Writer mode: the QML shell still owns the
//! daemon lifecycle; [`dim_available`], [`dim_levels`] and [`set_dim`] only
//! query or update an already-running daemon and never start or stop it.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, watch};

use crate::hypr::publish;

const BACKLIGHT_ROOT: &str = "/sys/class/backlight";
const MOVE_EPSILON: f32 = 0.0001;
const UEVENT_BUF_SIZE: usize = 8192;

/// Live state of the built-in backlight, published by [`spawn`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// There is a `/sys/class/backlight` device at all.
    pub present: bool,
    /// 0 to 1, the backlight's `brightness` / `max_brightness`.
    pub level: f32,
    /// Bumped each time the level MOVED after the first read (the OSD's trigger;
    /// never bumped by the first read, nor by an event that did not change the level).
    pub stepped: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// "internal" or "bus-<N>".
    pub id: String,
    pub name: String,
    /// The DRM connector (eDP-1, HDMI-A-1), when known.
    pub connector: String,
    /// 0 to 1.
    pub value: f32,
    /// 0 to 1; None where there is none to set (the built-in panel, a
    /// monitor without VCP 12).
    pub contrast: Option<f32>,
    bus: Option<u32>,
}

/// The DDC/CI features (VCP codes) driven here.
const VCP_BRIGHTNESS: u8 = 10;
const VCP_CONTRAST: u8 = 12;

async fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true).output().await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn internal() -> Option<Output> {
    let dir = std::fs::read_dir("/sys/class/backlight").ok()?.flatten().next()?.path();
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok()?.trim().parse::<f32>().ok();
    let (now, max) = (read("brightness")?, read("max_brightness")?);
    Some(Output {
        id: "internal".into(),
        name: "Built-in Display".into(),
        connector: "eDP-1".into(),
        value: if max > 0.0 { now / max } else { 0.0 },
        contrast: None,
        bus: None,
    })
}

/// `getvcp --brief`'s answer for one feature ("VCP 10 C 50 100" is the
/// current value and the maximum; "VCP 12 ERR" a feature not there), 0 to 1.
fn parse_vcp(text: &str, vcp: u8) -> Option<f32> {
    text.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        if w.next()? != "VCP" || w.next()?.parse::<u8>().ok()? != vcp || w.next()? != "C" {
            return None;
        }
        let (now, max) = (w.next()?.parse::<f32>().ok()?, w.next()?.parse::<f32>().ok()?);
        (max > 0.0).then(|| (now / max).clamp(0.0, 1.0))
    })
}

/// Brightness and contrast of the monitor on `bus`, in one run. Its exit
/// status says little (one feature missing fails the run): the text counts.
async fn read_ddc(bus: u32) -> (Option<f32>, Option<f32>) {
    let (a, b) = (VCP_BRIGHTNESS.to_string(), VCP_CONTRAST.to_string());
    let out = Command::new("ddcutil")
        .args(["getvcp", &a, &b, "--bus", &bus.to_string(), "--brief"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await;
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    (parse_vcp(&text, VCP_BRIGHTNESS), parse_vcp(&text, VCP_CONTRAST))
}

/// Short coalescing window for [`outputs`]: simultaneous callers (e.g.
/// `display::on_warm` and `cc::on_warm` at startup) share one `ddcutil` probe
/// instead of racing on the I²C bus.
const OUTPUTS_COALESCE: Duration = Duration::from_secs(2);

struct OutputsCache {
    probe: AsyncMutex<()>,
    epoch: AtomicU64,
    cached: Mutex<Option<(Instant, Vec<Output>)>>,
}

impl OutputsCache {
    fn new() -> Self {
        Self { probe: AsyncMutex::new(()), epoch: AtomicU64::new(0), cached: Mutex::new(None) }
    }

    fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    async fn get_or_probe<F, Fut>(&self, ttl: Duration, probe: F) -> Vec<Output>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Vec<Output>>,
    {
        let _guard = self.probe.lock().await;
        if let Some((at, list)) = self.cached.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
            && at.elapsed() < ttl
        {
            return list.clone();
        }
        let start_epoch = self.epoch.load(Ordering::SeqCst);
        let fresh = probe().await;
        if self.epoch.load(Ordering::SeqCst) == start_epoch {
            *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), fresh.clone()));
        }
        fresh
    }
}

fn outputs_cache() -> &'static OutputsCache {
    static CACHE: OnceLock<OutputsCache> = OnceLock::new();
    CACHE.get_or_init(OutputsCache::new)
}

/// Every output with a brightness control, read now (external ones take
/// ~0.2 s each: call when a popup opens, not on a timer). Concurrent callers
/// share a single `ddcutil` probe for [`OUTPUTS_COALESCE`]. A monitor that
/// does not answer DDC/CI is not among them.
pub async fn outputs() -> Vec<Output> {
    outputs_cache().get_or_probe(OUTPUTS_COALESCE, probe_outputs).await
}

async fn probe_outputs() -> Vec<Output> {
    let mut out: Vec<Output> = internal().into_iter().collect();
    let Some(detect) = run("ddcutil", &["detect", "--brief"]).await else { return out };
    for block in detect.split("\n\n") {
        if block.trim_start().starts_with("Invalid display") {
            continue;
        }
        let field = |k: &str| {
            block.lines().find_map(|l| l.trim().strip_prefix(k).map(|v| v.trim().to_string()))
        };
        let Some(bus) = field("I2C bus:").and_then(|b| b.rsplit('-').next()?.parse::<u32>().ok()) else { continue };
        let connector = field("DRM connector:").map(|c| c.split_once('-').map(|x| x.1.to_string()).unwrap_or(c)).unwrap_or_default();
        let model = field("Monitor:").and_then(|m| m.split(':').nth(1).map(str::to_string)).filter(|m| !m.is_empty());
        let (Some(value), contrast) = read_ddc(bus).await else { continue };
        out.push(Output {
            id: format!("bus-{bus}"),
            name: model.unwrap_or_else(|| connector.clone()),
            connector,
            value,
            contrast,
            bus: Some(bus),
        });
    }
    out
}

/// The writes not sent yet, one per (monitor, feature): a drag asks for far
/// more than DDC takes (~0.2 s each), so a new value replaces the one still
/// waiting and one process at a time writes them, in order.
struct Writes {
    /// (i2c bus, None = the built-in backlight; VCP code; percent).
    waiting: Vec<(Option<u32>, u8, i32)>,
    running: bool,
}

impl Writes {
    const fn new() -> Writes {
        Writes { waiting: Vec::new(), running: false }
    }

    /// Adds a write; true when nobody is sending (the caller must then).
    fn push(&mut self, bus: Option<u32>, vcp: u8, pct: i32) -> bool {
        match self.waiting.iter_mut().find(|(b, v, _)| (*b, *v) == (bus, vcp)) {
            Some(w) => w.2 = pct,
            None => self.waiting.push((bus, vcp, pct)),
        }
        !std::mem::replace(&mut self.running, true)
    }

    /// The next one to send; None ends the sending.
    fn next(&mut self) -> Option<(Option<u32>, u8, i32)> {
        if self.waiting.is_empty() {
            self.running = false;
            return None;
        }
        Some(self.waiting.remove(0))
    }
}

/// The backlight does not wait for a slow monitor: a queue each.
static BACKLIGHT_WRITES: Mutex<Writes> = Mutex::new(Writes::new());
static DDC_WRITES: Mutex<Writes> = Mutex::new(Writes::new());

/// One write, waited for. True when it was done.
async fn send(bus: Option<u32>, vcp: u8, pct: i32) -> bool {
    match bus {
        None => run("brightnessctl", &["set", &format!("{pct}%"), "-q"]).await,
        Some(bus) => {
            let (vcp, pct, bus) = (vcp.to_string(), pct.to_string(), bus.to_string());
            run("ddcutil", &["setvcp", &vcp, &pct, "--bus", &bus, "--noverify"]).await
        }
    }
    .is_some()
}

/// Queues a write (0 to 1). On its own task: it ends even if the caller's
/// is dropped.
fn write(bus: Option<u32>, vcp: u8, v: f32) {
    if crate::observer::on() {
        return;
    }
    outputs_cache().invalidate();
    let pct = (v.clamp(0.0, 1.0) * 100.0).round() as i32;
    let queue = if bus.is_some() { &DDC_WRITES } else { &BACKLIGHT_WRITES };
    let lock = || queue.lock().unwrap_or_else(|e| e.into_inner());
    if !lock().push(bus, vcp, pct) {
        return;
    }
    tokio::spawn(async move {
        loop {
            let Some((bus, vcp, pct)) = lock().next() else { return };
            send(bus, vcp, pct).await;
        }
    });
}

/// Sets an output's brightness (0 to 1). As often as a drag moves: see
/// [`Writes`].
pub async fn set(output: &Output, v: f32) {
    write(output.bus, VCP_BRIGHTNESS, v);
}

/// [`set`], but it comes back once it is done, with the level that is there (a backlight of
/// few steps lands near it); None when it could not be set. Not for a drag.
pub async fn set_now(output: &Output, v: f32) -> Option<f32> {
    if crate::observer::on() {
        return None;
    }
    let v = v.clamp(0.0, 1.0);
    let done = send(output.bus, VCP_BRIGHTNESS, (v * 100.0).round() as i32).await;
    // After it: a read of before it is old now.
    outputs_cache().invalidate();
    if !done {
        return None;
    }
    if output.bus.is_none() { internal().map(|o| o.value) } else { Some(v) }
}

/// Sets a monitor's contrast (0 to 1), where it has one.
pub async fn set_contrast(output: &Output, v: f32) {
    if output.contrast.is_some() && output.bus.is_some() {
        write(output.bus, VCP_CONTRAST, v);
    }
}

/// First entry under `root` whose `brightness` sysfs attribute is readable
/// (lexicographical order, matching `/sys/class/backlight/*`).
fn find_backlight_dir(root: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path()).collect();
    entries.sort();
    entries.into_iter().find(|dir| std::fs::read_to_string(dir.join("brightness")).is_ok())
}

fn read_sysfs_f32(path: &Path) -> Option<f32> {
    std::fs::read_to_string(path).ok()?.trim().parse::<f32>().ok()
}

fn read_level(brightness_path: &Path, max: f32) -> Option<f32> {
    if max <= 0.0 {
        return None;
    }
    let raw = read_sysfs_f32(brightness_path)?;
    Some((raw / max).clamp(0.0, 1.0))
}

/// Applies a backlight reading to `state`. The first reading initializes
/// `present` and `level` without bumping `stepped`; subsequent readings bump
/// `stepped` only when `level` moved by more than `MOVE_EPSILON`.
fn apply_reading(state: &mut State, initialized: &mut bool, level: f32) -> bool {
    if !*initialized {
        *initialized = true;
        state.present = true;
        state.level = level;
        return true;
    }
    if (level - state.level).abs() > MOVE_EPSILON {
        state.level = level;
        state.stepped += 1;
        return true;
    }
    false
}

/// Parses one NUL-separated `NETLINK_KOBJECT_UEVENT` datagram
/// (`"action@devpath\0KEY=VAL\0..."`) and returns `true` when it reports
/// `ACTION=change` on `SUBSYSTEM=backlight`.
fn is_backlight_change(datagram: &[u8]) -> bool {
    let mut fields = datagram.split(|&b| b == 0);
    // Kernel uevent datagrams begin with "<action>@<devpath>".
    if !fields.next().is_some_and(|header| header.contains(&b'@')) {
        return false;
    }
    let mut action_change = false;
    let mut subsystem_backlight = false;
    for field in fields {
        if field == b"ACTION=change" {
            action_change = true;
        } else if field == b"SUBSYSTEM=backlight" {
            subsystem_backlight = true;
        }
        if action_change && subsystem_backlight {
            return true;
        }
    }
    false
}

fn open_uevent_socket() -> io::Result<OwnedFd> {
    // SAFETY: standard Linux socket(2) call with valid constants; on success
    // the returned descriptor is owned exclusively by this function.
    let raw = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            libc::NETLINK_KOBJECT_UEVENT,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a newly created, open file descriptor (>= 0).
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };

    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_pid = 0;
    // Group 1 = kernel broadcast uevents (UDEV_MONITOR_KERNEL).
    addr.nl_groups = 1;

    // SAFETY: `fd` is an open netlink socket and `addr` is a valid `sockaddr_nl`
    // with matching byte size.
    let rc = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&addr as *const libc::sockaddr_nl).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

fn recv_uevent(fd: &OwnedFd, buf: &mut [u8]) -> io::Result<usize> {
    // SAFETY: `fd` is a valid open socket and `buf` is writable for `buf.len()` bytes.
    let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast::<libc::c_void>(), buf.len(), 0) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

/// Watches the built-in backlight via kernel `NETLINK_KOBJECT_UEVENT`
/// broadcasts and publishes its level through a watch channel.
///
/// Publishes `present = false` once and exits immediately on machines without
/// a readable `/sys/class/backlight` device.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        let Some(dir) = find_backlight_dir(Path::new(BACKLIGHT_ROOT)) else {
            publish(&tx, State::default());
            return;
        };
        let Some(max) = read_sysfs_f32(&dir.join("max_brightness")).filter(|&m| m > 0.0) else {
            publish(&tx, State::default());
            return;
        };
        let brightness_path = dir.join("brightness");

        // Bind netlink before the first read so no change in between is missed.
        let sock = open_uevent_socket();

        let mut state = State::default();
        let mut initialized = false;
        if let Some(level) = read_level(&brightness_path, max)
            && apply_reading(&mut state, &mut initialized, level)
        {
            publish(&tx, state.clone());
        } else {
            state.present = true;
            publish(&tx, state.clone());
        }

        let fd = match sock {
            Ok(fd) => fd,
            Err(err) => {
                log::warn!("brightness: failed to open backlight uevent socket: {err}");
                return;
            }
        };
        // SAFETY: `OwnedFd` owns the descriptor exclusively and keeps it valid
        // for the entire lifetime of `AsyncFd` (until after deregistration on drop).
        let async_fd = match unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) } {
            Ok(afd) => afd,
            Err(err) => {
                log::warn!("brightness: failed to register backlight uevent socket: {err}");
                return;
            }
        };

        let mut buf = vec![0u8; UEVENT_BUF_SIZE];
        loop {
            let mut guard = tokio::select! {
                _ = tx.closed() => return,
                res = async_fd.readable() => match res {
                    Ok(g) => g,
                    Err(err) => {
                        log::warn!("brightness: backlight uevent wait failed: {err}");
                        return;
                    }
                }
            };

            // Drain every queued datagram to coalesce bursts before reading sysfs once.
            let mut changed = false;
            loop {
                match recv_uevent(guard.get_inner(), &mut buf) {
                    Ok(n) => {
                        if is_backlight_change(&buf[..n]) {
                            changed = true;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        guard.clear_ready();
                        break;
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) if err.raw_os_error() == Some(libc::ENOBUFS) => {
                        // Kernel dropped uevents during a burst; re-read sysfs to resync.
                        changed = true;
                        break;
                    }
                    Err(err) => {
                        log::warn!("brightness: backlight uevent read failed: {err}");
                        return;
                    }
                }
            }

            if changed
                && let Some(level) = read_level(&brightness_path, max)
                && apply_reading(&mut state, &mut initialized, level)
            {
                publish(&tx, state.clone());
            }
        }
    });
    rx
}

// ── Software dimming, per monitor (wl-gammarelay-rs over session D-Bus) ──

const GAMMARELAY_DEST: &str = "rs.wl-gammarelay";
const GAMMARELAY_IFACE: &str = "rs.wl.gammarelay";
const GAMMARELAY_OUTPUTS_PATH: &str = "/outputs";
const GAMMARELAY_PROP_BRIGHTNESS: &str = "Brightness";
/// Floor applied to the gamma multiplier sent to `wl-gammarelay-rs` (matches
/// `Brightness.qml`'s `dimFloor`): gamma brightness `0.0` is a completely black
/// screen, so slider `0.0` maps to `0.10`.
const DIM_FLOOR: f64 = 0.10;

fn gammarelay_iface() -> zbus::names::InterfaceName<'static> {
    zbus::names::InterfaceName::from_static_str_unchecked(GAMMARELAY_IFACE)
}

/// Maps a UI dim slider value (`0.0..=1.0`, `1.0` = no dimming, `0.0` = darkest
/// allowed) to the `rs.wl.gammarelay` `Brightness` property (`DIM_FLOOR..=1.0`),
/// matching `Brightness.qml`.
fn dim_to_gamma(value: f32) -> f64 {
    let v = if value.is_nan() { 1.0 } else { f64::from(value.clamp(0.0, 1.0)) };
    DIM_FLOOR + (1.0 - DIM_FLOOR) * v
}

/// Inverse of [`dim_to_gamma`]: converts a `rs.wl.gammarelay` `Brightness`
/// property back to the UI dim slider value (`0.0..=1.0`, `1.0` = no dimming).
fn gamma_to_dim(brightness: f64) -> f32 {
    if brightness.is_nan() {
        return 1.0;
    }
    ((brightness - DIM_FLOOR) / (1.0 - DIM_FLOOR)).clamp(0.0, 1.0) as f32
}

/// Maps a Wayland/DRM output name (e.g. `"HDMI-A-1"` or `"HDMI_A_1"`) to its
/// `wl-gammarelay-rs` D-Bus object path (`"/outputs/HDMI_A_1"`), matching
/// `Brightness.qml`'s `_dimPath`.
pub(crate) fn dim_object_path(output: &str) -> Option<String> {
    if output.is_empty() {
        return None;
    }
    let sanitized: String = output
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    Some(format!("{GAMMARELAY_OUTPUTS_PATH}/{sanitized}"))
}

fn extract_xml_attr<'a>(mut s: &'a str, key: &str) -> Option<&'a str> {
    loop {
        s = s.trim_start();
        if s.is_empty() {
            return None;
        }
        let eq = s.find('=')?;
        let attr_name = s[..eq].trim_end();
        s = s[eq + 1..].trim_start();
        let quote = s.chars().next().filter(|&c| c == '"' || c == '\'')?;
        s = &s[quote.len_utf8()..];
        let end = s.find(quote)?;
        let val = &s[..end];
        s = &s[end + quote.len_utf8()..];
        if attr_name == key {
            return Some(val);
        }
    }
}

/// Extracts direct child node names from the D-Bus Introspection XML returned
/// for `/outputs` (e.g. `<node name="eDP_1"/>` -> `"eDP_1"`).
fn parse_introspect_child_nodes(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut node_depth: usize = 0;
    let mut rest = xml;

    while let Some(lt) = rest.find('<') {
        rest = &rest[lt..];
        if let Some(after_comment) = rest.strip_prefix("<!--") {
            let Some(end) = after_comment.find("-->") else { break };
            rest = &after_comment[end + 3..];
            continue;
        }
        let Some(gt) = rest.find('>') else { break };
        let tag = &rest[1..gt];
        rest = &rest[gt + 1..];

        let trimmed = tag.trim();
        if trimmed.starts_with('!') || trimmed.starts_with('?') {
            continue;
        }
        if let Some(closing) = trimmed.strip_prefix('/') {
            if closing.trim() == "node" {
                node_depth = node_depth.saturating_sub(1);
            }
            continue;
        }

        let Some(after_node) = trimmed.strip_prefix("node") else { continue };
        if !after_node.is_empty()
            && !after_node.starts_with('/')
            && !after_node.starts_with(|c: char| c.is_ascii_whitespace())
        {
            continue;
        }

        let self_closing = trimmed.ends_with('/');
        let attrs = after_node.strip_suffix('/').unwrap_or(after_node);

        if node_depth == 1
            && let Some(name) = extract_xml_attr(attrs, "name")
            && !name.is_empty()
            && !name.contains('/')
            && !out.iter().any(|existing| existing == name)
        {
            out.push(name.to_string());
        }

        if !self_closing {
            node_depth += 1;
        }
    }

    out.sort();
    out
}

async fn gammarelay_present(conn: &zbus::Connection) -> bool {
    let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await else { return false };
    let Ok(name) = zbus::names::BusName::from_static_str(GAMMARELAY_DEST) else { return false };
    dbus.name_has_owner(name).await.unwrap_or(false)
}

async fn gammarelay_props_proxy(
    conn: &zbus::Connection,
    path: &str,
) -> zbus::Result<zbus::fdo::PropertiesProxy<'static>> {
    zbus::fdo::PropertiesProxy::builder(conn)
        .destination(GAMMARELAY_DEST)?
        .path(path.to_string())?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

/// Whether `wl-gammarelay-rs` is on the session bus now.
pub async fn dim_available() -> bool {
    let Ok(conn) = zbus::Connection::session().await else { return false };
    gammarelay_present(&conn).await
}

/// The current dim of each output the daemon exposes under `/outputs/<name>`,
/// as the slider's value (`0.0..=1.0`, `1.0` = no dim): `(name, value)`.
pub async fn dim_levels() -> Vec<(String, f32)> {
    let Ok(conn) = zbus::Connection::session().await else { return Vec::new() };
    if !gammarelay_present(&conn).await {
        return Vec::new();
    }
    let Ok(introspect) = zbus::fdo::IntrospectableProxy::builder(&conn)
        .destination(GAMMARELAY_DEST)
        .and_then(|b| b.path(GAMMARELAY_OUTPUTS_PATH))
        .map(|b| b.cache_properties(zbus::proxy::CacheProperties::No))
    else {
        return Vec::new();
    };
    let Ok(proxy) = introspect.build().await else { return Vec::new() };
    let Ok(xml) = proxy.introspect().await else { return Vec::new() };

    let mut levels = Vec::new();
    for name in parse_introspect_child_nodes(&xml) {
        let Some(path) = dim_object_path(&name) else { continue };
        let Ok(props) = gammarelay_props_proxy(&conn, &path).await else { continue };
        let Ok(val) = props.get(gammarelay_iface().into(), GAMMARELAY_PROP_BRIGHTNESS).await else {
            continue;
        };
        if let Ok(brightness) = f64::try_from(val) {
            levels.push((name, gamma_to_dim(brightness)));
        }
    }
    levels
}

/// Sets an output's software dim from the slider's value (`0.0..=1.0`,
/// `1.0` = no dim), using the QML `dimFloor` mapping.
///
/// Accepts either a Wayland/DRM connector name (`"HDMI-A-1"`) or the sanitized
/// D-Bus node name (`"HDMI_A_1"`). Does nothing if `wl-gammarelay-rs` is not
/// currently on the session bus.
pub async fn set_dim(output: &str, value: f32) {
    let Some(path) = dim_object_path(output) else { return };
    let Ok(conn) = zbus::Connection::session().await else { return };
    if !gammarelay_present(&conn).await {
        return;
    }
    let Ok(props) = gammarelay_props_proxy(&conn, &path).await else { return };
    let gamma = dim_to_gamma(value);
    if let Err(err) = props
        .set(gammarelay_iface().into(), GAMMARELAY_PROP_BRIGHTNESS, zbus::zvariant::Value::from(gamma))
        .await
    {
        log::warn!("brightness: failed to set dim on {path}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uevent_matches_backlight_change() {
        let datagram = b"change@/devices/pci0000:00/0000:00:02.0/drm/card1/card1-eDP-1/intel_backlight\0\
            ACTION=change\0\
            DEVPATH=/devices/pci0000:00/0000:00:02.0/drm/card1/card1-eDP-1/intel_backlight\0\
            SUBSYSTEM=backlight\0\
            SEQNUM=1234\0";
        assert!(is_backlight_change(datagram));

        // Key order does not matter.
        let reversed = b"change@/devices/backlight/acpi_video0\0\
            SUBSYSTEM=backlight\0\
            ACTION=change\0";
        assert!(is_backlight_change(reversed));
    }

    #[test]
    fn uevent_ignores_other_actions_subsystems_and_malformed() {
        // Different action on backlight.
        assert!(!is_backlight_change(
            b"add@/devices/backlight/intel_backlight\0ACTION=add\0SUBSYSTEM=backlight\0"
        ));
        // Change on another subsystem.
        assert!(!is_backlight_change(
            b"change@/devices/LNXSYSTM:00/power_supply/BAT0\0ACTION=change\0SUBSYSTEM=power_supply\0"
        ));
        // Prefix / suffix lookalikes.
        assert!(!is_backlight_change(
            b"change@/devices/x\0ACTION=changed\0SUBSYSTEM=backlight\0"
        ));
        assert!(!is_backlight_change(
            b"change@/devices/x\0ACTION=change\0SUBSYSTEM=backlight2\0"
        ));
        // Missing header / empty / binary libudev header.
        assert!(!is_backlight_change(b""));
        assert!(!is_backlight_change(b"ACTION=change\0SUBSYSTEM=backlight\0"));
        assert!(!is_backlight_change(b"libudev\0\xfe\xed\xca\xfe\0ACTION=change\0SUBSYSTEM=backlight\0"));
    }

    #[test]
    fn vcp_answers() {
        let text = "VCP 10 C 50 100\nVCP 12 C 30 60\n";
        assert_eq!(parse_vcp(text, 10), Some(0.5));
        assert_eq!(parse_vcp(text, 12), Some(0.5));
        assert_eq!(parse_vcp("VCP 10 C 50 100\nVCP 12 ERR\n", 12), None);
        assert_eq!(parse_vcp("VCP 10 C 5 0\n", 10), None);
        assert_eq!(parse_vcp("", 10), None);
    }

    #[test]
    fn a_drag_leaves_one_write_per_feature() {
        let mut w = Writes::new();
        assert!(w.push(Some(3), 10, 40));
        assert_eq!(w.next(), Some((Some(3), 10, 40)));
        // While that one is being sent.
        assert!(!w.push(Some(3), 10, 41));
        assert!(!w.push(Some(3), 12, 70));
        assert!(!w.push(Some(3), 10, 45));
        assert!(!w.push(Some(4), 10, 20));
        assert_eq!(w.next(), Some((Some(3), 10, 45)));
        assert_eq!(w.next(), Some((Some(3), 12, 70)));
        assert_eq!(w.next(), Some((Some(4), 10, 20)));
        assert_eq!(w.next(), None);
        assert!(w.push(Some(3), 10, 50));
    }

    #[test]
    fn apply_reading_tracks_initial_and_stepped() {
        let mut state = State::default();
        let mut init = false;

        // First read sets present + level without bumping stepped.
        assert!(apply_reading(&mut state, &mut init, 0.5));
        assert_eq!(state, State { present: true, level: 0.5, stepped: 0 });

        // Unchanged or sub-epsilon jitter does not bump stepped.
        assert!(!apply_reading(&mut state, &mut init, 0.5));
        assert!(!apply_reading(&mut state, &mut init, 0.50005));
        assert_eq!(state.stepped, 0);

        // Moving past epsilon updates level and bumps stepped.
        assert!(apply_reading(&mut state, &mut init, 0.55));
        assert_eq!(state, State { present: true, level: 0.55, stepped: 1 });
    }

    #[test]
    fn dim_to_gamma_matches_qml_floor_interpolation() {
        assert!((dim_to_gamma(0.0) - 0.10).abs() < 1e-9);
        assert!((dim_to_gamma(0.5) - 0.55).abs() < 1e-9);
        assert!((dim_to_gamma(1.0) - 1.00).abs() < 1e-9);

        // Out-of-range inputs clamp to [0, 1]; NaN falls back to un-dimmed.
        assert!((dim_to_gamma(-0.5) - 0.10).abs() < 1e-9);
        assert!((dim_to_gamma(1.5) - 1.00).abs() < 1e-9);
        assert!((dim_to_gamma(f32::NEG_INFINITY) - 0.10).abs() < 1e-9);
        assert!((dim_to_gamma(f32::INFINITY) - 1.00).abs() < 1e-9);
        assert!((dim_to_gamma(f32::NAN) - 1.00).abs() < 1e-9);
    }

    #[test]
    fn gamma_to_dim_inverts_dim_to_gamma_and_clamps() {
        assert!((gamma_to_dim(0.10) - 0.0).abs() < 1e-6);
        assert!((gamma_to_dim(0.55) - 0.5).abs() < 1e-6);
        assert!((gamma_to_dim(1.00) - 1.0).abs() < 1e-6);

        // Below the floor clamps to 0.0; above 1.0 clamps to 1.0; NaN -> 1.0.
        assert_eq!(gamma_to_dim(0.0), 0.0);
        assert_eq!(gamma_to_dim(0.05), 0.0);
        assert_eq!(gamma_to_dim(-1.0), 0.0);
        assert_eq!(gamma_to_dim(1.25), 1.0);
        assert_eq!(gamma_to_dim(f64::NAN), 1.0);

        for v in [0.0_f32, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
            let roundtrip = gamma_to_dim(dim_to_gamma(v));
            assert!((roundtrip - v).abs() < 1e-6, "roundtrip failed for {v}: got {roundtrip}");
        }
    }

    #[test]
    fn dim_object_path_sanitizes_connectors() {
        assert_eq!(dim_object_path("eDP-1").as_deref(), Some("/outputs/eDP_1"));
        assert_eq!(dim_object_path("HDMI-A-1").as_deref(), Some("/outputs/HDMI_A_1"));
        assert_eq!(dim_object_path("HDMI_A_1").as_deref(), Some("/outputs/HDMI_A_1"));
        assert_eq!(dim_object_path("DP-2.1").as_deref(), Some("/outputs/DP_2_1"));
        assert_eq!(dim_object_path(""), None);
    }

    #[test]
    fn parse_introspect_child_nodes_extracts_sorted_output_names() {
        let xml = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node name="/outputs">
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect">
      <arg name="xml" type="s" direction="out"/>
    </method>
  </interface>
  <!-- <node name="commented_out"/> -->
  <node name="eDP_1"/>
  <node name="HDMI_A_1" />
  <node name='DP_2'><node name="nested_ignored"/></node>
  <node name="eDP_1"/>
</node>"#;
        assert_eq!(parse_introspect_child_nodes(xml), vec!["DP_2", "HDMI_A_1", "eDP_1"]);

        assert!(parse_introspect_child_nodes("<node/>").is_empty());
        assert!(parse_introspect_child_nodes("<node name=\"/outputs\"></node>").is_empty());
    }

    #[tokio::test]
    async fn outputs_coalesces_concurrent_probes_and_refreshes_on_invalidation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cache = OutputsCache::new();
        let calls = AtomicUsize::new(0);
        let probe = || async {
            let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
            tokio::time::sleep(Duration::from_millis(15)).await;
            vec![Output {
                id: format!("bus-{n}"),
                name: "Test".into(),
                connector: "HDMI-A-1".into(),
                value: 0.5,
                contrast: None,
                bus: Some(n as u32),
            }]
        };
        let (a, b) = tokio::join!(
            cache.get_or_probe(OUTPUTS_COALESCE, probe),
            cache.get_or_probe(OUTPUTS_COALESCE, probe),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1, "concurrent callers must share one ddcutil probe");
        assert_eq!(a, b);

        // Invalidation (e.g. after brightness::write) forces a fresh probe.
        cache.invalidate();
        let c = cache.get_or_probe(OUTPUTS_COALESCE, probe).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(c[0].id, "bus-2");
    }

    #[tokio::test]
    async fn in_flight_probe_does_not_cache_stale_value_after_invalidation() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::sync::Notify;

        let cache = Arc::new(OutputsCache::new());
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let calls = Arc::new(AtomicUsize::new(0));

        let c1 = cache.clone();
        let e1 = entered.clone();
        let r1 = release.clone();
        let n1 = calls.clone();
        let first = tokio::spawn(async move {
            c1.get_or_probe(OUTPUTS_COALESCE, move || async move {
                n1.fetch_add(1, Ordering::SeqCst);
                e1.notify_one();
                r1.notified().await;
                vec![Output {
                    id: "stale".into(),
                    name: "Stale".into(),
                    connector: "HDMI-A-1".into(),
                    value: 0.2,
                    contrast: None,
                    bus: Some(1),
                }]
            })
            .await
        });

        // Wait until the first probe is in flight, then invalidate (simulating write()).
        entered.notified().await;
        cache.invalidate();
        release.notify_one();
        let stale = first.await.unwrap();
        assert_eq!(stale[0].id, "stale");

        // The next caller must NOT receive the stale probe's cached result.
        let fresh = cache
            .get_or_probe(OUTPUTS_COALESCE, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                vec![Output {
                    id: "fresh".into(),
                    name: "Fresh".into(),
                    connector: "HDMI-A-1".into(),
                    value: 0.8,
                    contrast: None,
                    bus: Some(1),
                }]
            })
            .await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(fresh[0].id, "fresh");
    }
}
