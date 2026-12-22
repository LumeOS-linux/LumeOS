// SPDX-License-Identifier: GPL-3.0-or-later
//! NDJSON wire protocol over `$XDG_RUNTIME_DIR/lume-dive.sock` between
//! `lume-dived`, `lume-dive` (Wayland HUD + Guide Canvas), and `lume-dived --mcp`.

use lume_wm::{DiveInputOp, DiveMode, WmAction};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::DiveEngine;
use crate::overlay::OverlayItem;

/// The answer of a turn that the user stopped.
pub const CANCELLED: &str = "Cancelled by user.";

/// The end of the answer of a turn that tried to act while the Dive is off.
pub const OFF_NOTICE: &str = "The Dive is off, so it did not act on the screen. To turn it on, open the settings \
     (the sliders icon) and click \"Off: only looks\" in Control.";

/// High-level runtime state of `lume-dived`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DivePhase {
    #[default]
    Idle,
    Thinking,
    Guiding,
    Acting,
    Aborted,
    Error,
}

impl DivePhase {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Ready",
            Self::Thinking => "Thinking",
            Self::Guiding => "Guiding",
            Self::Acting => "Acting",
            Self::Aborted => "Interrupted",
            Self::Error => "Error",
        }
    }
}

/// Snapshot of daemon status pushed to connected HUD clients.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveStatus {
    pub phase: DivePhase,
    pub engine: DiveEngine,
    pub mode: DiveMode,
    pub compositor_connected: bool,
    pub lease_active: bool,
    #[serde(default)]
    pub voice_listening: bool,
    #[serde(default)]
    pub voice_reply: bool,
    #[serde(default)]
    pub elevenlabs_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_window_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<String>,
}

/// Single step shown in the HUD's live activity feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepEntry {
    pub kind: String,
    pub detail: String,
}

/// Request sent by `lume-dive` UI, CLI, or `lume-dived --mcp` to the daemon socket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ClientRequest {
    /// Subscribe to live [`DaemonEvent`] stream on this connection.
    Subscribe,
    /// Query current [`DiveStatus`].
    GetStatus,
    /// Query full [`DiveConfig`].
    GetConfig,
    /// Update and persist [`DiveConfig`] live without restarting the daemon.
    UpdateConfig { config: crate::config::DiveConfig },
    /// Submit a user instruction to the active subscription AI backend (`agy` or `claude`).
    Prompt {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<DiveMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        engine: Option<DiveEngine>,
    },
    /// Switch active operating mode (`guide` or `act`).
    SetMode { mode: DiveMode },
    /// Switch active subscription AI backend (`gemini` or `claude`).
    SetEngine { engine: DiveEngine },
    /// Start live PipeWire microphone streaming to ElevenLabs Scribe v2 Realtime.
    VoiceStart,
    /// Stop live microphone streaming.
    VoiceStop,
    /// Toggle live microphone streaming on/off.
    VoiceToggle,
    /// Toggle ElevenLabs Flash v2.5 spoken TTS replies on/off.
    SetVoiceReply { enabled: bool },
    /// Toggle HUD visibility on the active `lume-dive` overlay.
    HudToggle,
    /// Show the `lume-dive` HUD.
    HudShow,
    /// Show the `lume-dive` HUD and open the settings / model picker panel.
    HudSettings,
    /// Hide the `lume-dive` HUD (overlay stays resident and 100% click-through).
    HudHide,
    /// Cancel any in-flight turn, release `lume-comp` lease, and clear ghost cursor.
    Stop,
    /// Add or replace click-through overlay items on the screen.
    OverlayAdd { items: Vec<OverlayItem> },
    /// Remove all active click-through overlay items.
    OverlayClear,
    /// Internal/MCP: collect live `WmState` + optional AT-SPI tree for the focused window.
    McpContext {
        #[serde(default)]
        include_a11y: bool,
    },
    /// Internal/MCP: capture focused output or specific window as compact base64 JPEG.
    McpCapture {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_dim: Option<u32>,
    },
    /// Internal/MCP: execute a validated batch of synthetic inputs in `lume-comp`.
    McpActBatch {
        ops: Vec<DiveInputOp>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// `"capture"` maps `(x, y)` from the most recent `dive_see` image pixels into global
        /// logical monitor coordinates; `"global"` (or omitted with global coords) uses global px.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coord_space: Option<String>,
    },
    /// Internal/MCP: run high-level steps (`click`, `type_text`, ...) that name a scene element or
    /// describe a target. The daemon resolves, re-checks and confirms each one.
    McpSteps {
        steps: Vec<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        coord_space: Option<String>,
    },
    /// Internal/MCP: dispatch a safe window-management action via `lume-comp`.
    McpWindowAction { action: WmAction },
    /// Internal/MCP: open a URL or launch a desktop application directly (Act mode only).
    McpOpen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        #[serde(default)]
        args: Vec<String>,
    },
}

/// Single-line reply to a non-streaming [`ClientRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonReply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<DiveStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

impl DaemonReply {
    pub fn ok() -> Self {
        Self { ok: true, error: None, status: None, payload: None }
    }

    pub fn ok_payload(payload: Value) -> Self {
        Self { ok: true, error: None, status: None, payload: Some(payload) }
    }

    pub fn ok_status(status: DiveStatus) -> Self {
        Self { ok: true, error: None, status: Some(status), payload: None }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, error: Some(msg.into()), status: None, payload: None }
    }
}

/// Live events broadcast to subscribed `lume-dive` overlay/HUD clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DaemonEvent {
    Status { status: DiveStatus },
    OverlayUpdated { items: Vec<OverlayItem> },
    AssistantDelta { text: String },
    StepLog { step: StepEntry },
    TurnFinished { ok: bool, summary: String },
    Aborted { reason: String },
    /// Live partial speech transcript from ElevenLabs Scribe v2 Realtime.
    VoicePartial { text: String },
    /// Live normalized microphone input meter level (`0.0..=1.0`).
    VoiceLevel { level: f32 },
    /// Live visibility update for the `lume-dive` floating HUD pill.
    HudVisibility { visible: bool },
    /// Live visibility update that also opens the settings/composer drawer.
    HudOpenSettings,
    /// Full config snapshot pushed on connect and after any settings update.
    ConfigUpdated { config: crate::config::DiveConfig },
}
