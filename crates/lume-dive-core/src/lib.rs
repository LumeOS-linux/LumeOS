// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared core for Lume Dive (`lume-dive` overlay + `lume-dived` headless daemon):
//! - Paths (`$XDG_RUNTIME_DIR/lume-dive.sock`, `~/.config/lumeos/dive.json`)
//! - Subscription-only AI backend config (`Gemini` via `agy`, `Claude` via `claude`)
//! - Click-through GPU overlay primitives (`GhostCursor`, `Arrow`, `HighlightBox`, `ClickPulse`, `Tooltip`)
//! - Daemon <-> UI / MCP NDJSON wire protocol
//! - Sensitive-app blocklist and safety checks

pub mod config;
pub mod overlay;
pub mod paths;
pub mod protocol;
pub mod safety;

pub use config::{
    AppAlias, DiveConfig, DiveEngine, Grant, REALTIME_MODELS, VoiceProvider, default_app_aliases,
    resolve_elevenlabs_key,
};
pub use overlay::{OverlayColor, OverlayItem};
pub use protocol::{ClientRequest, DaemonEvent, DaemonReply, DivePhase, DiveStatus, StepEntry};
pub use safety::{
    AGENTS_OFF, DIALOGS_OFF, FILES_OFF, SETTINGS_OFF, TERMINALS_OFF, commands_agents, default_blocked_app_ids, handles_files,
    is_own_window, is_terminal, is_window_blocked, manages_files, names_files, names_settings,
};
