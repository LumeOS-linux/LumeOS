//! The machine's load as the bar shows it (SystemUsage.qml, Fan.qml): CPU
//! and RAM use, the GPU's busy percent, the ThinkPad fan's level; and the
//! Clipsync hub's state (its JSON in $XDG_RUNTIME_DIR).

use std::time::Duration;

use tokio::sync::watch;

use crate::hypr::publish;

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
fn screenrec() -> Option<i64> {
    let text = std::fs::read_to_string(format!("{}/screenrecord-toggle.pid", runtime_dir())).ok()?;
    let mut it = text.split_whitespace();
    let pid: u32 = it.next()?.parse().ok()?;
    let epoch: i64 = it.next().and_then(|e| e.parse().ok()).unwrap_or(0);
    std::path::Path::new(&format!("/proc/{pid}")).exists().then_some(epoch)
}

/// A pw-record writing the dictation WAV, and when the WAV was started.
fn voice() -> Option<i64> {
    let wav = format!("{}/lume-voice.wav", runtime_dir());
    let recording = std::fs::read_dir("/proc").ok()?.flatten().any(|e| {
        let pid = e.file_name();
        pid.to_string_lossy().chars().all(|c| c.is_ascii_digit())
            && std::fs::read(e.path().join("cmdline"))
                .ok()
                .is_some_and(|c| c.starts_with(b"pw-record") && c.split(|b| *b == 0).any(|a| a == wav.as_bytes()))
    });
    if !recording {
        return None;
    }
    let meta = std::fs::metadata(&wav).ok()?;
    let t = meta.created().or_else(|_| meta.modified()).ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
}

fn transcribing() -> bool {
    let Ok(dir) = std::fs::read_dir("/proc") else { return false };
    dir.flatten().any(|e| {
        e.file_name().to_string_lossy().chars().all(|c| c.is_ascii_digit())
            && std::fs::read(e.path().join("cmdline")).ok().is_some_and(|c| {
                c.starts_with(b"curl\0") && c.split(|b| *b == 0).any(|a| a.ends_with(b"/v1/speech-to-text"))
            })
    })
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

fn clipsync() -> bool {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let Ok(text) = std::fs::read_to_string(format!("{dir}/clipsync-hub.json")) else { return false };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return false };
    v["aparelhos"]["lume"]["clip"].as_bool() == Some(true)
}

/// Samples every 2 s (SystemUsage.qml's pace).
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        let gpu = gpu_path();
        let mut last = cpu_times();
        loop {
            let now = cpu_times();
            let cpu = match (last, now) {
                (Some((t0, i0)), Some((t1, i1))) if t1 > t0 => {
                    (100.0 * (1.0 - (i1 - i0) as f64 / (t1 - t0) as f64)).round().clamp(0.0, 100.0) as u8
                }
                _ => 0,
            };
            last = now;
            let gpu = gpu.as_ref().and_then(|p| std::fs::read_to_string(p).ok()?.trim().parse::<u8>().ok());
            publish(
                &tx,
                State { cpu, mem: mem(), gpu, fan: fan(), clipsync: clipsync(), screenrec: screenrec(), voice: voice(), transcribing: transcribing() },
            );
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    rx
}
