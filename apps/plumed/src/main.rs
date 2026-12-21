// SPDX-License-Identifier: GPL-3.0-or-later
//! `plumed` — Headless meeting-copilot daemon for Plume on LumeOS.
//!
//! Serves JSON-lines IPC on `$XDG_RUNTIME_DIR/plumed.sock` for multiple concurrent
//! UI/CLI clients, orchestrating dual PipeWire capture, cloud STT streaming,
//! window/grim screen vision, multimodal streaming LLMs, prompt queueing,
//! composer voice dictation, and Markdown session export.

mod audio;
mod llm;
mod store;
mod stt;
mod vision;

use std::collections::VecDeque;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Local;
use lume_shell_core::capture::Capturer;
use plume_core::config::{PlumeConfig, ResolvedSecrets, resolve_secrets};
use plume_core::paths;
use plume_core::prompts::{
    compose_user_message_with_playbooks, format_transcript_context, preset_prompt,
    summary_json_prompt, system_prompt,
};
use plume_core::protocol::{ClientCommand, ServerEvent};
use plume_core::types::{
    ActionItem, AudioDevice, AudioTarget, ChatRole, ChatTurn, DaemonSnapshot, DictationPhase,
    PlaybookRef, QueuedPrompt, QuickPreset, SpeakerChannel, SttProvider, SummaryNote,
    TranscriptEntry,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, broadcast, mpsc};

use crate::audio::{AudioChunk, DictationRecorder, SAMPLE_RATE, meter_level};
use crate::llm::{ImageAttachment, LlmChunk, LlmMessage, LlmRequest};
use crate::store::SessionRecord;
use crate::stt::{SttChannelConfig, SttEvent, encode_wav_16k_mono_i16};

const MAX_HISTORY_TURNS: usize = 16;
const MIN_DICTATION_SAMPLES: usize = (SAMPLE_RATE as usize * 400) / 1000; // 400 ms
const MAX_PLAYBOOKS: usize = 5;
const MAX_PLAYBOOK_BYTES: usize = 24_000;
const MAX_PLAYBOOK_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MEETING_APP_PATTERNS: &[&str] = &[
    "chrome", "chromium", "helium", "brave", "firefox", "zoom", "teams", "slack", "discord",
    "meet", "webex", "obs",
];

/// A prompt waiting in the Pyxis-style send queue.
#[derive(Debug, Clone)]
struct PendingPrompt {
    id: u64,
    display_text: String,
    llm_prompt: String,
    preview: String,
    include_screen: bool,
}

impl PendingPrompt {
    fn to_queued(&self) -> QueuedPrompt {
        QueuedPrompt {
            id: self.id,
            preview: self.preview.clone(),
            include_screen: self.include_screen,
        }
    }
}

struct ActiveLlmRun {
    run_id: u64,
    turn_id: u64,
    handle: tokio::task::JoinHandle<()>,
}

/// Aborts the wrapped task whenever this guard drops (including on cancellation
/// of the owning task via `JoinHandle::abort`).
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct ListeningHandles {
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for ListeningHandles {
    fn drop(&mut self) {
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

enum DaemonMsg {
    Command {
        cmd: ClientCommand,
        reply_tx: mpsc::Sender<ServerEvent>,
        subscribed_flag: Arc<AtomicBool>,
    },
    Stt {
        listen_gen: u64,
        event: SttEvent,
    },
    AudioLevels {
        listen_gen: u64,
        mic: f32,
        app: f32,
    },
    LlmNotice {
        run_id: u64,
        message: String,
        is_error: bool,
    },
    LlmDelta {
        run_id: u64,
        turn_id: u64,
        delta: String,
    },
    LlmDone {
        run_id: u64,
        turn_id: u64,
    },
    LlmError {
        run_id: u64,
        turn_id: u64,
        message: String,
    },
    DictationFinished {
        dictation_gen: u64,
        result: Result<String, String>,
    },
    SummaryFinished {
        summary_gen: u64,
        result: Result<String, String>,
    },
    MeetingPollApps(Vec<AudioTarget>),
    Shutdown,
}

struct DaemonState {
    session_id: String,
    config: PlumeConfig,
    secrets: ResolvedSecrets,
    pyxis_hub_reachable: bool,
    apps: Vec<AudioTarget>,
    mics: Vec<AudioDevice>,
    listening: bool,
    listening_started_ms: Option<u64>,
    is_listening: Arc<AtomicBool>,
    app_target: Option<String>,
    mic_device: Option<String>,
    listen_handles: Option<ListeningHandles>,
    listen_gen: u64,
    transcript: Vec<TranscriptEntry>,
    next_transcript_id: u64,
    partial_me: String,
    partial_call: String,
    turns: Vec<ChatTurn>,
    next_turn_id: u64,
    queued: VecDeque<PendingPrompt>,
    next_queue_id: u64,
    active_llm: Option<ActiveLlmRun>,
    next_llm_run_id: u64,
    dictation: DictationPhase,
    dictation_recorder: Option<DictationRecorder>,
    dictation_gen: u64,
    summary: SummaryNote,
    next_action_item_id: u64,
    summary_gen: u64,
    active_summary_task: Option<tokio::task::JoinHandle<()>>,
    playbooks: Vec<(PlaybookRef, String)>,
    available_models: Vec<plume_core::ModelOption>,
    detected_meeting_app: Option<AudioTarget>,
    dismissed_app_id: Option<String>,
    meeting_watcher: Option<tokio::task::JoinHandle<()>>,
    capturer: Option<Capturer>,
    client: reqwest::Client,
    broadcast_tx: broadcast::Sender<ServerEvent>,
    daemon_tx: mpsc::Sender<DaemonMsg>,
}

impl DaemonState {
    async fn init(
        broadcast_tx: broadcast::Sender<ServerEvent>,
        daemon_tx: mpsc::Sender<DaemonMsg>,
    ) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("plumed/0.1")
            .build()
            .expect("reqwest client");

        let mut config = PlumeConfig::load();
        let secrets = resolve_secrets();
        let pyxis_hub_reachable = probe_pyxis_hub(&client, &config.pyxis_hub_url).await;

        let available_models = llm::discover_available_models(
            &client,
            &config.pyxis_hub_url,
            pyxis_hub_reachable,
            &secrets,
        )
        .await;

        let best_llm = secrets.pick_best_llm(
            config.llm_provider,
            config.engine_source,
            pyxis_hub_reachable,
        );
        let stale_model = matches!(
            config.llm_model.as_str(),
            "" | "claude-sonnet-4-6"
                | "claude-opus-4-6"
                | "claude-haiku-4-5"
                | "claude-sonnet-4-5"
                | "gemini-2.5-flash"
                | "gemini-2.5-pro"
                | "gemini-2.5-flash-lite"
        );
        if best_llm != config.llm_provider {
            log::info!(
                "auto-selected LLM provider {:?} (configured {:?} lacks credentials)",
                best_llm,
                config.llm_provider
            );
            config.llm_provider = best_llm;
            config.engine_source = best_llm.source();
            config.llm_model = available_models
                .iter()
                .find(|m| m.provider == best_llm)
                .map(|m| m.id.clone())
                .unwrap_or_else(|| best_llm.default_model().to_string());
            let _ = config.save();
        } else if stale_model {
            config.llm_model = available_models
                .iter()
                .find(|m| m.provider == config.llm_provider)
                .map(|m| m.id.clone())
                .unwrap_or_else(|| config.llm_provider.default_model().to_string());
            let _ = config.save();
        }

        let best_stt = secrets.pick_best_stt(config.stt_provider, pyxis_hub_reachable);
        if best_stt != config.stt_provider {
            log::info!(
                "auto-selected STT provider {:?} (configured {:?} lacks credentials)",
                best_stt,
                config.stt_provider
            );
            config.stt_provider = best_stt;
        }

        let (apps, mics) = audio::list_audio_targets().await;
        let detected_meeting_app = find_meeting_app(&apps, None);
        let playbooks = load_startup_playbooks(&config.playbook_paths);
        let capturer = Capturer::new();
        if capturer.is_some() {
            log::info!("window capturer ready (ext-image-copy-capture or hyprland-toplevel-export)");
        } else {
            log::info!("window capture unavailable; vision will use grim fallback");
        }

        let is_listening = Arc::new(AtomicBool::new(false));
        let watcher_listening = is_listening.clone();
        let watcher_tx = daemon_tx.clone();
        let meeting_watcher = tokio::spawn(async move {
            let mut streams = audio::StreamEvents::default();
            // A call may be under way already.
            tokio::time::sleep(Duration::from_secs(5)).await;
            loop {
                if !watcher_listening.load(Ordering::Acquire) {
                    let (apps, _mics) = audio::list_audio_targets().await;
                    if watcher_tx
                        .send(DaemonMsg::MeetingPollApps(apps))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                streams.changed().await;
            }
        });

        let session_id = Local::now().format("%Y%m%d-%H%M%S").to_string();
        log::info!(
            "plumed ready: session={} llm={:?} ({}) stt={:?} pyxis_hub={} playbooks={} secrets={:?}",
            session_id,
            config.llm_provider,
            config.llm_model,
            config.stt_provider,
            pyxis_hub_reachable,
            playbooks.len(),
            secrets
        );

        Self {
            session_id,
            config,
            secrets,
            pyxis_hub_reachable,
            apps,
            mics,
            listening: false,
            listening_started_ms: None,
            is_listening,
            app_target: Some("system".to_string()),
            mic_device: Some("default".to_string()),
            listen_handles: None,
            listen_gen: 0,
            transcript: Vec::new(),
            next_transcript_id: 1,
            partial_me: String::new(),
            partial_call: String::new(),
            turns: Vec::new(),
            next_turn_id: 1,
            queued: VecDeque::new(),
            next_queue_id: 1,
            active_llm: None,
            next_llm_run_id: 1,
            dictation: DictationPhase::Idle,
            dictation_recorder: None,
            dictation_gen: 0,
            summary: SummaryNote::default(),
            next_action_item_id: 1,
            summary_gen: 0,
            active_summary_task: None,
            playbooks,
            available_models,
            detected_meeting_app,
            dismissed_app_id: None,
            meeting_watcher: Some(meeting_watcher),
            capturer,
            client,
            broadcast_tx,
            daemon_tx,
        }
    }

    fn playbook_refs(&self) -> Vec<PlaybookRef> {
        self.playbooks.iter().map(|(r, _)| r.clone()).collect()
    }

    fn playbook_pairs(&self) -> Vec<(String, String)> {
        self.playbooks
            .iter()
            .map(|(r, content)| (r.name.clone(), content.clone()))
            .collect()
    }

    fn snapshot(&self) -> DaemonSnapshot {
        DaemonSnapshot {
            session_id: self.session_id.clone(),
            listening: self.listening,
            listening_started_ms: self.listening_started_ms,
            app_target: self.app_target.clone(),
            mic_device: self.mic_device.clone(),
            stt_provider: self.config.stt_provider,
            engine_source: self.config.engine_source,
            llm_provider: self.config.llm_provider,
            llm_model: self.config.llm_model.clone(),
            llm_effort: self.config.llm_effort,
            mcp_enabled: self.config.mcp_enabled,
            available_models: self.available_models.clone(),
            mode: self.config.mode,
            language: self.config.language.clone(),
            transcript: self.transcript.clone(),
            partial_me: self.partial_me.clone(),
            partial_call: self.partial_call.clone(),
            turns: self.turns.clone(),
            queued: self.queued.iter().map(PendingPrompt::to_queued).collect(),
            dictation: self.dictation,
            providers: self.secrets.status(self.pyxis_hub_reachable),
            apps: self.apps.clone(),
            mics: self.mics.clone(),
            summary: self.summary.clone(),
            playbooks: self.playbook_refs(),
            detected_meeting_app: self.detected_meeting_app.clone(),
        }
    }

    fn session_record(&self) -> SessionRecord {
        SessionRecord {
            session_id: self.session_id.clone(),
            mode: self.config.mode,
            language: self.config.language.clone(),
            llm_provider: self.config.llm_provider,
            llm_model: self.config.llm_model.clone(),
            stt_provider: self.config.stt_provider,
            transcript: self.transcript.clone(),
            turns: self.turns.clone(),
            summary: self.summary.clone(),
        }
    }

    fn auto_save_snapshot(&self) {
        let record = self.session_record();
        tokio::task::spawn_blocking(move || {
            if let Err(err) = store::save_snapshot(&record) {
                log::warn!("auto-save session snapshot failed: {err}");
            }
        });
    }

    fn emit(&self, event: ServerEvent) {
        let _ = self.broadcast_tx.send(event);
    }

    fn emit_config_changed(&self) {
        self.emit(ServerEvent::ConfigChanged {
            engine_source: self.config.engine_source,
            llm_provider: self.config.llm_provider,
            llm_model: self.config.llm_model.clone(),
            llm_effort: self.config.llm_effort,
            mcp_enabled: self.config.mcp_enabled,
            stt_provider: self.config.stt_provider,
            mode: self.config.mode,
            language: self.config.language.clone(),
        });
    }

    fn emit_queue_changed(&self) {
        let queued = self.queued.iter().map(PendingPrompt::to_queued).collect();
        self.emit(ServerEvent::QueueChanged { queued });
    }

    async fn refresh_providers(&mut self) {
        self.secrets = resolve_secrets();
        self.pyxis_hub_reachable = probe_pyxis_hub(&self.client, &self.config.pyxis_hub_url).await;
        self.emit(ServerEvent::ProvidersStatus(
            self.secrets.status(self.pyxis_hub_reachable),
        ));
    }

    async fn handle_command(
        &mut self,
        cmd: ClientCommand,
        reply_tx: mpsc::Sender<ServerEvent>,
        subscribed_flag: Arc<AtomicBool>,
    ) {
        match cmd {
            ClientCommand::Subscribe => {
                subscribed_flag.store(true, Ordering::Release);
                let _ = reply_tx
                    .send(ServerEvent::Snapshot(Box::new(self.snapshot())))
                    .await;
            }
            ClientCommand::GetState => {
                let _ = reply_tx
                    .send(ServerEvent::Snapshot(Box::new(self.snapshot())))
                    .await;
            }
            ClientCommand::ListAudioTargets => {
                let (apps, mics) = audio::list_audio_targets().await;
                self.apps = apps.clone();
                self.mics = mics.clone();
                self.emit(ServerEvent::AudioTargets { apps, mics });
            }
            ClientCommand::StartListening {
                app_target,
                mic_device,
                stt_provider,
            } => {
                self.start_listening(app_target, mic_device, stt_provider)
                    .await;
            }
            ClientCommand::StopListening => {
                self.stop_listening();
            }
            ClientCommand::ClearTranscript => {
                self.transcript.clear();
                self.partial_me.clear();
                self.partial_call.clear();
                self.emit(ServerEvent::TranscriptCleared);
                self.auto_save_snapshot();
            }
            ClientCommand::Ask {
                prompt,
                include_screen,
                preset,
                send_now,
            } => {
                self.handle_ask(prompt, include_screen, preset, send_now);
            }
            ClientCommand::QuickAction {
                preset,
                include_screen,
                send_now,
            } => {
                let with_screen = include_screen || preset.default_include_screen();
                let display = preset.label().to_string();
                let llm_prompt = preset_prompt(preset).to_string();
                self.enqueue_or_dispatch(display, llm_prompt, with_screen, send_now);
            }
            ClientCommand::SendQueuedNow => {
                self.send_queued_now();
            }
            ClientCommand::ClearQueue => {
                if !self.queued.is_empty() {
                    self.queued.clear();
                    self.emit_queue_changed();
                }
            }
            ClientCommand::StopGeneration => {
                self.abort_active_llm("Stopped");
            }
            ClientCommand::ClearChat => {
                self.abort_active_llm("Cleared");
                self.turns.clear();
                if !self.queued.is_empty() {
                    self.queued.clear();
                    self.emit_queue_changed();
                }
                self.emit(ServerEvent::ChatCleared);
                self.auto_save_snapshot();
            }
            ClientCommand::SetEngineSource { source } => {
                self.refresh_providers().await;
                self.config.engine_source = source;
                if self.config.llm_provider.source() != source {
                    let fallback = plume_core::LlmProvider::for_source(source)[0];
                    let picked = self.secrets.pick_best_llm(
                        fallback,
                        source,
                        self.pyxis_hub_reachable,
                    );
                    let next_provider = if picked.source() == source {
                        picked
                    } else {
                        fallback
                    };
                    self.config.llm_provider = next_provider;
                    self.config.llm_model = self
                        .available_models
                        .iter()
                        .find(|m| m.provider == next_provider)
                        .map(|m| m.id.clone())
                        .unwrap_or_else(|| next_provider.default_model().to_string());
                }
                if let Err(err) = self.config.save() {
                    log::warn!("failed to save config: {err}");
                }
                self.emit_config_changed();
            }
            ClientCommand::SetLlmProvider { provider, model } => {
                self.refresh_providers().await;
                self.config.engine_source = provider.source();
                self.config.llm_provider = provider;
                self.config.llm_model = model
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| provider.default_model().to_string());
                if let Err(err) = self.config.save() {
                    log::warn!("failed to save config: {err}");
                }
                self.emit_config_changed();
                if !self.secrets.has_llm(provider, self.pyxis_hub_reachable) {
                    self.emit(ServerEvent::Notice {
                        message: format!(
                            "{} has no configured credentials yet.",
                            provider.label()
                        ),
                        is_error: true,
                    });
                }
            }
            ClientCommand::SetLlmEffort { effort } => {
                self.config.llm_effort = effort;
                if let Err(err) = self.config.save() {
                    log::warn!("failed to save config: {err}");
                }
                self.emit_config_changed();
            }
            ClientCommand::SetMcpEnabled { enabled } => {
                self.config.mcp_enabled = enabled;
                if let Err(err) = self.config.save() {
                    log::warn!("failed to save config: {err}");
                }
                self.emit_config_changed();
            }
            ClientCommand::SetSttProvider { provider } => {
                self.refresh_providers().await;
                self.config.stt_provider = provider;
                if let Err(err) = self.config.save() {
                    log::warn!("failed to save config: {err}");
                }
                self.emit_config_changed();
                if self.listening {
                    let app = self.app_target.clone();
                    let mic = self.mic_device.clone();
                    self.start_listening(app, mic, Some(provider)).await;
                }
            }
            ClientCommand::SetMode { mode } => {
                self.config.mode = mode;
                if let Err(err) = self.config.save() {
                    log::warn!("failed to save config: {err}");
                }
                self.emit_config_changed();
            }
            ClientCommand::SetLanguage { language } => {
                let cleaned = language.trim();
                if !cleaned.is_empty() {
                    self.config.language = cleaned.to_string();
                    if let Err(err) = self.config.save() {
                        log::warn!("failed to save config: {err}");
                    }
                    self.emit_config_changed();
                }
            }
            ClientCommand::DictateStart => {
                self.start_dictation();
            }
            ClientCommand::DictateStop => {
                self.stop_dictation().await;
            }
            ClientCommand::DictateCancel => {
                self.cancel_dictation();
            }
            ClientCommand::ExportSession => {
                let record = self.session_record();
                match tokio::task::spawn_blocking(move || store::export_session(&record)).await {
                    Ok(Ok(path)) => {
                        self.emit(ServerEvent::SessionExported {
                            path: path.display().to_string(),
                        });
                    }
                    Ok(Err(err)) => {
                        self.emit(ServerEvent::Notice {
                            message: format!("Failed to export session: {err}"),
                            is_error: true,
                        });
                    }
                    Err(err) => {
                        self.emit(ServerEvent::Notice {
                            message: format!("Export task failed: {err}"),
                            is_error: true,
                        });
                    }
                }
            }
            ClientCommand::GenerateSummary => {
                self.generate_summary();
            }
            ClientCommand::ToggleActionItem { id } => {
                self.toggle_action_item(id);
            }
            ClientCommand::AttachPlaybook { path } => {
                self.attach_playbook(path);
            }
            ClientCommand::RemovePlaybook { path } => {
                self.remove_playbook(path);
            }
            ClientCommand::DismissMeetingDetect => {
                self.dismiss_meeting_detect();
            }
        }
    }

    async fn start_listening(
        &mut self,
        app_target: Option<String>,
        mic_device: Option<String>,
        stt_provider: Option<SttProvider>,
    ) {
        self.stop_listening_quiet();
        self.refresh_providers().await;

        if let Some(target) = app_target {
            self.app_target = Some(target);
        }
        if let Some(mic) = mic_device {
            self.mic_device = Some(mic);
        }
        if let Some(provider) = stt_provider {
            self.config.stt_provider = provider;
            let _ = self.config.save();
            self.emit_config_changed();
        }

        self.listen_gen = self.listen_gen.wrapping_add(1);
        let listen_gen = self.listen_gen;

        let (chunk_tx, mut chunk_rx) = mpsc::channel::<AudioChunk>(64);
        let (me_pcm_tx, me_pcm_rx) = mpsc::channel::<Vec<i16>>(64);
        let (call_pcm_tx, call_pcm_rx) = mpsc::channel::<Vec<i16>>(64);
        let (stt_ev_tx, mut stt_ev_rx) = mpsc::channel::<SttEvent>(128);

        let me_cap = audio::spawn_channel_capture(
            SpeakerChannel::Me,
            None,
            self.mic_device.clone(),
            chunk_tx.clone(),
        );
        let call_cap = audio::spawn_channel_capture(
            SpeakerChannel::Call,
            self.app_target.clone(),
            None,
            chunk_tx,
        );

        let levels = Arc::new(Mutex::new((0.0f32, 0.0f32)));
        let levels_writer = levels.clone();
        let router_task = tokio::spawn(async move {
            while let Some(chunk) = chunk_rx.recv().await {
                let lvl = meter_level(chunk.rms);
                {
                    let mut guard = levels_writer.lock().await;
                    match chunk.channel {
                        SpeakerChannel::Me => guard.0 = lvl,
                        SpeakerChannel::Call => guard.1 = lvl,
                    }
                }
                match chunk.channel {
                    SpeakerChannel::Me => {
                        let _ = me_pcm_tx.try_send(chunk.samples);
                    }
                    SpeakerChannel::Call => {
                        let _ = call_pcm_tx.try_send(chunk.samples);
                    }
                }
            }
        });

        let levels_reader = levels.clone();
        let daemon_tx_lvl = self.daemon_tx.clone();
        let level_task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(100));
            loop {
                ticker.tick().await;
                let (mic, app) = {
                    let mut guard = levels_reader.lock().await;
                    let cur = *guard;
                    // Gentle decay if a stream momentarily pauses.
                    guard.0 *= 0.65;
                    guard.1 *= 0.65;
                    cur
                };
                if daemon_tx_lvl
                    .send(DaemonMsg::AudioLevels {
                        listen_gen,
                        mic,
                        app,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        let me_cfg = SttChannelConfig {
            channel: SpeakerChannel::Me,
            provider: self.config.stt_provider,
            language: self.config.language.clone(),
            pyxis_hub_url: self.config.pyxis_hub_url.clone(),
            pyxis_hub_reachable: self.pyxis_hub_reachable,
            secrets: self.secrets.clone(),
        };
        let call_cfg = SttChannelConfig {
            channel: SpeakerChannel::Call,
            ..me_cfg.clone()
        };

        let me_stt = tokio::spawn(stt::run_stt_channel(
            self.client.clone(),
            me_cfg,
            me_pcm_rx,
            stt_ev_tx.clone(),
        ));
        let call_stt = tokio::spawn(stt::run_stt_channel(
            self.client.clone(),
            call_cfg,
            call_pcm_rx,
            stt_ev_tx,
        ));

        let daemon_tx_stt = self.daemon_tx.clone();
        let stt_forward_task = tokio::spawn(async move {
            while let Some(event) = stt_ev_rx.recv().await {
                if daemon_tx_stt
                    .send(DaemonMsg::Stt { listen_gen, event })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        self.listen_handles = Some(ListeningHandles {
            tasks: vec![
                me_cap,
                call_cap,
                router_task,
                level_task,
                me_stt,
                call_stt,
                stt_forward_task,
            ],
        });
        self.listening = true;
        self.is_listening.store(true, Ordering::Release);
        self.listening_started_ms = Some(now_ms());
        self.partial_me.clear();
        self.partial_call.clear();

        if self.detected_meeting_app.take().is_some() {
            self.emit(ServerEvent::MeetingDetected { app: None });
        }

        self.emit(ServerEvent::ListeningChanged {
            active: true,
            started_ms: self.listening_started_ms,
            app_target: self.app_target.clone(),
            mic_device: self.mic_device.clone(),
            stt_provider: self.config.stt_provider,
        });
    }

    fn stop_listening_quiet(&mut self) {
        self.listen_gen = self.listen_gen.wrapping_add(1);
        self.listen_handles = None;
        self.listening = false;
        self.is_listening.store(false, Ordering::Release);
        self.listening_started_ms = None;
        self.partial_me.clear();
        self.partial_call.clear();
    }

    fn stop_listening(&mut self) {
        self.stop_listening_quiet();
        self.emit(ServerEvent::AudioLevels { mic: 0.0, app: 0.0 });
        self.emit(ServerEvent::ListeningChanged {
            active: false,
            started_ms: None,
            app_target: self.app_target.clone(),
            mic_device: self.mic_device.clone(),
            stt_provider: self.config.stt_provider,
        });
    }

    fn handle_stt_event(&mut self, listen_gen: u64, event: SttEvent) {
        if listen_gen != self.listen_gen || !self.listening {
            return;
        }
        match event {
            SttEvent::Partial { channel, text } => {
                match channel {
                    SpeakerChannel::Me => self.partial_me = text.clone(),
                    SpeakerChannel::Call => self.partial_call = text.clone(),
                }
                self.emit(ServerEvent::TranscriptPartial { channel, text });
            }
            SttEvent::Final { channel, text } => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return;
                }
                match channel {
                    SpeakerChannel::Me => self.partial_me.clear(),
                    SpeakerChannel::Call => self.partial_call.clear(),
                }
                self.emit(ServerEvent::TranscriptPartial {
                    channel,
                    text: String::new(),
                });
                let entry = TranscriptEntry {
                    id: self.next_transcript_id,
                    ts_ms: now_ms(),
                    channel,
                    text: trimmed.to_string(),
                };
                self.next_transcript_id += 1;
                self.transcript.push(entry.clone());
                self.emit(ServerEvent::TranscriptFinal(entry));
                self.auto_save_snapshot();
            }
            SttEvent::Notice { message, is_error } => {
                self.emit(ServerEvent::Notice { message, is_error });
            }
        }
    }

    fn handle_ask(
        &mut self,
        prompt: String,
        include_screen: bool,
        preset: Option<QuickPreset>,
        send_now: bool,
    ) {
        let trimmed = prompt.trim();
        let (display, llm_prompt, with_screen) = if trimmed.is_empty() {
            let Some(p) = preset else {
                return;
            };
            (
                p.label().to_string(),
                preset_prompt(p).to_string(),
                include_screen || p.default_include_screen(),
            )
        } else {
            let with_screen =
                include_screen || preset.is_some_and(QuickPreset::default_include_screen);
            (trimmed.to_string(), trimmed.to_string(), with_screen)
        };

        self.enqueue_or_dispatch(display, llm_prompt, with_screen, send_now);
    }

    fn enqueue_or_dispatch(
        &mut self,
        display_text: String,
        llm_prompt: String,
        include_screen: bool,
        send_now: bool,
    ) {
        let preview = make_preview(&display_text);
        let item = PendingPrompt {
            id: self.next_queue_id,
            display_text,
            llm_prompt,
            preview,
            include_screen,
        };
        self.next_queue_id += 1;

        if self.active_llm.is_some() {
            if send_now {
                self.abort_active_llm("Interrupted");
                self.dispatch_prompt(item);
            } else {
                self.queued.push_back(item);
                self.emit_queue_changed();
            }
        } else {
            self.dispatch_prompt(item);
        }
    }

    fn send_queued_now(&mut self) {
        if self.queued.is_empty() {
            return;
        }
        self.abort_active_llm("Interrupted");

        let items: Vec<PendingPrompt> = self.queued.drain(..).collect();
        self.emit_queue_changed();

        let combined = if items.len() == 1 {
            items.into_iter().next().unwrap()
        } else {
            let display_text = items
                .iter()
                .map(|i| i.display_text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            let llm_prompt = items
                .iter()
                .map(|i| i.llm_prompt.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            let include_screen = items.iter().any(|i| i.include_screen);
            let preview = make_preview(&display_text);
            PendingPrompt {
                id: self.next_queue_id,
                display_text,
                llm_prompt,
                preview,
                include_screen,
            }
        };
        self.next_queue_id += 1;
        self.dispatch_prompt(combined);
    }

    fn abort_active_llm(&mut self, note: &str) {
        let Some(run) = self.active_llm.take() else {
            return;
        };
        run.handle.abort();
        if let Some(turn) = self.turns.iter_mut().find(|t| t.id == run.turn_id) {
            turn.streaming = false;
            turn.note = Some(note.to_string());
        }
        self.emit(ServerEvent::ChatDone {
            turn_id: run.turn_id,
            note: Some(note.to_string()),
        });
    }

    fn dispatch_prompt(&mut self, pending: PendingPrompt) {
        // Build history from previous completed turns before adding the new turns.
        let mut history: Vec<LlmMessage> = self
            .turns
            .iter()
            .filter(|t| !t.streaming && !t.failed && !t.text.trim().is_empty())
            .rev()
            .take(MAX_HISTORY_TURNS)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|t| LlmMessage {
                role: t.role,
                text: t.text.clone(),
                image: None,
            })
            .collect();

        let transcript_ctx = format_transcript_context(
            &self.transcript,
            &self.partial_me,
            &self.partial_call,
            now_ms(),
            self.config.transcript_window_minutes,
            self.config.transcript_max_chars,
        );
        let playbooks = self.playbook_pairs();
        let composed_user =
            compose_user_message_with_playbooks(&pending.llm_prompt, &transcript_ctx, &playbooks);

        let user_turn = ChatTurn {
            id: self.next_turn_id,
            role: ChatRole::User,
            text: pending.display_text.clone(),
            has_screen: pending.include_screen,
            streaming: false,
            failed: false,
            note: None,
        };
        self.next_turn_id += 1;

        let assistant_turn_id = self.next_turn_id;
        let assistant_turn = ChatTurn {
            id: assistant_turn_id,
            role: ChatRole::Assistant,
            text: String::new(),
            has_screen: false,
            streaming: true,
            failed: false,
            note: None,
        };
        self.next_turn_id += 1;

        self.turns.push(user_turn.clone());
        self.turns.push(assistant_turn.clone());
        self.emit(ServerEvent::ChatTurnAdded(user_turn));
        self.emit(ServerEvent::ChatTurnAdded(assistant_turn));

        let run_id = self.next_llm_run_id;
        self.next_llm_run_id += 1;

        let provider = self.config.llm_provider;
        let effort = self.config.llm_effort;
        let model = if self.config.llm_model.trim().is_empty() {
            provider.default_model().to_string()
        } else {
            self.config.llm_model.clone()
        };
        let sys_prompt = system_prompt(self.config.mode, &self.config.language);
        let pyxis_hub_url = self.config.pyxis_hub_url.clone();
        let mcp_enabled = self.config.mcp_enabled;
        let include_screen = pending.include_screen;
        let capturer = self.capturer.clone();
        let client = self.client.clone();
        let secrets = self.secrets.clone();
        let daemon_tx = self.daemon_tx.clone();

        let handle = tokio::spawn(async move {
            let image = if include_screen {
                match vision::capture_active_screen(capturer.as_ref()).await {
                    Ok((mime, base64)) => Some(ImageAttachment { mime, base64 }),
                    Err(err) => {
                        let _ = daemon_tx
                            .send(DaemonMsg::LlmNotice {
                                run_id,
                                message: format!(
                                    "Screen capture failed ({err}); continuing without screenshot."
                                ),
                                is_error: true,
                            })
                            .await;
                        None
                    }
                }
            } else {
                None
            };

            history.push(LlmMessage {
                role: ChatRole::User,
                text: composed_user,
                image,
            });

            let req = LlmRequest {
                provider,
                model,
                effort,
                system_prompt: sys_prompt,
                messages: history,
                pyxis_hub_url,
                mcp_enabled,
            };

            run_prompt_stream(
                client,
                req,
                secrets,
                daemon_tx,
                run_id,
                assistant_turn_id,
            )
            .await;
        });

        self.active_llm = Some(ActiveLlmRun {
            run_id,
            turn_id: assistant_turn_id,
            handle,
        });
    }

    fn dispatch_next_queued_if_any(&mut self) {
        if self.active_llm.is_some() {
            return;
        }
        if let Some(next) = self.queued.pop_front() {
            self.emit_queue_changed();
            self.dispatch_prompt(next);
        }
    }

    fn start_dictation(&mut self) {
        if matches!(
            self.dictation,
            DictationPhase::Recording | DictationPhase::Transcribing
        ) {
            return;
        }
        self.dictation_gen = self.dictation_gen.wrapping_add(1);
        self.dictation_recorder = Some(DictationRecorder::start(self.mic_device.clone()));
        self.dictation = DictationPhase::Recording;
        self.emit(ServerEvent::DictationChanged {
            phase: DictationPhase::Recording,
            text: None,
            error: None,
        });
    }

    async fn stop_dictation(&mut self) {
        if self.dictation != DictationPhase::Recording {
            return;
        }
        let Some(recorder) = self.dictation_recorder.take() else {
            self.dictation = DictationPhase::Idle;
            self.emit(ServerEvent::DictationChanged {
                phase: DictationPhase::Idle,
                text: None,
                error: None,
            });
            return;
        };

        let samples = recorder.stop().await;
        if samples.len() < MIN_DICTATION_SAMPLES {
            self.dictation = DictationPhase::Idle;
            self.emit(ServerEvent::DictationChanged {
                phase: DictationPhase::Idle,
                text: None,
                error: None,
            });
            return;
        }

        self.dictation = DictationPhase::Transcribing;
        self.emit(ServerEvent::DictationChanged {
            phase: DictationPhase::Transcribing,
            text: None,
            error: None,
        });

        self.refresh_providers().await;

        let dictation_gen = self.dictation_gen;
        let wav = encode_wav_16k_mono_i16(&samples);
        let client = self.client.clone();
        let language = self.config.language.clone();
        let hub_url = self.config.pyxis_hub_url.clone();
        let hub_reachable = self.pyxis_hub_reachable;
        let secrets = self.secrets.clone();
        let daemon_tx = self.daemon_tx.clone();

        tokio::spawn(async move {
            let result =
                stt::transcribe_clip(&client, wav, &language, &hub_url, hub_reachable, &secrets)
                    .await;
            let _ = daemon_tx
                .send(DaemonMsg::DictationFinished {
                    dictation_gen,
                    result,
                })
                .await;
        });
    }

    fn cancel_dictation(&mut self) {
        self.dictation_gen = self.dictation_gen.wrapping_add(1);
        if let Some(rec) = self.dictation_recorder.take() {
            rec.cancel();
        }
        self.dictation = DictationPhase::Idle;
        self.emit(ServerEvent::DictationChanged {
            phase: DictationPhase::Idle,
            text: None,
            error: None,
        });
    }

    fn generate_summary(&mut self) {
        let has_transcript = !self.transcript.is_empty()
            || !self.partial_me.trim().is_empty()
            || !self.partial_call.trim().is_empty();
        let has_chat = self
            .turns
            .iter()
            .any(|t| !t.failed && !t.text.trim().is_empty());

        if !has_transcript && !has_chat {
            self.emit(ServerEvent::Notice {
                message: "No transcript or conversation yet to summarize".to_string(),
                is_error: false,
            });
            return;
        }

        if let Some(prev) = self.active_summary_task.take() {
            prev.abort();
        }
        self.summary_gen = self.summary_gen.wrapping_add(1);
        let summary_gen = self.summary_gen;

        self.summary.generating = true;
        self.emit(ServerEvent::SummaryUpdated(self.summary.clone()));

        let now = now_ms();
        let mut transcript_ctx = format_transcript_context(
            &self.transcript,
            &self.partial_me,
            &self.partial_call,
            now,
            self.config.transcript_window_minutes,
            self.config.transcript_max_chars,
        );
        if transcript_ctx.is_empty() && has_transcript {
            transcript_ctx = format_transcript_context(
                &self.transcript,
                &self.partial_me,
                &self.partial_call,
                now,
                60 * 24,
                self.config.transcript_max_chars,
            );
        }

        let chat_lines: Vec<String> = self
            .turns
            .iter()
            .filter(|t| !t.streaming && !t.failed && !t.text.trim().is_empty())
            .rev()
            .take(MAX_HISTORY_TURNS)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|t| {
                let speaker = match t.role {
                    ChatRole::User => "You",
                    ChatRole::Assistant => "Plume",
                };
                format!("{speaker}: {}", t.text.trim())
            })
            .collect();

        let json_instruction = summary_json_prompt(&self.config.language);
        let user_prompt = if chat_lines.is_empty() {
            json_instruction
        } else {
            format!(
                "<copilot_conversation>\n{}\n</copilot_conversation>\n\n{}",
                chat_lines.join("\n\n"),
                json_instruction
            )
        };

        let playbooks = self.playbook_pairs();
        let composed_user =
            compose_user_message_with_playbooks(&user_prompt, &transcript_ctx, &playbooks);

        let provider = self.config.llm_provider;
        let effort = self.config.llm_effort;
        let model = if self.config.llm_model.trim().is_empty() {
            provider.default_model().to_string()
        } else {
            self.config.llm_model.clone()
        };
        let sys_prompt = "You are Plume, an executive meeting note-taker. Return ONLY a valid JSON object matching the requested schema, with no markdown fences and no extra commentary.".to_string();

        let req = LlmRequest {
            provider,
            model,
            effort,
            system_prompt: sys_prompt,
            messages: vec![LlmMessage {
                role: ChatRole::User,
                text: composed_user,
                image: None,
            }],
            pyxis_hub_url: self.config.pyxis_hub_url.clone(),
            mcp_enabled: false,
        };

        let client = self.client.clone();
        let secrets = self.secrets.clone();
        let daemon_tx = self.daemon_tx.clone();

        let handle = tokio::spawn(async move {
            let (chunk_tx, mut chunk_rx) = mpsc::channel::<LlmChunk>(128);
            let stream_task = tokio::spawn(llm::stream_completion(client, req, secrets, chunk_tx));

            let mut collected = String::new();
            let mut err_msg: Option<String> = None;
            while let Some(chunk) = chunk_rx.recv().await {
                match chunk {
                    LlmChunk::Delta(delta) => collected.push_str(&delta),
                    LlmChunk::Done => break,
                    LlmChunk::Error(err) => {
                        err_msg = Some(err);
                        break;
                    }
                }
            }
            stream_task.abort();

            let result = match err_msg {
                Some(err) => Err(err),
                None => Ok(collected),
            };
            let _ = daemon_tx
                .send(DaemonMsg::SummaryFinished {
                    summary_gen,
                    result,
                })
                .await;
        });

        self.active_summary_task = Some(handle);
    }

    fn toggle_action_item(&mut self, id: u64) {
        if let Some(item) = self.summary.action_items.iter_mut().find(|i| i.id == id) {
            item.done = !item.done;
            self.emit(ServerEvent::SummaryUpdated(self.summary.clone()));
            self.auto_save_snapshot();
        }
    }

    fn attach_playbook(&mut self, path: String) {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            self.emit(ServerEvent::Notice {
                message: "Playbook path cannot be empty.".to_string(),
                is_error: true,
            });
            return;
        }

        let (pb_ref, content) = match load_playbook_file(trimmed) {
            Ok(loaded) => loaded,
            Err(err) => {
                self.emit(ServerEvent::Notice {
                    message: format!("Failed to attach playbook: {err}"),
                    is_error: true,
                });
                return;
            }
        };

        let action_verb = if let Some(existing) = self
            .playbooks
            .iter_mut()
            .find(|(r, _)| r.path == pb_ref.path)
        {
            *existing = (pb_ref.clone(), content);
            "Reloaded"
        } else {
            if self.playbooks.len() >= MAX_PLAYBOOKS {
                self.emit(ServerEvent::Notice {
                    message: format!(
                        "Maximum of {MAX_PLAYBOOKS} playbooks attached. Remove one first."
                    ),
                    is_error: true,
                });
                return;
            }
            self.playbooks.push((pb_ref.clone(), content));
            "Attached"
        };

        self.config.playbook_paths = self.playbooks.iter().map(|(r, _)| r.path.clone()).collect();
        if let Err(err) = self.config.save() {
            log::warn!("failed to save config after playbook attach: {err}");
        }

        self.emit(ServerEvent::PlaybooksChanged {
            playbooks: self.playbook_refs(),
        });
        self.emit(ServerEvent::Notice {
            message: format!(
                "{action_verb} playbook: {} ({} chars)",
                pb_ref.name, pb_ref.chars
            ),
            is_error: false,
        });
    }

    fn remove_playbook(&mut self, path: String) {
        let trimmed = path.trim();
        let expanded = expand_tilde(trimmed);
        let canonical = std::fs::canonicalize(&expanded).unwrap_or(expanded);
        let canonical_str = canonical.display().to_string();

        self.playbooks
            .retain(|(r, _)| r.path != trimmed && r.path != canonical_str);

        self.config.playbook_paths = self.playbooks.iter().map(|(r, _)| r.path.clone()).collect();
        if let Err(err) = self.config.save() {
            log::warn!("failed to save config after playbook remove: {err}");
        }

        self.emit(ServerEvent::PlaybooksChanged {
            playbooks: self.playbook_refs(),
        });
    }

    fn dismiss_meeting_detect(&mut self) {
        if let Some(app) = self.detected_meeting_app.take() {
            self.dismissed_app_id = Some(app.id);
        }
        self.emit(ServerEvent::MeetingDetected { app: None });
    }

    fn handle_meeting_poll(&mut self, apps: Vec<AudioTarget>) {
        if self.listening {
            return;
        }
        if let Some(ref dismissed_id) = self.dismissed_app_id
            && !apps.iter().any(|a| a.id == *dismissed_id)
        {
            self.dismissed_app_id = None;
        }

        let found = find_meeting_app(&apps, self.dismissed_app_id.as_deref());
        if found != self.detected_meeting_app {
            self.detected_meeting_app = found.clone();
            self.emit(ServerEvent::MeetingDetected { app: found });
        }
    }

    async fn run(mut self, mut rx: mpsc::Receiver<DaemonMsg>) {
        while let Some(msg) = rx.recv().await {
            match msg {
                DaemonMsg::Command {
                    cmd,
                    reply_tx,
                    subscribed_flag,
                } => {
                    self.handle_command(cmd, reply_tx, subscribed_flag).await;
                }
                DaemonMsg::Stt { listen_gen, event } => {
                    self.handle_stt_event(listen_gen, event);
                }
                DaemonMsg::AudioLevels {
                    listen_gen,
                    mic,
                    app,
                } => {
                    if listen_gen == self.listen_gen && self.listening {
                        self.emit(ServerEvent::AudioLevels { mic, app });
                    }
                }
                DaemonMsg::LlmNotice {
                    run_id,
                    message,
                    is_error,
                } => {
                    if self.active_llm.as_ref().is_some_and(|r| r.run_id == run_id) {
                        self.emit(ServerEvent::Notice { message, is_error });
                    }
                }
                DaemonMsg::LlmDelta {
                    run_id,
                    turn_id,
                    delta,
                } => {
                    if self.active_llm.as_ref().is_some_and(|r| r.run_id == run_id) {
                        if let Some(turn) = self.turns.iter_mut().find(|t| t.id == turn_id) {
                            turn.text.push_str(&delta);
                        }
                        self.emit(ServerEvent::ChatDelta { turn_id, delta });
                    }
                }
                DaemonMsg::LlmDone { run_id, turn_id } => {
                    if self.active_llm.as_ref().is_some_and(|r| r.run_id == run_id) {
                        self.active_llm = None;
                        if let Some(turn) = self.turns.iter_mut().find(|t| t.id == turn_id) {
                            turn.streaming = false;
                        }
                        self.emit(ServerEvent::ChatDone {
                            turn_id,
                            note: None,
                        });
                        self.auto_save_snapshot();
                        self.dispatch_next_queued_if_any();
                    }
                }
                DaemonMsg::LlmError {
                    run_id,
                    turn_id,
                    message,
                } => {
                    if self.active_llm.as_ref().is_some_and(|r| r.run_id == run_id) {
                        self.active_llm = None;
                        if let Some(turn) = self.turns.iter_mut().find(|t| t.id == turn_id) {
                            turn.streaming = false;
                            turn.failed = true;
                            turn.note = Some(message.clone());
                        }
                        self.emit(ServerEvent::ChatError {
                            turn_id: Some(turn_id),
                            message,
                        });
                        self.auto_save_snapshot();
                        self.dispatch_next_queued_if_any();
                    }
                }
                DaemonMsg::DictationFinished {
                    dictation_gen,
                    result,
                } => {
                    if dictation_gen != self.dictation_gen {
                        continue;
                    }
                    match result {
                        Ok(text) => {
                            self.dictation = DictationPhase::Idle;
                            self.emit(ServerEvent::DictationChanged {
                                phase: DictationPhase::Idle,
                                text: Some(text),
                                error: None,
                            });
                        }
                        Err(err) => {
                            self.dictation = DictationPhase::Error;
                            self.emit(ServerEvent::DictationChanged {
                                phase: DictationPhase::Error,
                                text: None,
                                error: Some(err),
                            });
                        }
                    }
                }
                DaemonMsg::SummaryFinished {
                    summary_gen,
                    result,
                } => {
                    if summary_gen != self.summary_gen {
                        continue;
                    }
                    self.active_summary_task = None;
                    match result {
                        Ok(raw) => {
                            self.summary = parse_summary_response(
                                &raw,
                                &mut self.next_action_item_id,
                                now_ms(),
                            );
                            self.emit(ServerEvent::SummaryUpdated(self.summary.clone()));
                            self.auto_save_snapshot();
                        }
                        Err(err) => {
                            self.summary.generating = false;
                            self.emit(ServerEvent::SummaryUpdated(self.summary.clone()));
                            self.emit(ServerEvent::Notice {
                                message: format!("Summary generation failed: {err}"),
                                is_error: true,
                            });
                        }
                    }
                }
                DaemonMsg::MeetingPollApps(apps) => {
                    self.handle_meeting_poll(apps);
                }
                DaemonMsg::Shutdown => {
                    self.stop_listening_quiet();
                    if let Some(watcher) = self.meeting_watcher.take() {
                        watcher.abort();
                    }
                    if let Some(summary_task) = self.active_summary_task.take() {
                        summary_task.abort();
                    }
                    if let Some(run) = self.active_llm.take() {
                        run.handle.abort();
                    }
                    if let Some(rec) = self.dictation_recorder.take() {
                        rec.cancel();
                    }
                    break;
                }
            }
        }
    }
}

fn make_preview(text: &str) -> String {
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let max_chars = 72;
    if single_line.chars().count() <= max_chars {
        single_line
    } else {
        let mut s: String = single_line.chars().take(max_chars - 1).collect();
        s.push('…');
        s
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_meeting_app(app: &AudioTarget) -> bool {
    if app.id == "system" {
        return false;
    }
    let name_l = app.name.to_lowercase();
    let bin_l = app.binary.as_deref().unwrap_or("").to_lowercase();
    MEETING_APP_PATTERNS
        .iter()
        .any(|pat| name_l.contains(pat) || bin_l.contains(pat))
}

fn find_meeting_app(apps: &[AudioTarget], dismissed_id: Option<&str>) -> Option<AudioTarget> {
    apps.iter()
        .find(|app| is_meeting_app(app) && dismissed_id != Some(app.id.as_str()))
        .cloned()
}

fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        paths::user_home()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        paths::user_home().join(rest)
    } else {
        PathBuf::from(trimmed)
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn load_playbook_file(raw_path: &str) -> Result<(PlaybookRef, String), String> {
    let expanded = expand_tilde(raw_path);
    let meta = std::fs::metadata(&expanded)
        .map_err(|e| format!("cannot access '{}': {e}", expanded.display()))?;
    if !meta.is_file() {
        return Err(format!("'{}' is not a regular file", expanded.display()));
    }
    if meta.len() > MAX_PLAYBOOK_FILE_BYTES {
        return Err(format!(
            "'{}' is too large ({} bytes)",
            expanded.display(),
            meta.len()
        ));
    }
    let canonical = std::fs::canonicalize(&expanded).unwrap_or(expanded);
    let raw = std::fs::read_to_string(&canonical)
        .map_err(|e| format!("cannot read UTF-8 file '{}': {e}", canonical.display()))?;
    let capped = truncate_utf8_bytes(&raw, MAX_PLAYBOOK_BYTES);
    let path_str = canonical.display().to_string();
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&path_str)
        .to_string();
    let chars = capped.chars().count();
    Ok((
        PlaybookRef {
            path: path_str,
            name,
            chars,
        },
        capped,
    ))
}

fn load_startup_playbooks(paths_cfg: &[String]) -> Vec<(PlaybookRef, String)> {
    let mut loaded: Vec<(PlaybookRef, String)> = Vec::new();
    for raw_path in paths_cfg {
        if loaded.len() >= MAX_PLAYBOOKS {
            break;
        }
        match load_playbook_file(raw_path) {
            Ok((pb_ref, content)) => {
                if loaded.iter().any(|(existing, _)| existing.path == pb_ref.path) {
                    continue;
                }
                loaded.push((pb_ref, content));
            }
            Err(err) => {
                log::warn!("skipping configured playbook '{raw_path}': {err}");
            }
        }
    }
    loaded
}

fn strip_code_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    let Some(after_open) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let after_header = match after_open.find('\n') {
        Some(nl) => &after_open[nl + 1..],
        None => return trimmed,
    };
    let body = after_header.trim_end();
    body.strip_suffix("```").unwrap_or(body).trim()
}

fn parse_summary_json_object(
    candidate: &str,
    next_action_item_id: &mut u64,
    updated_ms: u64,
) -> Option<SummaryNote> {
    let value: serde_json::Value = serde_json::from_str(candidate).ok()?;
    let obj = value.as_object()?;
    if !obj.contains_key("key_decisions")
        && !obj.contains_key("action_items")
        && !obj.contains_key("followup_email")
    {
        return None;
    }

    let key_decisions = obj
        .get("key_decisions")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut action_items = Vec::new();
    if let Some(arr) = obj
        .get("action_items")
        .and_then(serde_json::Value::as_array)
    {
        for entry in arr {
            let (text, done) = match entry {
                serde_json::Value::String(s) => (s.trim().to_string(), false),
                serde_json::Value::Object(map) => {
                    let base = map
                        .get("text")
                        .or_else(|| map.get("task"))
                        .or_else(|| map.get("item"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("")
                        .trim();
                    let owner = map
                        .get("owner")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|o| !o.is_empty());
                    let done = map
                        .get("done")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    let formatted = match (owner, base.is_empty()) {
                        (Some(o), false) if !base.starts_with(o) => format!("{o}: {base}"),
                        _ => base.to_string(),
                    };
                    (formatted, done)
                }
                _ => continue,
            };
            if text.is_empty() {
                continue;
            }
            let id = *next_action_item_id;
            *next_action_item_id = next_action_item_id.saturating_add(1);
            action_items.push(ActionItem { id, text, done });
        }
    }

    let followup_email = obj
        .get("followup_email")
        .and_then(serde_json::Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    Some(SummaryNote {
        key_decisions,
        action_items,
        followup_email,
        updated_ms,
        generating: false,
    })
}

fn parse_summary_response(
    raw: &str,
    next_action_item_id: &mut u64,
    updated_ms: u64,
) -> SummaryNote {
    let cleaned = strip_code_fences(raw);
    if let Some(parsed) = parse_summary_json_object(cleaned, next_action_item_id, updated_ms) {
        return parsed;
    }
    if let (Some(start), Some(end)) = (cleaned.find('{'), cleaned.rfind('}'))
        && start < end
        && let Some(parsed) =
            parse_summary_json_object(&cleaned[start..=end], next_action_item_id, updated_ms)
    {
        return parsed;
    }

    SummaryNote {
        key_decisions: Vec::new(),
        action_items: Vec::new(),
        followup_email: cleaned.to_string(),
        updated_ms,
        generating: false,
    }
}

async fn probe_pyxis_hub(client: &reqwest::Client, hub_url: &str) -> bool {
    let base = hub_url.trim_end_matches('/');
    if base.is_empty() {
        return false;
    }
    let url = format!("{base}/api/apps");
    match client
        .get(&url)
        .timeout(Duration::from_millis(500))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

async fn handle_client(
    stream: UnixStream,
    daemon_tx: mpsc::Sender<DaemonMsg>,
    broadcast_tx: broadcast::Sender<ServerEvent>,
) {
    let (read_half, mut write_half) = stream.into_split();
    let (direct_tx, mut direct_rx) = mpsc::channel::<ServerEvent>(32);
    let mut broadcast_rx = broadcast_tx.subscribe();
    let subscribed = Arc::new(AtomicBool::new(false));
    let subscribed_writer = subscribed.clone();

    let writer = tokio::spawn(async move {
        loop {
            let ev = tokio::select! {
                biased;
                direct = direct_rx.recv() => match direct {
                    Some(e) => e,
                    None => break,
                },
                bcast = broadcast_rx.recv() => match bcast {
                    Ok(e) => {
                        if !subscribed_writer.load(Ordering::Acquire) {
                            continue;
                        }
                        e
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        log::debug!("plumed client lagged by {skipped} events");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            };

            let Ok(mut line) = serde_json::to_string(&ev) else {
                continue;
            };
            line.push('\n');
            if write_half.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    let mut lines = BufReader::new(read_half).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<ClientCommand>(trimmed) {
            Ok(cmd) => {
                if daemon_tx
                    .send(DaemonMsg::Command {
                        cmd,
                        reply_tx: direct_tx.clone(),
                        subscribed_flag: subscribed.clone(),
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Err(err) => {
                let _ = direct_tx
                    .send(ServerEvent::Notice {
                        message: format!("Invalid command JSON: {err}"),
                        is_error: true,
                    })
                    .await;
            }
        }
    }

    drop(direct_tx);
    let _ = writer.await;
}

async fn vision_test(out: &str) -> i32 {
    use base64::Engine as _;
    let capturer = Capturer::new();
    match vision::capture_active_screen(capturer.as_ref()).await {
        Ok((mime, b64)) => match base64::engine::general_purpose::STANDARD.decode(b64) {
            Ok(bytes) => match std::fs::write(out, &bytes) {
                Ok(()) => {
                    println!("{mime} {} bytes -> {out}", bytes.len());
                    0
                }
                Err(err) => {
                    eprintln!("write {out}: {err}");
                    1
                }
            },
            Err(err) => {
                eprintln!("bad base64: {err}");
                1
            }
        },
        Err(err) => {
            eprintln!("capture failed: {err}");
            1
        }
    }
}

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // `plumed vision-test <out.jpg>`: one screen capture as the LLM would get it, then exit.
    if std::env::args().nth(1).as_deref() == Some("vision-test") {
        let Some(out) = std::env::args().nth(2) else {
            eprintln!("usage: plumed vision-test <out.jpg>");
            std::process::exit(2);
        };
        std::process::exit(vision_test(&out).await);
    }

    let sock_path = paths::daemon_socket_path();
    if let Some(parent) = sock_path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        log::error!("failed to create socket parent dir {}: {err}", parent.display());
        std::process::exit(1);
    }
    // One daemon: a second one took the socket over and both stayed, each
    // watching and recording on its own.
    let lock_path = sock_path.with_extension("lock");
    let lock = match std::fs::File::create(&lock_path) {
        Ok(lock) => lock,
        Err(err) => {
            log::error!("failed to create {}: {err}", lock_path.display());
            std::process::exit(1);
        }
    };
    if let Err(std::fs::TryLockError::WouldBlock) = lock.try_lock() {
        log::info!("plumed is already running");
        return;
    }
    if sock_path.exists() {
        let _ = std::fs::remove_file(&sock_path);
    }

    let listener = match UnixListener::bind(&sock_path) {
        Ok(l) => l,
        Err(err) => {
            log::error!("failed to bind {}: {err}", sock_path.display());
            std::process::exit(1);
        }
    };
    let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
    log::info!("plumed listening on {}", sock_path.display());

    let (broadcast_tx, _) = broadcast::channel::<ServerEvent>(512);
    let (daemon_tx, daemon_rx) = mpsc::channel::<DaemonMsg>(256);

    let state = DaemonState::init(broadcast_tx.clone(), daemon_tx.clone()).await;
    let actor = tokio::spawn(state.run(daemon_rx));

    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();

    loop {
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _addr)) => {
                        let dtx = daemon_tx.clone();
                        let btx = broadcast_tx.clone();
                        tokio::spawn(handle_client(stream, dtx, btx));
                    }
                    Err(err) => {
                        log::warn!("socket accept error: {err}");
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                log::info!("plumed received SIGINT, shutting down");
                break;
            }
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                log::info!("plumed received SIGTERM, shutting down");
                break;
            }
        }
    }

    let _ = daemon_tx.send(DaemonMsg::Shutdown).await;
    let _ = actor.await;
    let _ = std::fs::remove_file(&sock_path);
}

/// Runs a single prompt's LLM stream and forwards chunks to the daemon loop,
/// aborting the inner `stream_completion` task if this task is cancelled.
async fn run_prompt_stream(
    client: reqwest::Client,
    req: LlmRequest,
    secrets: ResolvedSecrets,
    daemon_tx: mpsc::Sender<DaemonMsg>,
    run_id: u64,
    assistant_turn_id: u64,
) {
    let (chunk_tx, mut chunk_rx) = mpsc::channel::<LlmChunk>(128);
    let stream_task = AbortOnDrop(tokio::spawn(llm::stream_completion(
        client, req, secrets, chunk_tx,
    )));

    let mut terminal_sent = false;
    while let Some(chunk) = chunk_rx.recv().await {
        match chunk {
            LlmChunk::Delta(delta) => {
                if daemon_tx
                    .send(DaemonMsg::LlmDelta {
                        run_id,
                        turn_id: assistant_turn_id,
                        delta,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            LlmChunk::Done => {
                terminal_sent = true;
                let _ = daemon_tx
                    .send(DaemonMsg::LlmDone {
                        run_id,
                        turn_id: assistant_turn_id,
                    })
                    .await;
                break;
            }
            LlmChunk::Error(message) => {
                terminal_sent = true;
                let _ = daemon_tx
                    .send(DaemonMsg::LlmError {
                        run_id,
                        turn_id: assistant_turn_id,
                        message,
                    })
                    .await;
                break;
            }
        }
    }

    drop(stream_task);
    if !terminal_sent {
        let _ = daemon_tx
            .send(DaemonMsg::LlmDone {
                run_id,
                turn_id: assistant_turn_id,
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_raw_summary_json_with_monotonic_ids() {
        let mut next_id = 1;
        let raw = r#"{
            "key_decisions": ["Ship v1 on Friday", "Use PipeWire per-app capture"],
            "action_items": ["Alice: Publish release notes", "Bob: Run smoke test"],
            "followup_email": "Subject: v1 Launch\n\nHi team,\nGreat sync today."
        }"#;

        let note = parse_summary_response(raw, &mut next_id, 1_700_000_000_000);
        assert!(!note.generating);
        assert_eq!(note.updated_ms, 1_700_000_000_000);
        assert_eq!(
            note.key_decisions,
            vec!["Ship v1 on Friday", "Use PipeWire per-app capture"]
        );
        assert_eq!(note.action_items.len(), 2);
        assert_eq!(note.action_items[0].id, 1);
        assert_eq!(note.action_items[0].text, "Alice: Publish release notes");
        assert!(!note.action_items[0].done);
        assert_eq!(note.action_items[1].id, 2);
        assert_eq!(note.action_items[1].text, "Bob: Run smoke test");
        assert_eq!(
            note.followup_email,
            "Subject: v1 Launch\n\nHi team,\nGreat sync today."
        );
        assert_eq!(next_id, 3);
    }

    #[test]
    fn parses_fenced_and_prose_wrapped_summary_json() {
        let mut next_id = 5;
        let fenced = "```json\n{\"key_decisions\":[\"Approve budget\"],\"action_items\":[\"Carol: Send SOW\"],\"followup_email\":\"Subject: Budget\\n\\nApproved!\"}\n```";
        let note = parse_summary_response(fenced, &mut next_id, 123);
        assert_eq!(note.key_decisions, vec!["Approve budget"]);
        assert_eq!(note.action_items.len(), 1);
        assert_eq!(note.action_items[0].id, 5);
        assert_eq!(note.action_items[0].text, "Carol: Send SOW");
        assert_eq!(note.followup_email, "Subject: Budget\n\nApproved!");
        assert_eq!(next_id, 6);

        let prose_wrapped = "Here is the summary you requested:\n\n```json\n{\"key_decisions\":[\"Adopt Rust 2024\"],\"action_items\":[\"Dan: Update CI\"],\"followup_email\":\"Subject: Rust 2024\\n\\nAll set.\"}\n```\n\nLet me know if you need tweaks.";
        let note2 = parse_summary_response(prose_wrapped, &mut next_id, 456);
        assert_eq!(note2.key_decisions, vec!["Adopt Rust 2024"]);
        assert_eq!(note2.action_items.len(), 1);
        assert_eq!(note2.action_items[0].id, 6);
        assert_eq!(note2.followup_email, "Subject: Rust 2024\n\nAll set.");
        assert_eq!(next_id, 7);
    }

    #[test]
    fn falls_back_to_followup_email_on_non_json_summary() {
        let mut next_id = 1;
        let raw = "```\nSubject: Quick Recap\n\nWe agreed to revisit pricing next Tuesday.\n```";
        let note = parse_summary_response(raw, &mut next_id, 999);
        assert!(!note.generating);
        assert_eq!(note.updated_ms, 999);
        assert!(note.key_decisions.is_empty());
        assert!(note.action_items.is_empty());
        assert_eq!(
            note.followup_email,
            "Subject: Quick Recap\n\nWe agreed to revisit pricing next Tuesday."
        );
        assert_eq!(next_id, 1);
    }

    #[test]
    fn playbook_loading_caps_bytes_and_composes_user_message() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "plumed-playbook-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let pb_path = tmp_dir.join("sales-playbook.md");
        let content = "# Discovery\n- Ask about timeline and budget.\n- Highlight latency SLA.\n";
        std::fs::write(&pb_path, content).expect("write playbook");

        let (pb_ref, loaded_text) =
            load_playbook_file(pb_path.to_str().expect("utf8 path")).expect("load playbook");
        assert_eq!(pb_ref.name, "sales-playbook.md");
        assert_eq!(pb_ref.chars, content.chars().count());
        assert_eq!(loaded_text, content);

        // Verify multi-byte UTF-8 truncation never splits a char boundary.
        let large_utf8 = "é".repeat(MAX_PLAYBOOK_BYTES); // 2 bytes per char -> 48_000 bytes
        let capped = truncate_utf8_bytes(&large_utf8, MAX_PLAYBOOK_BYTES);
        assert!(capped.len() <= MAX_PLAYBOOK_BYTES);
        assert!(capped.is_char_boundary(capped.len()));

        let composed = compose_user_message_with_playbooks(
            "What should I ask next?",
            "[-5s Call] We need sub-50ms p99 latency.",
            &[(pb_ref.name, loaded_text)],
        );
        assert!(composed.contains("<playbooks>"));
        assert!(composed.contains("--- sales-playbook.md ---"));
        assert!(composed.contains("Highlight latency SLA."));
        assert!(composed.contains("<live_meeting_transcript>"));
        assert!(composed.contains("sub-50ms p99 latency"));
        assert!(composed.contains("<request>\nWhat should I ask next?\n</request>"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn detects_meeting_apps_and_respects_dismissed_id() {
        let apps = vec![
            AudioTarget {
                id: "system".to_string(),
                name: "All System Audio".to_string(),
                binary: None,
            },
            AudioTarget {
                id: "app:10".to_string(),
                name: "Spotify".to_string(),
                binary: Some("spotify".to_string()),
            },
            AudioTarget {
                id: "app:22".to_string(),
                name: "Google Chrome".to_string(),
                binary: Some("chrome".to_string()),
            },
            AudioTarget {
                id: "app:33".to_string(),
                name: "Zoom Workplace".to_string(),
                binary: Some("zoom".to_string()),
            },
        ];

        let first = find_meeting_app(&apps, None).expect("detects chrome");
        assert_eq!(first.id, "app:22");

        let after_dismiss = find_meeting_app(&apps, Some("app:22")).expect("falls through to zoom");
        assert_eq!(after_dismiss.id, "app:33");

        let only_music = vec![apps[0].clone(), apps[1].clone()];
        assert!(find_meeting_app(&only_music, None).is_none());
    }

    #[tokio::test]
    async fn aborting_prompt_stream_closes_silent_sse_connection() {
        use plume_core::types::{LlmProvider, ReasoningEffort};
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (sse_open_tx, mut sse_open_rx) = tokio::sync::watch::channel(false);
        let (sse_closed_tx, mut sse_closed_rx) = tokio::sync::watch::channel(false);

        let server = tokio::spawn(async move {
            // 1. Accept POST .../chat and return a session id.
            let (mut s1, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                let n = s1.read(&mut tmp).await.unwrap();
                assert!(n > 0);
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let content_len = String::from_utf8_lossy(&buf[..header_end])
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while buf.len() < header_end + content_len {
                let n = s1.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let body = r#"{"sessionId":"s1","dir":"proj"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            s1.write_all(resp.as_bytes()).await.unwrap();
            let _ = s1.shutdown().await;

            // 2. Accept GET .../chat/events, open silent SSE stream, wait for client EOF.
            let (mut s2, _) = listener.accept().await.unwrap();
            let mut hbuf = Vec::new();
            loop {
                let n = s2.read(&mut tmp).await.unwrap();
                assert!(n > 0);
                hbuf.extend_from_slice(&tmp[..n]);
                if hbuf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            s2.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n: keepalive\n\n",
            )
            .await
            .unwrap();
            let _ = s2.flush().await;
            let _ = sse_open_tx.send(true);

            // Detect immediate disconnect when stream_task is aborted.
            let mut drain = [0u8; 64];
            let _ = s2.read(&mut drain).await;
            let _ = sse_closed_tx.send(true);
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let req = LlmRequest {
            provider: LlmProvider::PyxisAnthropicProxy,
            model: "claude-sonnet-4-6".to_string(),
            effort: ReasoningEffort::Low,
            system_prompt: "test".to_string(),
            messages: vec![LlmMessage {
                role: ChatRole::User,
                text: "hello".to_string(),
                image: None,
            }],
            pyxis_hub_url: format!("http://{addr}"),
            mcp_enabled: true,
        };
        let (daemon_tx, _daemon_rx) = mpsc::channel(16);

        let handle = tokio::spawn(run_prompt_stream(
            client,
            req,
            ResolvedSecrets::default(),
            daemon_tx,
            1,
            2,
        ));

        tokio::time::timeout(Duration::from_secs(3), sse_open_rx.wait_for(|&open| open))
            .await
            .expect("mock SSE endpoint never opened")
            .unwrap();

        // Simulate abort_active_llm (Stop / ClearChat / SendQueuedNow).
        handle.abort();
        let _ = handle.await;

        tokio::time::timeout(
            Duration::from_millis(500),
            sse_closed_rx.wait_for(|&closed| closed),
        )
        .await
        .expect("aborting prompt stream must close the inner SSE connection immediately")
        .unwrap();

        server.abort();
    }
}
