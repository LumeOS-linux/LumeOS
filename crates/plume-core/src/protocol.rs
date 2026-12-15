// SPDX-License-Identifier: GPL-3.0-or-later
//! JSON-lines IPC wire protocol for `plumed` and `plume`.

use serde::{Deserialize, Serialize};

use crate::types::{
    AudioDevice, AudioTarget, ChatTurn, DaemonSnapshot, DictationPhase, EngineSource, LlmProvider,
    MeetingMode, ModelOption, PlaybookRef, ProvidersStatus, QueuedPrompt, QuickPreset,
    ReasoningEffort, SpeakerChannel, SttProvider, SummaryNote, TranscriptEntry,
};

/// Commands sent by `plume` UI (or CLI) to `plumed` over `$XDG_RUNTIME_DIR/plumed.sock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientCommand {
    /// Subscribe to the live event stream (receives an immediate `Snapshot`).
    Subscribe,
    /// Request a fresh snapshot.
    GetState,
    /// Refresh PipeWire applications and microphones.
    ListAudioTargets,
    /// Start capturing dual audio (mic + call/system monitor) and transcribing live.
    StartListening {
        #[serde(default)]
        app_target: Option<String>,
        #[serde(default)]
        mic_device: Option<String>,
        #[serde(default)]
        stt_provider: Option<SttProvider>,
    },
    /// Stop live call listening.
    StopListening,
    /// Clear transcript buffer for the current session.
    ClearTranscript,
    /// Ask the LLM a free-form question (with optional active-window screenshot).
    /// When `send_now` is true and a turn is streaming, aborts the current stream and sends immediately;
    /// otherwise queues the prompt (Pyxis-style queue + Send now).
    Ask {
        prompt: String,
        #[serde(default)]
        include_screen: bool,
        #[serde(default)]
        preset: Option<QuickPreset>,
        #[serde(default)]
        send_now: bool,
    },
    /// Trigger one of the quick meeting actions.
    QuickAction {
        preset: QuickPreset,
        #[serde(default)]
        include_screen: bool,
        #[serde(default)]
        send_now: bool,
    },
    /// Promote the queued prompt(s) to send immediately, aborting the active stream.
    SendQueuedNow,
    /// Drop all queued prompts.
    ClearQueue,
    /// Abort the active LLM stream.
    StopGeneration,
    /// Reset the chat conversation (keeps transcript unless cleared separately).
    ClearChat,
    /// Switch between Pyxis Hub pools and direct This Machine API keys.
    SetEngineSource { source: EngineSource },
    /// Change active LLM provider and optional model override.
    SetLlmProvider {
        provider: LlmProvider,
        #[serde(default)]
        model: Option<String>,
    },
    /// Change reasoning / thinking effort level.
    SetLlmEffort { effort: ReasoningEffort },
    /// Enable or disable device MCP tool execution through Pyxis engines.
    SetMcpEnabled { enabled: bool },
    /// Change active STT provider.
    SetSttProvider { provider: SttProvider },
    /// Change meeting mode / persona.
    SetMode { mode: MeetingMode },
    /// Change language hint (`"pt"`, `"en"`, `"es"`, `"auto"`).
    SetLanguage { language: String },
    /// Start composer voice dictation.
    DictateStart,
    /// Stop composer voice dictation and transcribe.
    DictateStop,
    /// Cancel composer voice dictation.
    DictateCancel,
    /// Export current session transcript + chat + notes to Markdown.
    ExportSession,
    /// Generate or refresh the structured Summary tab (decisions, action items, follow-up email).
    GenerateSummary,
    /// Toggle completion state of an action item in the Summary tab.
    ToggleActionItem { id: u64 },
    /// Attach a local Markdown/text playbook note as live meeting context.
    AttachPlaybook { path: String },
    /// Detach a previously attached playbook note.
    RemovePlaybook { path: String },
    /// Dismiss the proactive "Meeting detected" banner for the current app.
    DismissMeetingDetect,
}

/// Events broadcast by `plumed` to connected UI subscribers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerEvent {
    Snapshot(Box<DaemonSnapshot>),
    AudioTargets {
        apps: Vec<AudioTarget>,
        mics: Vec<AudioDevice>,
    },
    ListeningChanged {
        active: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_ms: Option<u64>,
        app_target: Option<String>,
        mic_device: Option<String>,
        stt_provider: SttProvider,
    },
    AudioLevels {
        mic: f32,
        app: f32,
    },
    TranscriptPartial {
        channel: SpeakerChannel,
        text: String,
    },
    TranscriptFinal(TranscriptEntry),
    TranscriptCleared,
    ChatTurnAdded(ChatTurn),
    ChatDelta {
        turn_id: u64,
        delta: String,
    },
    ChatDone {
        turn_id: u64,
        note: Option<String>,
    },
    ChatError {
        turn_id: Option<u64>,
        message: String,
    },
    ChatCleared,
    QueueChanged {
        queued: Vec<QueuedPrompt>,
    },
    ConfigChanged {
        #[serde(default)]
        engine_source: EngineSource,
        llm_provider: LlmProvider,
        llm_model: String,
        #[serde(default)]
        llm_effort: ReasoningEffort,
        #[serde(default)]
        mcp_enabled: bool,
        stt_provider: SttProvider,
        mode: MeetingMode,
        language: String,
    },
    DictationChanged {
        phase: DictationPhase,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    ProvidersStatus(ProvidersStatus),
    ModelsUpdated {
        models: Vec<ModelOption>,
    },
    SessionExported {
        path: String,
    },
    SummaryUpdated(SummaryNote),
    PlaybooksChanged {
        playbooks: Vec<PlaybookRef>,
    },
    MeetingDetected {
        app: Option<AudioTarget>,
    },
    Notice {
        message: String,
        is_error: bool,
    },
}

/// Commands sent by the `plume` CLI wrapper to the resident `plume` overlay UI
/// over `$XDG_RUNTIME_DIR/plume-ui.sock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiCommand {
    /// Toggle visibility (panic hide / show).
    Toggle,
    /// Show and expand the card.
    Open,
    /// Hide completely.
    Hide,
    /// Toggle compact pill vs expanded panel.
    ToggleExpand,
    /// Toggle Ghost click-through mode.
    ToggleGhost,
    /// Toggle screen-capture stealth (`no_screen_share` hidden vs visible for dev screenshots).
    ToggleStealth,
    /// Explicitly enable (`true` = hidden from capture) or disable (`false` = visible) stealth.
    SetStealth { enabled: bool },
    /// Open and run a quick preset immediately (e.g., WhatToSay or ExplainScreen).
    QuickAction {
        preset: QuickPreset,
        include_screen: bool,
    },
    /// Toggle call audio listening.
    ToggleListen,
    /// Shut down the UI process cleanly.
    Quit,
}
