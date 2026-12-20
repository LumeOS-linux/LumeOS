// SPDX-License-Identifier: GPL-3.0-or-later
//! PipeWire audio discovery and dual-channel live PCM capture via `pw-record` / `pactl` / `pw-dump`.

use std::collections::HashSet;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use plume_core::types::{AudioDevice, AudioTarget, SpeakerChannel};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::{Mutex, mpsc, oneshot};

/// Audio sample rate used across all capture, VAD, WAV, and STT pipelines.
pub const SAMPLE_RATE: u32 = 16_000;
/// Samples per chunk (~100 ms at 16 kHz mono).
pub const CHUNK_SAMPLES: usize = 1_600;
/// Raw bytes per chunk (16-bit LE signed PCM).
const CHUNK_BYTES: usize = CHUNK_SAMPLES * 2;
/// Maximum dictation recording length (120 seconds) to cap memory use.
const MAX_DICTATION_SAMPLES: usize = SAMPLE_RATE as usize * 120;

/// One chunk of captured 16 kHz mono s16 PCM audio plus its linear RMS level.
#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub channel: SpeakerChannel,
    pub samples: Vec<i16>,
    /// Linear RMS normalized to `0.0..=1.0`.
    pub rms: f32,
}

/// Computes linear normalized RMS (`0.0..=1.0`) for a slice of signed 16-bit PCM samples.
pub fn compute_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let f = f64::from(s) / 32768.0;
            f * f
        })
        .sum();
    ((sum_sq / samples.len() as f64).sqrt() as f32).clamp(0.0, 1.0)
}

/// Converts linear RMS into a perceptually responsive UI meter level (`0.0..=1.0`).
pub fn meter_level(rms: f32) -> f32 {
    if rms <= 0.001 {
        0.0
    } else {
        (rms.sqrt() * 1.6).clamp(0.0, 1.0)
    }
}

async fn run_cmd_stdout(program: &str, args: &[&str]) -> Option<String> {
    run_cmd_stdout_timeout(program, args, Duration::from_secs(3)).await
}

async fn run_cmd_stdout_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Option<String> {
    let out = tokio::time::timeout(
        timeout,
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Programs starting and stopping to play or record, told by the sound server
/// (one sleeping `pactl subscribe`) instead of asked for.
#[derive(Default)]
pub struct StreamEvents(Option<(Child, Lines<BufReader<ChildStdout>>)>);

/// A burst (a call sets up several streams) is told once, when it is over.
const STREAMS_SETTLE: Duration = Duration::from_millis(400);
/// Without the sound server's word, how long until the next look.
const STREAMS_RETRY: Duration = Duration::from_secs(30);

impl StreamEvents {
    /// Waits until some program's stream came or went.
    pub async fn changed(&mut self) {
        loop {
            match self.line().await {
                Some(line) if is_stream_event(&line) => break,
                Some(_) => {}
                None => {
                    self.0 = None;
                    tokio::time::sleep(STREAMS_RETRY).await;
                    return;
                }
            }
        }
        while let Ok(Some(_)) = tokio::time::timeout(STREAMS_SETTLE, self.line()).await {}
    }

    async fn line(&mut self) -> Option<String> {
        if self.0.is_none() {
            let mut cmd = Command::new("pactl");
            cmd.arg("subscribe")
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let mut child = lume_shell_core::tied::spawn(cmd).ok()?;
            let lines = BufReader::new(child.stdout.take()?).lines();
            self.0 = Some((child, lines));
        }
        self.0.as_mut()?.1.next_line().await.ok()?
    }
}

/// `Event 'new' on sink-input #42`: not the volume and title changes of one
/// that is there already.
fn is_stream_event(line: &str) -> bool {
    (line.contains("sink-input") || line.contains("source-output"))
        && (line.contains("'new'") || line.contains("'remove'"))
}

/// Resolves the PipeWire default sink monitor name (`<default_sink>.monitor`).
pub async fn resolve_default_sink_monitor() -> Option<String> {
    let sink = run_cmd_stdout("pactl", &["get-default-sink"]).await?;
    let trimmed = sink.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!("{trimmed}.monitor"))
    }
}

/// Lists selectable PipeWire application audio targets and physical microphone inputs.
///
/// - `apps` ALWAYS starts with `AudioTarget { id: "system", name: "All System Audio", binary: None }`.
/// - `mics` ALWAYS starts with `AudioDevice { id: "default", name: "Default Microphone" }`.
pub async fn list_audio_targets() -> (Vec<AudioTarget>, Vec<AudioDevice>) {
    let (pw_dump_raw, sink_inputs_raw, sources_raw, _default_sink) = tokio::join!(
        run_cmd_stdout("pw-dump", &[]),
        run_cmd_stdout("pactl", &["-f", "json", "list", "sink-inputs"]),
        run_cmd_stdout("pactl", &["-f", "json", "list", "sources"]),
        run_cmd_stdout("pactl", &["get-default-sink"]),
    );

    let mut apps = vec![AudioTarget {
        id: "system".to_string(),
        name: "All System Audio".to_string(),
        binary: None,
    }];

    let discovered_apps = parse_pw_dump_apps(pw_dump_raw.as_deref())
        .filter(|list| !list.is_empty())
        .unwrap_or_else(|| parse_pactl_sink_inputs(sink_inputs_raw.as_deref()));
    apps.extend(discovered_apps);

    let mut mics = vec![AudioDevice {
        id: "default".to_string(),
        name: "Default Microphone".to_string(),
    }];
    mics.extend(parse_pactl_mics(sources_raw.as_deref()));

    (apps, mics)
}

fn is_bluetooth(id: &str, name: &str) -> bool {
    let id_l = id.to_lowercase();
    let name_l = name.to_lowercase();
    id_l.starts_with("bluez") || id_l.contains("bluetooth") || name_l.contains("bluetooth")
}

fn parse_pw_dump_apps(raw: Option<&str>) -> Option<Vec<AudioTarget>> {
    let raw = raw?;
    let items: Value = serde_json::from_str(raw).ok()?;
    let arr = items.as_array()?;

    let mut seen = HashSet::new();
    let mut apps = Vec::new();

    for obj in arr {
        if obj.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let props = &obj["info"]["props"];
        if props.get("media.class").and_then(Value::as_str) != Some("Stream/Output/Audio") {
            continue;
        }
        if props.get("media.role").and_then(Value::as_str) == Some("Notification") {
            continue;
        }
        let node_name = props
            .get("node.name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if node_name.starts_with("plumed") {
            continue;
        }

        let serial = props
            .get("object.serial")
            .and_then(|v| {
                v.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().map(str::to_string))
            })
            .or_else(|| obj.get("id").and_then(Value::as_u64).map(|n| n.to_string()));
        let Some(serial) = serial else {
            continue;
        };

        let binary = props
            .get("application.process.binary")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);

        let name = props
            .get("application.name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                props
                    .get("node.description")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
            .or(binary.as_deref())
            .or_else(|| (!node_name.trim().is_empty()).then_some(node_name))
            .unwrap_or("Unknown App")
            .trim()
            .to_string();

        let dedup_key = (name.to_lowercase(), binary.as_deref().unwrap_or("").to_lowercase());
        if !seen.insert(dedup_key) {
            continue;
        }

        apps.push(AudioTarget {
            id: format!("app:{serial}"),
            name,
            binary,
        });
    }

    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Some(apps)
}

fn parse_pactl_sink_inputs(raw: Option<&str>) -> Vec<AudioTarget> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut apps = Vec::new();

    for item in items {
        let p = &item["properties"];
        let prop = |k: &str| {
            p.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        if prop("media.role").as_deref() == Some("Notification") {
            continue;
        }

        let binary = prop("application.process.binary");
        let name = prop("application.name")
            .or_else(|| prop("media.name"))
            .or_else(|| binary.clone())
            .unwrap_or_else(|| "Unknown App".to_string());

        let id = if let Some(serial) = prop("object.serial") {
            format!("app:{serial}")
        } else {
            format!("app_name:{name}")
        };

        let dedup_key = (name.to_lowercase(), binary.as_deref().unwrap_or("").to_lowercase());
        if !seen.insert(dedup_key) {
            continue;
        }

        apps.push(AudioTarget { id, name, binary });
    }

    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}

fn parse_pactl_mics(raw: Option<&str>) -> Vec<AudioDevice> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };

    let mut mics = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        if name.is_empty() || name.ends_with(".monitor") {
            continue;
        }
        // Also exclude sources explicitly marked as sink monitors.
        if let Some(mon) = item.get("monitor_source_of").and_then(Value::as_str)
            && !mon.is_empty()
            && mon != "n/a"
        {
            continue;
        }
        if let Some(mon) = item.get("monitor_of_sink").and_then(Value::as_str)
            && !mon.is_empty()
            && mon != "n/a"
        {
            continue;
        }
        let desc = item
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(name)
            .to_string();
        mics.push(AudioDevice {
            id: name.to_string(),
            name: desc,
        });
    }

    // Prefer non-Bluetooth microphones first, then alphabetical.
    mics.sort_by(|a, b| {
        is_bluetooth(&a.id, &a.name)
            .cmp(&is_bluetooth(&b.id, &b.name))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    mics
}

/// Resolves an `"app_name:<name>"` target into a current PipeWire node serial via `pw-dump`.
async fn resolve_app_name_to_serial(app_name: &str) -> Option<String> {
    let raw = run_cmd_stdout("pw-dump", &[]).await?;
    let apps = parse_pw_dump_apps(Some(&raw))?;
    let target_l = app_name.to_lowercase();
    apps.into_iter().find_map(|a| {
        if a.name.to_lowercase() == target_l {
            a.id.strip_prefix("app:").map(str::to_string)
        } else {
            None
        }
    })
}

/// Spawns a live 16 kHz mono s16 PCM capture task using `pw-record`.
///
/// The child process is spawned via `lume_shell_core::tied::spawn` (`PR_SET_PDEATHSIG` +
/// `kill_on_drop(true)`), ensuring no orphaned `pw-record` processes ever remain.
pub fn spawn_channel_capture(
    channel: SpeakerChannel,
    app_target: Option<String>,
    mic_device: Option<String>,
    tx: mpsc::Sender<AudioChunk>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        match channel {
            SpeakerChannel::Me => {
                let target = mic_device
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "default");
                if let Err(err) = run_pw_record(channel, target, false, "plumed-mic", &tx).await {
                    log::warn!("plumed audio (Me): {err}");
                }
            }
            SpeakerChannel::Call => {
                let requested = app_target
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "system");

                let app_serial = match requested {
                    Some(t) if t.starts_with("app:") => t.strip_prefix("app:").map(str::to_string),
                    Some(t) if t.starts_with("app_name:") => {
                        let name = t.strip_prefix("app_name:").unwrap_or("");
                        resolve_app_name_to_serial(name).await
                    }
                    _ => None,
                };

                if let Some(serial) = app_serial {
                    let started = Instant::now();
                    let res = run_pw_record(channel, Some(&serial), true, "plumed-call", &tx).await;
                    let quick_exit = started.elapsed() < Duration::from_secs(2);
                    match res {
                        Ok(chunks_read) if chunks_read > 0 || !quick_exit || tx.is_closed() => {
                            return;
                        }
                        Ok(_) => {
                            log::warn!(
                                "plumed audio (Call): app target {serial} exited quickly with 0 audio; falling back to default sink monitor"
                            );
                        }
                        Err(err) => {
                            log::warn!(
                                "plumed audio (Call): app target {serial} failed ({err}); falling back to default sink monitor"
                            );
                        }
                    }
                }

                if tx.is_closed() {
                    return;
                }
                let monitor = resolve_default_sink_monitor().await;
                let capture_sink = monitor.is_none();
                if let Err(err) = run_pw_record(
                    channel,
                    monitor.as_deref(),
                    capture_sink,
                    "plumed-call",
                    &tx,
                )
                .await
                {
                    log::warn!("plumed audio (Call monitor): {err}");
                }
            }
        }
    })
}

/// Runs `pw-record --rate 16000 --channels 1 --format s16 --raw -` and streams chunks into `tx`.
/// Returns the number of chunks successfully forwarded before exit.
async fn run_pw_record(
    channel: SpeakerChannel,
    target: Option<&str>,
    capture_sink: bool,
    node_name: &str,
    tx: &mpsc::Sender<AudioChunk>,
) -> Result<u64, String> {
    let mut cmd = Command::new("pw-record");
    cmd.args([
        "--rate",
        "16000",
        "--channels",
        "1",
        "--format",
        "s16",
        "--raw",
    ]);
    if let Some(t) = target {
        cmd.args(["--target", t]);
    }
    if capture_sink {
        cmd.args(["-P", "stream.capture.sink=true"]);
    }
    cmd.args(["-P", &format!("node.name={node_name}")]);
    cmd.arg("-");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = lume_shell_core::tied::spawn(cmd)
        .map_err(|e| format!("failed to spawn pw-record: {e}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "pw-record stdout unavailable".to_string())?;

    let mut buf = vec![0u8; CHUNK_BYTES];
    let mut chunks = 0u64;

    loop {
        let mut filled = 0usize;
        while filled < CHUNK_BYTES {
            match stdout.read(&mut buf[filled..]).await {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => {
                    let _ = child.kill().await;
                    return Err(format!("pw-record read error: {e}"));
                }
            }
        }
        if filled < 2 {
            break;
        }

        let sample_count = filled / 2;
        let mut samples = Vec::with_capacity(sample_count);
        for pair in buf[..sample_count * 2].chunks_exact(2) {
            samples.push(i16::from_le_bytes([pair[0], pair[1]]));
        }
        let rms = compute_rms(&samples);
        chunks += 1;

        if tx
            .send(AudioChunk {
                channel,
                samples,
                rms,
            })
            .await
            .is_err()
        {
            let _ = child.kill().await;
            return Ok(chunks);
        }

        if filled < CHUNK_BYTES {
            break;
        }
    }

    let _ = child.wait().await;
    Ok(chunks)
}

/// Active microphone recording session for composer voice dictation.
pub struct DictationRecorder {
    stop_tx: Option<oneshot::Sender<()>>,
    samples: Arc<Mutex<Vec<i16>>>,
    task: tokio::task::JoinHandle<()>,
}

impl DictationRecorder {
    /// Starts capturing 16 kHz mono s16 PCM from the microphone into an in-memory buffer.
    pub fn start(mic_device: Option<String>) -> Self {
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let samples = Arc::new(Mutex::new(Vec::with_capacity(SAMPLE_RATE as usize * 10)));
        let buf_ref = samples.clone();

        let task = tokio::spawn(async move {
            let mut cmd = Command::new("pw-record");
            cmd.args([
                "--rate",
                "16000",
                "--channels",
                "1",
                "--format",
                "s16",
                "--raw",
            ]);
            if let Some(dev) = mic_device
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "default")
            {
                cmd.args(["--target", dev]);
            }
            cmd.args(["-P", "node.name=plumed-dictation", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());

            let Ok(mut child) = lume_shell_core::tied::spawn(cmd) else {
                log::warn!("dictation: failed to spawn pw-record");
                return;
            };
            let Some(mut stdout) = child.stdout.take() else {
                let _ = child.kill().await;
                return;
            };

            let mut chunk = vec![0u8; CHUNK_BYTES];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => {
                        let _ = child.kill().await;
                        break;
                    }
                    read = stdout.read(&mut chunk) => {
                        match read {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let count = n / 2;
                                let mut guard = buf_ref.lock().await;
                                let remaining = MAX_DICTATION_SAMPLES.saturating_sub(guard.len());
                                let take = count.min(remaining);
                                for pair in chunk[..take * 2].chunks_exact(2) {
                                    guard.push(i16::from_le_bytes([pair[0], pair[1]]));
                                }
                                if guard.len() >= MAX_DICTATION_SAMPLES {
                                    let _ = child.kill().await;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        });

        Self {
            stop_tx: Some(stop_tx),
            samples,
            task,
        }
    }

    /// Stops recording and returns the captured PCM samples.
    pub async fn stop(mut self) -> Vec<i16> {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.task.await;
        let guard = self.samples.lock().await;
        guard.clone()
    }

    /// Cancels recording immediately and discards captured audio.
    pub fn cancel(mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_streams_coming_and_going_count() {
        assert!(is_stream_event("Event 'new' on sink-input #412"));
        assert!(is_stream_event("Event 'remove' on source-output #9"));
        assert!(!is_stream_event("Event 'change' on sink-input #412"), "a volume step");
        assert!(!is_stream_event("Event 'new' on client #77"), "pactl itself");
    }

    #[test]
    fn rms_of_silence_and_full_scale() {
        assert_eq!(compute_rms(&[]), 0.0);
        assert_eq!(compute_rms(&[0; 1600]), 0.0);
        let full = compute_rms(&[i16::MAX; 1600]);
        assert!((full - 1.0).abs() < 0.001, "expected ~1.0, got {full}");
    }

    #[test]
    fn parses_pw_dump_and_deduplicates_apps() {
        let json = r#"[
            {
                "id": 42,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "object.serial": 1001,
                        "application.name": "Google Chrome",
                        "application.process.binary": "chrome"
                    }
                }
            },
            {
                "id": 43,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "object.serial": 1002,
                        "application.name": "Google Chrome",
                        "application.process.binary": "chrome"
                    }
                }
            },
            {
                "id": 44,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "media.role": "Notification",
                        "object.serial": 1003,
                        "application.name": "Notify"
                    }
                }
            }
        ]"#;

        let apps = parse_pw_dump_apps(Some(json)).expect("parsed");
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "app:1001");
        assert_eq!(apps[0].name, "Google Chrome");
        assert_eq!(apps[0].binary.as_deref(), Some("chrome"));
    }

    #[test]
    fn parses_mics_excluding_monitors_and_preferring_wired() {
        let json = r#"[
            {"name": "alsa_output.pci.monitor", "description": "Monitor of Speaker"},
            {"name": "bluez_input.AA_BB", "description": "Buds Pro"},
            {"name": "alsa_input.pci", "description": "Built-in Mic"}
        ]"#;
        let mics = parse_pactl_mics(Some(json));
        assert_eq!(mics.len(), 2);
        assert_eq!(mics[0].id, "alsa_input.pci");
        assert_eq!(mics[1].id, "bluez_input.AA_BB");
    }

    fn pid_alive(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| s.rsplit(") ").next().is_some_and(|rest| !rest.starts_with('Z')))
    }

    #[tokio::test]
    async fn run_cmd_stdout_kills_child_on_timeout() {
        let pid_file =
            std::env::temp_dir().join(format!("plumed-audio-timeout-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);
        let pid_arg = pid_file.to_string_lossy().into_owned();

        let res = run_cmd_stdout_timeout(
            "/bin/sh",
            &["-c", "echo $$ >\"$1\"; exec /bin/sleep 30", "_", &pid_arg],
            Duration::from_millis(300),
        )
        .await;
        assert!(res.is_none(), "timed-out command should return None");

        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("child should have written its pid before timing out")
            .trim()
            .parse()
            .expect("valid pid");
        let _ = std::fs::remove_file(&pid_file);

        let start = Instant::now();
        while pid_alive(pid) && start.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let still_alive = pid_alive(pid);
        if still_alive {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
        assert!(!still_alive, "timed-out child {pid} survived timeout");
    }

    const STREAM_EVENTS_PARENT_ENV: &str = "PLUMED_TIED_STREAM_EVENTS_PARENT";

    #[test]
    fn stream_events_parent() {
        if std::env::var_os(STREAM_EVENTS_PARENT_ENV).is_none() {
            return;
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let mut events = StreamEvents::default();
            let _ = events.line().await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
    }

    #[test]
    fn stream_events_child_dies_when_parent_is_sigkilled() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir()
            .join(format!("plumed-stream-events-tied-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin_dir = dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();

        let pid_file = dir.join("pactl.pid");
        let pactl = bin_dir.join("pactl");
        let script = format!(
            "#!/bin/sh\necho $$ >'{}'\necho \"Event 'new' on sink-input #1\"\nexec /bin/sleep 60\n",
            pid_file.display()
        );
        std::fs::write(&pactl, script).unwrap();
        std::fs::set_permissions(&pactl, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut parent = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "audio::tests::stream_events_parent"])
            .env(STREAM_EVENTS_PARENT_ENV, "1")
            .env("PATH", format!("{}:/usr/bin:/bin", bin_dir.display()))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let start = Instant::now();
        let child_pid = loop {
            if let Ok(text) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = text.trim().parse::<u32>()
                && pid_alive(pid)
            {
                break pid;
            }
            if start.elapsed() > Duration::from_secs(5) {
                let _ = parent.kill();
                let _ = parent.wait();
                let _ = std::fs::remove_dir_all(&dir);
                panic!("fake pactl did not start in time");
            }
            std::thread::sleep(Duration::from_millis(20));
        };

        std::thread::sleep(Duration::from_millis(200));
        assert!(pid_alive(child_pid), "pactl child must stay alive while parent lives");

        parent.kill().unwrap(); // SIGKILL
        parent.wait().unwrap();

        let kill_start = Instant::now();
        while pid_alive(child_pid) && kill_start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let still_alive = pid_alive(child_pid);
        if still_alive {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", &child_pid.to_string()])
                .status();
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !still_alive,
            "StreamEvents pactl child {child_pid} survived parent SIGKILL"
        );
    }
}
