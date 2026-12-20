//! Voice dictation engine (services/Voice.qml): records 16 kHz mono s16 WAV
//! via `pw-record`, transcribes on ElevenLabs Scribe via `curl` (API key passed
//! on stdin so it never appears in `/proc/*/cmdline`), and provides clipboard
//! (`wl-copy`) and virtual-keyboard (`wtype`) helpers.
//!
//! No global background task runs while idle: the surface owns a [`Voice`]
//! instance and drives its recording and transcription tasks on demand.

use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::oneshot;

/// Default ISO-639-1 language sent to ElevenLabs Scribe.
pub const DEFAULT_LANGUAGE: &str = "pt";
/// Shorter than this is a double-press, not speech (Voice.qml `_minMs`).
pub const MIN_RECORDING_MS: u64 = 400;
/// Elapsed counter cadence while recording (Voice.qml `tick`).
pub const TICK_INTERVAL: Duration = Duration::from_millis(250);
/// Wait for the overlay surface to unmap before `wtype` injects (VoiceIsland.qml `typeTimer`).
pub const TYPE_DELAY: Duration = Duration::from_millis(100);

const STT_URL: &str = "https://api.elevenlabs.io/v1/speech-to-text";
const NOKEY_MSG: &str =
    "No ElevenLabs API key.\nPut one in ~/.config/mt/elevenlabs.key or export ELEVENLABS_API_KEY.";
const NOAUDIO_MSG: &str =
    "The microphone recorded nothing.\nCheck the default input source (pactl get-default-source).";
const NETWORK_MSG: &str = "Could not reach ElevenLabs (network or timeout).";
const BAD_JSON_MSG: &str = "Could not read the ElevenLabs response.";
const SILENCE_MSG: &str = "Silence: no words recognized.";

static STARTUP_SWEEP: OnceLock<()> = OnceLock::new();
static HAS_TYPER: OnceLock<bool> = OnceLock::new();
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Rec,
    Transcribing,
    Error,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Rec => "rec",
            Self::Transcribing => "transcribing",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecCmd {
    Stop,
    Cancel,
}

/// How the `pw-record` child process exited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecOutcome {
    /// Stopped via SIGINT for transcription; WAV header is closed on disk.
    Stopped,
    /// Cancelled via SIGINT; audio discarded.
    Cancelled,
    /// Exited on its own before a stop/cancel command arrived.
    ExitedUnexpectedly(Option<i32>),
    /// Could not spawn `pw-record`.
    SpawnFailed(String),
}

/// Next step returned by [`Voice::on_rec_finished`].
pub enum RecNext {
    None,
    /// Recording was long enough: run the transcription task.
    Transcribe(TranscribeTask),
    /// Error state is ready to show in the card.
    Ready,
}

/// Async recording session driving `pw-record` as a child process.
pub struct RecTask {
    session_id: u64,
    wav: PathBuf,
    rx: oneshot::Receiver<RecCmd>,
}

impl RecTask {
    pub async fn run(mut self) -> (u64, RecOutcome) {
        // Remove any previous WAV so its inode creation time reflects this turn
        // (system.rs uses the WAV's creation/mtime for the bar pill timer) and a
        // failed spawn cannot reuse stale audio.
        let _ = tokio::fs::remove_file(&self.wav).await;

        let mut record = Command::new("pw-record");
        record
            .args(["--rate", "16000", "--channels", "1", "--format", "s16"])
            .arg(&self.wav)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Tied: the microphone is never left open by a bar that died.
        let mut child = match crate::tied::spawn(record) {
            Ok(child) => child,
            Err(err) => return (self.session_id, RecOutcome::SpawnFailed(err.to_string())),
        };

        let outcome = tokio::select! {
            cmd = &mut self.rx => {
                // SIGINT, never SIGKILL: pw-record only writes the final WAV
                // length header on SIGINT.
                if let Some(pid) = child.id() {
                    send_sigint(pid as libc::pid_t);
                }
                let _ = child.wait().await;
                match cmd {
                    Ok(RecCmd::Stop) => RecOutcome::Stopped,
                    Ok(RecCmd::Cancel) | Err(_) => RecOutcome::Cancelled,
                }
            }
            status = child.wait() => {
                match self.rx.try_recv() {
                    Ok(RecCmd::Cancel) => RecOutcome::Cancelled,
                    Ok(RecCmd::Stop) => RecOutcome::Stopped,
                    Err(_) => RecOutcome::ExitedUnexpectedly(status.ok().and_then(|s| s.code())),
                }
            }
        };

        (self.session_id, outcome)
    }
}

/// Async transcription call to ElevenLabs Scribe via `curl`.
pub struct TranscribeTask {
    session_id: u64,
    wav: PathBuf,
    language: String,
}

impl TranscribeTask {
    pub async fn run(self) -> (u64, Result<String, String>) {
        let res = transcribe_wav(&self.wav, &self.language).await;
        (self.session_id, res)
    }
}

/// Dictation state machine (parity with `services/Voice.qml`).
pub struct Voice {
    phase: Phase,
    elapsed_ms: u64,
    started_at: Option<Instant>,
    text: String,
    error_msg: String,
    language: String,
    has_typer: bool,
    wav: PathBuf,
    session_id: u64,
    rec_tx: Option<oneshot::Sender<RecCmd>>,
}

impl Default for Voice {
    fn default() -> Self {
        Self::new()
    }
}

impl Voice {
    /// Creates the engine, sweeping any orphaned `pw-record` and probing
    /// `wtype` in `PATH` once per process (zero-fork).
    pub fn new() -> Self {
        STARTUP_SWEEP.get_or_init(sweep_orphans);
        let has_typer = *HAS_TYPER.get_or_init(probe_typer);
        Self {
            phase: Phase::Idle,
            elapsed_ms: 0,
            started_at: None,
            text: String::new(),
            error_msg: String::new(),
            language: DEFAULT_LANGUAGE.to_string(),
            has_typer,
            wav: wav_path(),
            session_id: 0,
            rec_tx: None,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Rec | Phase::Transcribing)
    }

    pub fn is_error(&self) -> bool {
        !self.error_msg.is_empty()
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.elapsed_ms
    }

    pub fn elapsed_label(&self) -> String {
        let secs = self.elapsed_ms / 1000;
        format!("{}:{:02}", secs / 60, secs % 60)
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn error_msg(&self) -> &str {
        &self.error_msg
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn set_language(&mut self, code: &str) {
        let code = code.trim();
        if !code.is_empty() {
            self.language = code.to_string();
        }
    }

    pub fn has_typer(&self) -> bool {
        self.has_typer
    }

    pub fn status_line(&self) -> String {
        if self.phase == Phase::Rec {
            format!("rec {}", self.elapsed_label())
        } else {
            self.phase.as_str().to_string()
        }
    }

    /// Updates elapsed recording time on the 250 ms tick.
    pub fn tick(&mut self) {
        if self.phase == Phase::Rec
            && let Some(started) = self.started_at
        {
            self.elapsed_ms = started.elapsed().as_millis() as u64;
        }
    }

    /// First press starts recording, second stops and transcribes; inert while
    /// transcribing so an upload already in flight is not lost.
    pub fn toggle(&mut self) -> Option<RecTask> {
        match self.phase {
            Phase::Rec => {
                self.stop();
                None
            }
            Phase::Idle | Phase::Error => self.start(),
            Phase::Transcribing => None,
        }
    }

    /// Starts recording to `$XDG_RUNTIME_DIR/lume-voice.wav`.
    pub fn start(&mut self) -> Option<RecTask> {
        if self.busy() {
            return None;
        }
        self.text.clear();
        self.error_msg.clear();
        self.elapsed_ms = 0;
        self.started_at = Some(Instant::now());
        self.phase = Phase::Rec;
        self.session_id = self.session_id.wrapping_add(1);
        let (tx, rx) = oneshot::channel();
        self.rec_tx = Some(tx);
        Some(RecTask { session_id: self.session_id, wav: self.wav.clone(), rx })
    }

    /// Sends SIGINT to `pw-record`; transcription begins once the child exits.
    pub fn stop(&mut self) {
        if self.phase != Phase::Rec {
            return;
        }
        if let Some(started) = self.started_at {
            self.elapsed_ms = started.elapsed().as_millis() as u64;
        }
        self.phase = Phase::Transcribing;
        if let Some(tx) = self.rec_tx.take() {
            let _ = tx.send(RecCmd::Stop);
        }
    }

    /// Aborts an active recording and discards its audio.
    pub fn cancel(&mut self) {
        if self.phase == Phase::Rec
            && let Some(tx) = self.rec_tx.take()
        {
            let _ = tx.send(RecCmd::Cancel);
        }
        self.phase = Phase::Idle;
        self.elapsed_ms = 0;
        self.started_at = None;
    }

    /// Clears text/error state after the review card closes.
    pub fn clear(&mut self) {
        self.text.clear();
        self.error_msg.clear();
        self.phase = Phase::Idle;
        self.elapsed_ms = 0;
        self.started_at = None;
    }

    /// Handles `RecTask::run` completion; starts transcription only after the
    /// child has exited and the recording lasted at least [`MIN_RECORDING_MS`].
    pub fn on_rec_finished(&mut self, session_id: u64, outcome: RecOutcome) -> RecNext {
        if session_id != self.session_id {
            return RecNext::None;
        }
        self.rec_tx = None;

        match outcome {
            RecOutcome::Cancelled => RecNext::None,
            RecOutcome::Stopped => self.finish_into_transcribe(session_id),
            RecOutcome::ExitedUnexpectedly(_) => {
                if self.phase == Phase::Transcribing {
                    self.finish_into_transcribe(session_id)
                } else if self.phase == Phase::Rec {
                    self.phase = Phase::Idle;
                    self.elapsed_ms = 0;
                    self.started_at = None;
                    RecNext::None
                } else {
                    RecNext::None
                }
            }
            RecOutcome::SpawnFailed(err) => {
                self.fail(format!("Failed to start pw-record: {err}"));
                RecNext::Ready
            }
        }
    }

    fn finish_into_transcribe(&mut self, session_id: u64) -> RecNext {
        if self.phase != Phase::Transcribing {
            return RecNext::None;
        }
        if self.elapsed_ms < MIN_RECORDING_MS {
            self.phase = Phase::Idle;
            self.elapsed_ms = 0;
            self.started_at = None;
            return RecNext::None;
        }
        RecNext::Transcribe(TranscribeTask {
            session_id,
            wav: self.wav.clone(),
            language: self.language.clone(),
        })
    }

    /// Applies the transcription outcome. Returns `true` when the review card
    /// should open (with either recognized text or an error message).
    pub fn on_transcribed(&mut self, session_id: u64, result: Result<String, String>) -> bool {
        if session_id != self.session_id || self.phase != Phase::Transcribing {
            return false;
        }
        match result {
            Ok(text) => {
                self.text = text;
                self.error_msg.clear();
                self.phase = Phase::Idle;
                self.elapsed_ms = 0;
                self.started_at = None;
                true
            }
            Err(err) => {
                self.fail(err);
                true
            }
        }
    }

    fn fail(&mut self, msg: String) {
        self.error_msg = msg;
        self.phase = Phase::Error;
        self.elapsed_ms = 0;
        self.started_at = None;
    }
}

/// Path to the dictation WAV (`$XDG_RUNTIME_DIR/lume-voice.wav`), shared with
/// `system.rs` so the bar pill detects an active recording.
pub fn wav_path() -> PathBuf {
    runtime_dir().join("lume-voice.wav")
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// Scans `/proc` without forking for orphaned `pw-record` processes (ppid 1)
/// whose cmdline has our exact WAV path as an argument, and sends them SIGINT.
pub fn sweep_orphans() {
    let wav = wav_path();
    let wav_bytes = wav.as_os_str().as_encoded_bytes();
    let Ok(entries) = std::fs::read_dir("/proc") else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else { continue };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<libc::pid_t>() else { continue };
        if pid <= 1 {
            continue;
        }
        let dir = entry.path();
        let Ok(stat) = std::fs::read_to_string(dir.join("stat")) else { continue };
        let Some((comm, ppid)) = parse_stat_comm_ppid(&stat) else { continue };
        if comm != "pw-record" || ppid != 1 {
            continue;
        }
        let Ok(cmdline) = std::fs::read(dir.join("cmdline")) else { continue };
        if cmdline_has_arg(&cmdline, wav_bytes) {
            log::info!("voice: sweeping orphaned pw-record pid {pid}");
            send_sigint(pid);
        }
    }
}

/// Checks whether `wtype` is an executable file in `PATH` (zero-fork).
pub fn probe_typer() -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    find_executable_in_paths("wtype", std::env::split_paths(&path))
}

/// Copies `text` to the Wayland clipboard via `wl-copy` detached in `app.slice`
/// so the resident clipboard daemon never inherits `lume-ui.slice`.
pub async fn copy_to_clipboard(text: String) {
    copy_to_clipboard_with("wl-copy", &text).await;
}

async fn copy_to_clipboard_with(program: &str, text: &str) {
    if let Err(err) = crate::detached::run(program, &[], text.as_bytes()).await {
        log::warn!("voice: failed to spawn {program}: {err}");
    }
}

/// Waits for the overlay to unmap and types `text` into the focused window via
/// `wtype -` (stdin, avoiding CLI flag parsing or argument-list exposure).
pub async fn type_into_focused(text: String) {
    tokio::time::sleep(TYPE_DELAY).await;
    let Ok(mut child) = Command::new("wtype")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        log::warn!("voice: failed to spawn wtype");
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    let _ = child.wait().await;
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn create_temp_body_file() -> std::io::Result<TempFile> {
    let dir = runtime_dir();
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("lume-voice-body-{pid}-{seq}.tmp"));
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
            Ok(_) => return Ok(TempFile(path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "failed to allocate temp file"))
}

async fn read_api_key() -> Option<String> {
    if let Ok(val) = std::env::var("ELEVENLABS_API_KEY") {
        let key = strip_crlf(&val);
        if !key.is_empty() {
            return Some(key);
        }
    }
    let home = std::env::var_os("HOME")?;
    let path = PathBuf::from(home).join(".config/mt/elevenlabs.key");
    let raw = tokio::fs::read_to_string(path).await.ok()?;
    let key = strip_crlf(&raw);
    (!key.is_empty()).then_some(key)
}

fn strip_crlf(s: &str) -> String {
    s.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

async fn transcribe_wav(wav: &Path, lang: &str) -> Result<String, String> {
    match tokio::fs::metadata(wav).await {
        Ok(meta) if meta.len() > 0 => {}
        _ => return Err(NOAUDIO_MSG.to_string()),
    }

    let Some(key) = read_api_key().await else {
        return Err(NOKEY_MSG.to_string());
    };

    let tmp = create_temp_body_file().map_err(|_| NETWORK_MSG.to_string())?;

    // Header is fed via `-H @-` on stdin so the API key never appears in
    // `/proc/*/cmdline`. Keep `STT_URL` as an explicit argument so `system.rs`
    // recognizes the in-flight upload for the bar pill.
    let mut child = Command::new("curl")
        .args(["-sS", "--max-time", "120", "-o"])
        .arg(&tmp.0)
        .args(["-w", "%{http_code}", "-X", "POST", STT_URL, "-H", "@-", "-F"])
        .arg(format!("file=@{}", wav.display()))
        .args(["-F", "model_id=scribe_v2", "-F"])
        .arg(format!("language_code={lang}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| NETWORK_MSG.to_string())?;

    if let Some(mut stdin) = child.stdin.take() {
        let header = format!("xi-api-key: {key}\n");
        let _ = stdin.write_all(header.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }

    let output = child.wait_with_output().await.map_err(|_| NETWORK_MSG.to_string())?;
    let code = String::from_utf8_lossy(&output.stdout).trim().parse::<u16>().unwrap_or(0);
    let body = tokio::fs::read_to_string(&tmp.0).await.unwrap_or_default();
    drop(tmp);

    consume_response(code, &body)
}

/// Maps an ElevenLabs HTTP status + body to recognized text or the exact QML
/// error string (`Voice.qml` `_consume`).
fn consume_response(code: u16, body: &str) -> Result<String, String> {
    if code == 0 {
        return Err(NETWORK_MSG.to_string());
    }
    if code == 401 || code == 403 {
        return Err(format!(
            "ElevenLabs key rejected (HTTP {code}).\nGenerate another one at elevenlabs.io → API Keys."
        ));
    }
    if code != 200 {
        fn non_empty_str(v: Option<&serde_json::Value>) -> Option<&str> {
            v.and_then(|v| v.as_str()).filter(|s| !s.is_empty())
        }
        let detail = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|j| {
                non_empty_str(j.get("detail").and_then(|d| d.get("message")))
                    .or_else(|| non_empty_str(j.get("detail").and_then(|d| d.get("status"))))
                    .or_else(|| non_empty_str(j.get("message")))
                    .map(str::to_string)
            })
            .unwrap_or_default();
        return Err(if detail.is_empty() {
            format!("ElevenLabs returned HTTP {code}.")
        } else {
            format!("ElevenLabs returned HTTP {code}:\n{detail}")
        });
    }

    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(body) else {
        return Err(BAD_JSON_MSG.to_string());
    };
    let text = parsed.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
    if text.is_empty() {
        return Err(SILENCE_MSG.to_string());
    }
    Ok(text.to_string())
}

fn parse_stat_comm_ppid(stat: &str) -> Option<(&str, i32)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = &stat[open + 1..close];
    let rest = stat.get(close + 1..)?;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let ppid: i32 = fields.next()?.parse().ok()?;
    Some((comm, ppid))
}

fn cmdline_has_arg(cmdline: &[u8], arg: &[u8]) -> bool {
    cmdline.split(|&b| b == 0).any(|a| a == arg)
}

fn find_executable_in_paths(bin: &str, dirs: impl Iterator<Item = PathBuf>) -> bool {
    for dir in dirs {
        let candidate = dir.join(bin);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
            && meta.permissions().mode() & 0o111 != 0
        {
            return true;
        }
    }
    false
}

fn send_sigint(pid: libc::pid_t) {
    if pid > 0 {
        // SAFETY: sending SIGINT to a single positive PID; ESRCH is ignored.
        unsafe {
            libc::kill(pid, libc::SIGINT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stat_comm_and_ppid() {
        assert_eq!(parse_stat_comm_ppid("12345 (pw-record) S 1 12345 12345 0 -1"), Some(("pw-record", 1)));
        assert_eq!(parse_stat_comm_ppid("99 (weird (name)) R 42 99"), Some(("weird (name)", 42)));
        assert_eq!(parse_stat_comm_ppid("broken"), None);
    }

    #[test]
    fn matches_exact_cmdline_arg() {
        let cmd = b"pw-record\0--rate\016000\0/run/user/1000/lume-voice.wav\0";
        assert!(cmdline_has_arg(cmd, b"/run/user/1000/lume-voice.wav"));
        assert!(!cmdline_has_arg(cmd, b"/run/user/1000/lume-voice.wav2"));
        assert!(!cmdline_has_arg(cmd, b"lume-voice.wav"));
    }

    #[test]
    fn maps_elevenlabs_responses_like_qml() {
        assert_eq!(consume_response(0, ""), Err(NETWORK_MSG.to_string()));
        assert_eq!(
            consume_response(401, "{}"),
            Err("ElevenLabs key rejected (HTTP 401).\nGenerate another one at elevenlabs.io → API Keys.".to_string())
        );
        assert_eq!(
            consume_response(403, ""),
            Err("ElevenLabs key rejected (HTTP 403).\nGenerate another one at elevenlabs.io → API Keys.".to_string())
        );
        assert_eq!(
            consume_response(429, r#"{"detail":{"message":"quota exceeded","status":"quota"}}"#),
            Err("ElevenLabs returned HTTP 429:\nquota exceeded".to_string())
        );
        assert_eq!(
            consume_response(429, r#"{"detail":{"status":"rate_limited"}}"#),
            Err("ElevenLabs returned HTTP 429:\nrate_limited".to_string())
        );
        assert_eq!(
            consume_response(500, r#"{"message":"server boom"}"#),
            Err("ElevenLabs returned HTTP 500:\nserver boom".to_string())
        );
        assert_eq!(
            consume_response(502, "<html>bad gateway</html>"),
            Err("ElevenLabs returned HTTP 502.".to_string())
        );
        assert_eq!(consume_response(200, "not json"), Err(BAD_JSON_MSG.to_string()));
        assert_eq!(consume_response(200, r#"{"text":"   "}"#), Err(SILENCE_MSG.to_string()));
        assert_eq!(consume_response(200, r#"{"text":"  Olá mundo  "}"#), Ok("Olá mundo".to_string()));
    }

    #[tokio::test]
    async fn copy_to_clipboard_runs_in_app_slice() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-voice-wl-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.txt");
        let fake = dir.join("fake-wl-copy");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\ncat > '{out}'\nprintf '\\n' >> '{out}'\ncat /proc/self/cgroup >> '{out}'\n",
                out = out.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        copy_to_clipboard_with(&fake.to_string_lossy(), "dictated").await;
        let rec = std::fs::read_to_string(&out).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(rec.starts_with("dictated\n"), "unexpected clipboard payload: {rec:?}");
        if crate::detached::has_user_manager() {
            assert!(rec.contains("/app.slice/"), "voice wl-copy not in app.slice: {rec:?}");
            assert!(!rec.contains("/lume-ui.slice/"), "voice wl-copy leaked into lume-ui.slice: {rec:?}");
        }
    }
}
