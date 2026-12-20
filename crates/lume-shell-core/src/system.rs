//! The machine's load as the bar shows it (SystemUsage.qml, Fan.qml): CPU
//! and RAM use, the GPU's busy percent, the ThinkPad fan's level; and the
//! Clipsync hub's state (its JSON in $XDG_RUNTIME_DIR).

use std::ffi::OsStr;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use rustix::fs::inotify;
use tokio::io::unix::AsyncFd;
use tokio::sync::{Notify, watch};

use crate::hypr::publish;

const DETAILED_INTERVAL: Duration = Duration::from_secs(2);
const QUIET_INTERVAL: Duration = Duration::from_secs(10);

const RUNTIME_FILES: [&[u8]; 3] = [
    b"clipsync-hub.json",
    b"screenrecord-toggle.pid",
    b"lume-voice.wav",
];

fn is_runtime_marker(name: &[u8]) -> bool {
    RUNTIME_FILES.contains(&name)
}

fn sample_interval(detailed: bool, active_recording: bool) -> Duration {
    if detailed || active_recording {
        DETAILED_INTERVAL
    } else {
        QUIET_INTERVAL
    }
}

fn open_runtime_watch(rt: &str) -> Option<AsyncFd<rustix::fd::OwnedFd>> {
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK).ok()?;
    inotify::add_watch(
        &fd,
        OsStr::new(rt),
        inotify::WatchFlags::CLOSE_WRITE
            | inotify::WatchFlags::MOVED_TO
            | inotify::WatchFlags::CREATE
            | inotify::WatchFlags::DELETE,
    )
    .ok()?;
    // SAFETY: `AsyncFd` owns `fd` for its entire lifetime.
    unsafe { AsyncFd::register(fd).ok() }
}

async fn wait_runtime_marker(fd: &AsyncFd<rustix::fd::OwnedFd>) -> bool {
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    loop {
        let Ok(mut ready) = fd.readable().await else {
            return false;
        };
        let mut hit = false;
        let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
        loop {
            match reader.next() {
                Ok(event) => {
                    if event.events().contains(inotify::ReadFlags::QUEUE_OVERFLOW)
                        || event.file_name().is_some_and(|n| is_runtime_marker(n.to_bytes()))
                    {
                        hit = true;
                    }
                }
                Err(rustix::io::Errno::AGAIN) => break,
                Err(_) => return false,
            }
        }
        ready.clear_ready();
        if hit {
            return true;
        }
    }
}

/// Whether any UI surface is currently displaying live CPU/GPU percentages
/// (expanded topbar load pill, Notification Center, Procs popover, or FPS HUD).
/// When `false`, the sampler skips per-tick `cpu`/`gpu` churn so idle desktop
/// sessions don't wake `lume-bar` and repaint the 4K topbar every 2 seconds.
static DETAILED_LOAD: AtomicBool = AtomicBool::new(false);
static WAKE: OnceLock<Notify> = OnceLock::new();

fn wake() -> &'static Notify {
    WAKE.get_or_init(Notify::new)
}

/// Toggles live `cpu` and `gpu` sampling. Turning it on immediately wakes the
/// sampler so the caller receives fresh percentages right away.
pub fn set_detailed_load(enabled: bool) {
    let prev = DETAILED_LOAD.swap(enabled, Ordering::Relaxed);
    if enabled && !prev {
        wake().notify_one();
    }
}

/// Immediately wakes the system sampler so a user-initiated change (such as
/// picking a new ThinkPad fan level) refreshes the bar pill without waiting
/// for the next quiet-mode interval.
pub fn refresh() {
    wake().notify_one();
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// 0 to 100.
    pub cpu: u8,
    pub mem: u8,
    pub gpu: Option<u8>,
    /// thinkpad_acpi's level ("auto", "7", "full-speed", "disengaged"...),
    /// None without a controllable fan.
    pub fan: Option<String>,
    /// The Clipsync hub runs and syncs this machine's clipboard.
    pub clipsync: bool,
    /// A screen recording runs: since when (Unix seconds).
    pub screenrec: Option<i64>,
    /// Dictation records (the QML Voice's pw-record): since when.
    pub voice: Option<i64>,
    /// Dictation sends the recording to be transcribed (its curl runs).
    pub transcribing: bool,
}

fn runtime_dir() -> String {
    std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())
}

/// screenrecord-toggle's pid file: "<pid> <epoch>" while it records.
fn screenrec(rt: &str) -> Option<i64> {
    let text = std::fs::read_to_string(format!("{rt}/screenrecord-toggle.pid")).ok()?;
    let mut it = text.split_whitespace();
    let pid: u32 = it.next()?.parse().ok()?;
    let epoch: i64 = it.next().and_then(|e| e.parse().ok()).unwrap_or(0);
    Path::new(&format!("/proc/{pid}")).exists().then_some(epoch)
}

/// Checks dictation (`pw-record` writing `$XDG_RUNTIME_DIR/lume-voice.wav` and
/// `curl` posting to `/v1/speech-to-text`) with **zero `/proc` scanning** in
/// idle: `/proc` is only walked (in a single combined pass) when
/// `lume-voice.wav` exists and was modified recently.
fn voice_and_transcribing(rt: &str) -> (Option<i64>, bool) {
    let wav = format!("{rt}/lume-voice.wav");
    let Ok(meta) = std::fs::metadata(&wav) else {
        return (None, false);
    };
    let modified = meta.modified().ok();
    let recent = modified
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < Duration::from_secs(180));
    if !recent {
        return (None, false);
    }

    let wav_bytes = wav.as_bytes();
    let mut recording = false;
    let mut transcribing = false;
    if let Ok(dir) = std::fs::read_dir("/proc") {
        for e in dir.flatten() {
            let pid = e.file_name();
            if !pid.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(cmdline) = std::fs::read(e.path().join("cmdline")) else {
                continue;
            };
            if !recording
                && cmdline.starts_with(b"pw-record")
                && cmdline.split(|b| *b == 0).any(|a| a == wav_bytes)
            {
                recording = true;
            } else if !transcribing
                && cmdline.starts_with(b"curl\0")
                && cmdline.split(|b| *b == 0).any(|a| a.ends_with(b"/v1/speech-to-text"))
            {
                transcribing = true;
            }
            if recording && transcribing {
                break;
            }
        }
    }

    let voice_since = if recording {
        meta.created()
            .or_else(|_| meta.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
    } else {
        None
    };
    (voice_since, transcribing)
}

fn cpu_times() -> Option<(u64, u64)> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    let line = stat.lines().next()?;
    let v: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    let idle = v.get(3)? + v.get(4).unwrap_or(&0);
    Some((v.iter().sum(), idle))
}

fn mem() -> u8 {
    let Ok(info) = std::fs::read_to_string("/proc/meminfo") else { return 0 };
    let field = |k: &str| {
        info.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0)
    };
    let (total, avail) = (field("MemTotal:"), field("MemAvailable:"));
    if total > 0.0 { ((1.0 - avail / total) * 100.0).round() as u8 } else { 0 }
}

fn gpu_path() -> Option<std::path::PathBuf> {
    (0..4).map(|n| std::path::PathBuf::from(format!("/sys/class/drm/card{n}/device/gpu_busy_percent"))).find(|p| p.exists())
}

fn fan() -> Option<String> {
    let text = std::fs::read_to_string("/proc/acpi/ibm/fan").ok()?;
    let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()));
    (field("status:").as_deref() == Some("enabled")).then(|| field("level:").unwrap_or_else(|| "auto".into()))
}

fn clipsync(rt: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(format!("{rt}/clipsync-hub.json")) else { return false };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return false };
    v["aparelhos"]["lume"]["clip"].as_bool() == Some(true)
}

/// Samples every 2 s when live CPU/GPU metrics (or screenrec/voice) are active,
/// and every 10 s in quiet idle for RAM + fan while watching `$XDG_RUNTIME_DIR`
/// marker files (`clipsync-hub.json`, `screenrecord-toggle.pid`, `lume-voice.wav`)
/// via `inotify` for zero-polling instant updates.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        let rt = runtime_dir();
        let gpu = gpu_path();
        let has_gpu = gpu.is_some();
        let has_fan = Path::new("/proc/acpi/ibm/fan").exists();
        let mut rt_watch = open_runtime_watch(&rt);
        let mut last = None;
        let mut last_cpu: u8 = 0;
        let mut last_gpu: Option<u8> = if has_gpu { Some(0) } else { None };
        loop {
            let detailed = DETAILED_LOAD.load(Ordering::Relaxed);
            if detailed {
                let now = cpu_times();
                last_cpu = match (last, now) {
                    (Some((t0, i0)), Some((t1, i1))) if t1 > t0 => {
                        (100.0 * (1.0 - (i1 - i0) as f64 / (t1 - t0) as f64)).round().clamp(0.0, 100.0) as u8
                    }
                    _ => last_cpu,
                };
                last = now;
                last_gpu = gpu
                    .as_ref()
                    .and_then(|p| std::fs::read_to_string(p).ok()?.trim().parse::<u8>().ok());
            } else {
                // Do not read `/proc/stat` while CPU is hidden; re-seed baseline
                // only when detailed sampling turns back on.
                last = None;
            }
            let (voice, transcribing) = voice_and_transcribing(&rt);
            let rec = screenrec(&rt);
            let active_recording = rec.is_some() || voice.is_some() || transcribing;
            publish(
                &tx,
                State {
                    cpu: last_cpu,
                    mem: mem(),
                    gpu: last_gpu,
                    fan: if has_fan { fan() } else { None },
                    clipsync: clipsync(&rt),
                    screenrec: rec,
                    voice,
                    transcribing,
                },
            );
            let wait = sample_interval(detailed, active_recording);
            tokio::select! {
                _ = tx.closed() => return,
                _ = tokio::time::sleep(wait) => {}
                _ = wake().notified() => {}
                ok = async {
                    match rt_watch.as_ref() {
                        Some(fd) => wait_runtime_marker(fd).await,
                        None => std::future::pending::<bool>().await,
                    }
                } => {
                    if !ok {
                        rt_watch = None;
                    }
                }
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_interval_stays_within_idle_budget_and_wakes_fast_when_detailed() {
        assert_eq!(sample_interval(false, false), Duration::from_secs(10));
        assert_eq!(sample_interval(true, false), Duration::from_secs(2));
        assert_eq!(sample_interval(false, true), Duration::from_secs(2));
    }

    #[tokio::test]
    async fn refresh_wakes_sampler_immediately() {
        let notified = wake().notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        refresh();
        assert!(tokio::time::timeout(Duration::from_millis(100), notified).await.is_ok());
    }

    #[test]
    fn runtime_file_filter_matches_only_system_marker_files() {
        assert!(is_runtime_marker(b"clipsync-hub.json"));
        assert!(is_runtime_marker(b"screenrecord-toggle.pid"));
        assert!(is_runtime_marker(b"lume-voice.wav"));
        assert!(!is_runtime_marker(b"wayland-0"));
        assert!(!is_runtime_marker(b"lume-bar.sock"));
    }
}
