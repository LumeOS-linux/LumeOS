// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared domain types for Plume.

use serde::{Deserialize, Serialize};

/// Which side of the audio stream spoke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeakerChannel {
    /// Local user microphone.
    Me,
    /// Remote call / application / system monitor loopback.
    Call,
}

impl SpeakerChannel {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Me => "You",
            Self::Call => "Call",
        }
    }
}

/// A finalized transcript utterance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub id: u64,
    /// Unix epoch milliseconds.
    pub ts_ms: u64,
    pub channel: SpeakerChannel,
    pub text: String,
}

/// Tailored assistant persona / meeting context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingMode {
    #[default]
    General,
    Interview,
    Technical,
    Sales,
    Summary,
}

impl MeetingMode {
    pub const ALL: &'static [Self] = &[
        Self::General,
        Self::Interview,
        Self::Technical,
        Self::Sales,
        Self::Summary,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "Meeting",
            Self::Interview => "Interview",
            Self::Technical => "Technical",
            Self::Sales => "Sales",
            Self::Summary => "Notes",
        }
    }
}

/// One-click / shortcut meeting actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickPreset {
    WhatToSay,
    ExplainScreen,
    Summarize,
    FollowUp,
    FactCheck,
}

impl QuickPreset {
    pub const ALL: &'static [Self] = &[
        Self::WhatToSay,
        Self::ExplainScreen,
        Self::Summarize,
        Self::FollowUp,
        Self::FactCheck,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::WhatToSay => "What to say",
            Self::ExplainScreen => "Explain screen",
            Self::Summarize => "Summarize",
            Self::FollowUp => "Follow-up",
            Self::FactCheck => "Fact check",
        }
    }

    pub const fn default_include_screen(self) -> bool {
        matches!(self, Self::ExplainScreen)
    }
}

/// Speech-to-text API provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttProvider {
    /// ElevenLabs Scribe v2 Realtime WebSocket (streaming, server-side VAD).
    #[default]
    ElevenLabsRealtime,
    /// ElevenLabs Scribe v2 REST batch on RMS-gated speech chunks.
    ElevenLabsBatch,
    /// Groq Whisper (`whisper-large-v3-turbo`) REST on RMS-gated speech chunks.
    GroqWhisper,
    /// OpenAI (`gpt-4o-mini-transcribe`) REST on RMS-gated speech chunks.
    OpenAiWhisper,
    /// Local Pyxis hub (`http://127.0.0.1:4747/api/dictation/transcribe`).
    PyxisDictation,
}

impl SttProvider {
    pub const ALL: &'static [Self] = &[
        Self::ElevenLabsRealtime,
        Self::ElevenLabsBatch,
        Self::GroqWhisper,
        Self::OpenAiWhisper,
        Self::PyxisDictation,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ElevenLabsRealtime => "ElevenLabs Live",
            Self::ElevenLabsBatch => "ElevenLabs Batch",
            Self::GroqWhisper => "Groq Whisper",
            Self::OpenAiWhisper => "OpenAI STT",
            Self::PyxisDictation => "Pyxis Speech",
        }
    }
}

/// Reasoning / thinking effort level for LLM calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    #[default]
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ReasoningEffort {
    pub const ALL: &'static [Self] = &[
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::XHigh => "XHigh",
            Self::Max => "Max",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Med",
            Self::High => "High",
            Self::XHigh => "XHigh",
            Self::Max => "Max",
        }
    }

    pub const fn max_tokens(self) -> u32 {
        match self {
            Self::Low => 2048,
            Self::Medium => 4096,
            Self::High => 6144,
            Self::XHigh => 8192,
            Self::Max => 10240,
        }
    }
}

/// One selectable model discovered dynamically from Pyxis / provider APIs or curated defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    pub provider: LlmProvider,
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Where Plume routes AI inference and discovers models:
/// - `Pyxis`: local Pyxis Hub account pools (Claude Pool, Antigravity/Gemini Pool, Codex Pool).
/// - `Local`: direct API keys configured on this machine (`~/.config/plume/*.key`, env vars).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineSource {
    #[default]
    Pyxis,
    Local,
}

impl EngineSource {
    pub const ALL: &'static [Self] = &[Self::Pyxis, Self::Local];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pyxis => "Pyxis Hub",
            Self::Local => "This Machine",
        }
    }
}

/// LLM chat / vision provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProvider {
    /// Pyxis: Anthropic Messages API via local Pyxis AnthropicProxy (Claude account pool).
    #[default]
    PyxisAnthropicProxy,
    /// Pyxis: Antigravity engine (Google AI account pool — Gemini 4 Neon/Carbon/Hydrogen).
    PyxisAntigravity,
    /// Pyxis: Codex engine (ChatGPT account pool — GPT-6 Luna / 5.6 Luna).
    PyxisCodex,
    /// Local: Direct Anthropic Messages API.
    Anthropic,
    /// Local: Direct Google Gemini API (supports vision + SSE streaming).
    Gemini,
    /// Local: Direct OpenAI Chat Completions API.
    OpenAi,
    /// Local: Direct Groq Chat Completions API (ultra-fast Llama / Scout vision).
    Groq,
    /// Local: Direct OpenRouter Chat Completions API.
    OpenRouter,
}

impl LlmProvider {
    pub const PYXIS_PROVIDERS: &'static [Self] = &[
        Self::PyxisAnthropicProxy,
        Self::PyxisAntigravity,
        Self::PyxisCodex,
    ];

    pub const LOCAL_PROVIDERS: &'static [Self] = &[
        Self::Anthropic,
        Self::Gemini,
        Self::OpenAi,
        Self::Groq,
        Self::OpenRouter,
    ];

    pub const ALL: &'static [Self] = &[
        Self::PyxisAnthropicProxy,
        Self::PyxisAntigravity,
        Self::PyxisCodex,
        Self::Anthropic,
        Self::Gemini,
        Self::OpenAi,
        Self::Groq,
        Self::OpenRouter,
    ];

    pub const fn for_source(source: EngineSource) -> &'static [Self] {
        match source {
            EngineSource::Pyxis => Self::PYXIS_PROVIDERS,
            EngineSource::Local => Self::LOCAL_PROVIDERS,
        }
    }

    pub const fn source(self) -> EngineSource {
        match self {
            Self::PyxisAnthropicProxy | Self::PyxisAntigravity | Self::PyxisCodex => {
                EngineSource::Pyxis
            }
            Self::Anthropic | Self::Gemini | Self::OpenAi | Self::Groq | Self::OpenRouter => {
                EngineSource::Local
            }
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::PyxisAnthropicProxy => "Claude (Pyxis)",
            Self::PyxisAntigravity => "Gemini (Pyxis)",
            Self::PyxisCodex => "Codex (Pyxis)",
            Self::Anthropic => "Claude",
            Self::Gemini => "Gemini",
            Self::OpenAi => "OpenAI",
            Self::Groq => "Groq",
            Self::OpenRouter => "OpenRouter",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::PyxisAnthropicProxy | Self::Anthropic => "Claude",
            Self::PyxisAntigravity | Self::Gemini => "Gemini",
            Self::PyxisCodex => "Codex",
            Self::OpenAi => "OpenAI",
            Self::Groq => "Groq",
            Self::OpenRouter => "Router",
        }
    }

    pub const fn default_model(self) -> &'static str {
        self.models()[0]
    }

    /// Curated current fallback models for this provider when dynamic discovery is unavailable.
    pub const fn models(self) -> &'static [&'static str] {
        match self {
            Self::PyxisAnthropicProxy | Self::Anthropic => &[
                "claude-sonnet-5-5",
                "claude-opus-5-5",
                "claude-haiku-5-5",
                "claude-fable-5-2",
            ],
            Self::PyxisAntigravity => &[
                "gemini-4-neon",
                "gemini-4-carbon",
                "gemini-4-hydrogen",
                "gemini-pro-orchestrator-neon",
            ],
            Self::PyxisCodex => &["gpt-6-luna", "gpt-5.6-luna"],
            Self::Gemini => &[
                "gemini-4-neon",
                "gemini-4-carbon",
                "gemini-4-hydrogen",
                "gemini-4-argon",
                "gemini-3.8-flash",
            ],
            Self::OpenAi => &["gpt-6-luna", "gpt-5.6-luna", "gpt-4.1-mini"],
            Self::Groq => &[
                "meta-llama/llama-4-scout-17b-16e-instruct",
                "llama-3.3-70b-versatile",
                "qwen/qwen3-32b",
            ],
            Self::OpenRouter => &[
                "anthropic/claude-sonnet-5-5",
                "anthropic/claude-opus-5-5",
                "google/gemini-4-neon",
                "openai/gpt-6-luna",
            ],
        }
    }

    /// Friendly display name for a model id.
    pub fn display_model_name(id: &str) -> String {
        match id {
            "claude-opus-5-5" => "Opus 5.5".to_string(),
            "claude-sonnet-5-5" => "Sonnet 5.5".to_string(),
            "claude-haiku-5-5" => "Haiku 5.5".to_string(),
            "claude-fable-5-2" => "Fable 5.2".to_string(),
            "gemini-4-neon" => "Gemini 4 Neon".to_string(),
            "gemini-4-carbon" => "Gemini 4 Carbon".to_string(),
            "gemini-4-hydrogen" => "Gemini 4 Hydrogen".to_string(),
            "gemini-4-argon" => "Gemini 4 Argon".to_string(),
            "gemini-3.8-flash" => "Gemini 3.8 Flash".to_string(),
            "gemini-3.5-flash" => "Gemini 3.5 Flash".to_string(),
            "gemini-3.5-pro" => "Gemini 3.5 Pro".to_string(),
            "gemini-3.5-flash-lite" => "Gemini 3.5 Flash Lite".to_string(),
            "gemini-pro-orchestrator-neon" => "Orchestrator (Neon)".to_string(),
            "gemini-pro-orchestrator" => "Orchestrator (Carbon)".to_string(),
            "gemini-pro-orchestrator-argon" => "Orchestrator (Argon)".to_string(),
            "gpt-6-luna" => "GPT-6 Luna".to_string(),
            "gpt-5.6-luna" => "GPT-5.6 Luna".to_string(),
            other => other
                .rsplit('/')
                .next()
                .unwrap_or(other)
                .trim_start_matches("models/")
                .to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Assistant,
}

/// One turn in the copilot conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTurn {
    pub id: u64,
    pub role: ChatRole,
    pub text: String,
    #[serde(default)]
    pub has_screen: bool,
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Prompt queued while an assistant response is still streaming (Pyxis-style Send now).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPrompt {
    pub id: u64,
    pub preview: String,
    pub include_screen: bool,
}

/// State of composer voice dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationPhase {
    #[default]
    Idle,
    Recording,
    Transcribing,
    Error,
}

/// A PipeWire audio capture target (either system monitor or a specific app).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTarget {
    /// `"system"` for default sink monitor, or `"app:<node_serial>"` / `"app_name:<name>"`.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
}

/// A PipeWire microphone input device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    /// `"default"` or PipeWire node/source name.
    pub id: String,
    pub name: String,
}

/// Availability summary of external credentials and local services (NEVER contains secrets).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvidersStatus {
    pub elevenlabs: bool,
    pub anthropic: bool,
    pub pyxis_anthropic_proxy: bool,
    #[serde(default)]
    pub pyxis_antigravity: bool,
    #[serde(default)]
    pub pyxis_codex: bool,
    pub pyxis_hub: bool,
    pub gemini: bool,
    pub openai: bool,
    pub groq: bool,
    pub openrouter: bool,
}

/// A checkable post-meeting action item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionItem {
    pub id: u64,
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

/// Structured live / post-meeting summary and follow-up email draft.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryNote {
    #[serde(default)]
    pub key_decisions: Vec<String>,
    #[serde(default)]
    pub action_items: Vec<ActionItem>,
    #[serde(default)]
    pub followup_email: String,
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub generating: bool,
}

/// An attached Markdown playbook / context note fed to the LLM during calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybookRef {
    pub path: String,
    pub name: String,
    pub chars: usize,
}

/// Full daemon state snapshot delivered on connect/subscribe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub session_id: String,
    pub listening: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listening_started_ms: Option<u64>,
    pub app_target: Option<String>,
    pub mic_device: Option<String>,
    pub stt_provider: SttProvider,
    #[serde(default)]
    pub engine_source: EngineSource,
    pub llm_provider: LlmProvider,
    pub llm_model: String,
    #[serde(default)]
    pub llm_effort: ReasoningEffort,
    #[serde(default)]
    pub mcp_enabled: bool,
    #[serde(default)]
    pub available_models: Vec<ModelOption>,
    pub mode: MeetingMode,
    pub language: String,
    pub transcript: Vec<TranscriptEntry>,
    pub partial_me: String,
    pub partial_call: String,
    pub turns: Vec<ChatTurn>,
    pub queued: Vec<QueuedPrompt>,
    pub dictation: DictationPhase,
    pub providers: ProvidersStatus,
    pub apps: Vec<AudioTarget>,
    pub mics: Vec<AudioDevice>,
    #[serde(default)]
    pub summary: SummaryNote,
    #[serde(default)]
    pub playbooks: Vec<PlaybookRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_meeting_app: Option<AudioTarget>,
}
