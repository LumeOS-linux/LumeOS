// SPDX-License-Identifier: GPL-3.0-or-later
//! NDJSON wire protocol over `$XDG_RUNTIME_DIR/lume-dive.sock` between
//! `lume-dived`, `lume-dive` (Wayland HUD + Guide Canvas), and `lume-dived --mcp`.

use lume_wm::{DiveInputOp, DiveMode, WmAction};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::DiveEngine;
use crate::overlay::OverlayItem;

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
    /// Why the Dive is off although the user had turned it on, until they decide again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off_notice: Option<String>,
    /// The Dive is to be on, and lume-comp did not say yet that it listens for Esc twice: until then nothing acts.
    #[serde(default)]
    pub coming_on: bool,
    /// The user pressed Esc twice: programs outside the Dive may not act until its window lets them.
    #[serde(default)]
    pub outside_shut: bool,
    /// lume-comp said that one Esc stops the Dive (`one_escape`). Without that it takes two.
    #[serde(default)]
    pub one_escape: bool,
    /// The turn that runs only looks, and lume-comp said that it listens for Esc twice all the same.
    #[serde(default)]
    pub esc_ends_the_look: bool,
    /// What there is to say about the accessibility of the session, if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessibility: Option<Accessibility>,
    /// The Dive may not act on this machine, whatever its settings say.
    #[serde(default)]
    pub only_looks_here: bool,
    /// The user let it act on this computer. It may be so and the Dive only looks all the same, with an older lume-comp.
    #[serde(default)]
    pub let_to_act: bool,
    /// They may let it: this is their own computer, and the lume-comp that runs can do what acts need.
    #[serde(default)]
    pub may_be_let: bool,
    /// The user still has to read what goes to the AI: until then the Dive does not come on.
    #[serde(default)]
    pub has_to_tell: bool,
    /// The last turn that began, counted since the daemon did.
    #[serde(default)]
    pub turn: u64,
}

/// What a client may say beside a request, in the same line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beside {
    /// When the user asked for it, as [`crate::clock::now_ms`] tells. It may have waited on its way since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_ms: Option<u64>,
    /// Only for this turn: nothing is done once another one began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of_turn: Option<u64>,
}

impl Beside {
    /// The line for `req`, without its end.
    pub fn line(self, req: &ClientRequest) -> serde_json::Result<String> {
        #[derive(Serialize)]
        struct Line<'a> {
            #[serde(flatten)]
            req: &'a ClientRequest,
            #[serde(flatten)]
            beside: Beside,
        }
        serde_json::to_string(&Line { req, beside: self })
    }

    /// What `line` says beside its request. What cannot be read was not said.
    pub fn of(line: &str) -> Self {
        serde_json::from_str(line).unwrap_or_default()
    }
}

/// The Dive turns it on, and it stays on without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accessibility {
    /// The Dive is off, and what it turned on is not: the user may take it back.
    StillOn,
    /// The same, but only the setting of the desktop is on: this session came up without it.
    SettingOn,
    /// The user asked for it, and it goes off right now.
    GoingOff,
    /// The user asked for it, and nobody could see that it is off. They may try again.
    NotOff,
    /// The user asked for it, and it stays: the screen reader is on.
    ReaderOn,
    /// It stays, for nobody can tell whether a screen reader needs it.
    ReaderUnknown,
    /// The Dive turned it on, and what it was like it could not tell or not write down: it will not offer to take it back.
    NoWayBack,
}

/// Single step shown in the HUD's live activity feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepEntry {
    pub kind: String,
    pub detail: String,
}

/// A part of a surface, in its own logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Spot {
    pub fn has(&self, (x, y): (f64, f64)) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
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
    /// It may turn the Dive off, never on: that is [`ClientRequest::SetControl`].
    UpdateConfig { config: crate::config::DiveConfig },
    /// The user clicked "Control" in the HUD: whether the Dive may act.
    SetControl { on: bool },
    /// The user read in the window what goes to the AI, in the text of this number ([`crate::config::TOLD`]), and clicked that they
    /// understood. Before that the Dive does not come on.
    Understood { told: u32 },
    /// The user read in the window what the Dive does when it acts, in the text of this number ([`crate::let_act::TOLD_OF_ACTS`]), and lets it act
    /// on this computer. `None` takes that back, which always counts.
    LetAct {
        told: Option<u32>,
        /// Where the button is on the surface that shows it, and since when it can be pressed, as [`crate::clock::now_ms`] tells.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<Spot>,
        #[serde(default)]
        since_ms: u64,
    },
    /// The user, with the Dive off: the accessibility that it turned on goes off again.
    GiveAccessibilityBack,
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
    /// The user's answer to a [`DaemonEvent::Asked`]. Only from the HUD that shows it.
    Answer {
        id: u64,
        go: bool,
        /// Where "Sim" is on the surface that shows it. A yes counts only for a click in there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<Spot>,
    },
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
    /// The turn that a prompt began, as in [`DiveStatus::turn`]. None when it began none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
}

impl DaemonReply {
    pub fn ok() -> Self {
        Self { ok: true, error: None, status: None, payload: None, turn: None }
    }

    pub fn ok_payload(payload: Value) -> Self {
        Self { ok: true, error: None, status: None, payload: Some(payload), turn: None }
    }

    pub fn ok_status(status: DiveStatus) -> Self {
        Self { ok: true, error: None, status: Some(status), payload: None, turn: None }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, error: Some(msg.into()), status: None, payload: None, turn: None }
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
    HudVisibility {
        visible: bool,
        /// By the shortcut or the tray, which show or hide it as it is, and not by one that asks for either.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        toggled: bool,
    },
    /// Live visibility update that also opens the settings/composer drawer.
    HudOpenSettings,
    /// Full config snapshot pushed on connect and after any settings update.
    ConfigUpdated { config: crate::config::DiveConfig },
    /// Dive waits for the user before it does this.
    Asked { question: crate::question::Question },
    /// The question is over, whatever the answer was.
    AskedNoMore { id: u64 },
}
