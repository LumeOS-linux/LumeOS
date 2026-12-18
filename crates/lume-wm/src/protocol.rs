// SPDX-License-Identifier: GPL-3.0-or-later
//! Wire protocol for `$XDG_RUNTIME_DIR/lume-comp.sock` (newline-delimited JSON).
//!
//! Matches `lume-comp/src/lume/ipc.rs` byte-for-byte:
//! - `{"op":"snapshot"}` -> `{"ok":true,"state":<WmState>}`
//! - `{"op":"subscribe"}` -> streams `{"event":"state","state":<WmState>}` and
//!   `{"event":"touch_gesture","gesture":<TouchGesture>}`
//! - `{"op":"action","action":<WmAction>}` -> `{"ok":true}` or `{"ok":false,"error":"..."}`

use serde::{Deserialize, Serialize};

/// Client-to-compositor IPC request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WmRequest {
    Snapshot,
    Subscribe,
    Action { action: WmAction },
}

/// Single-line response to `snapshot` or `action`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WmResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<WmState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Streaming event emitted after `{"op":"subscribe"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WmEvent {
    State { state: WmState },
    TouchGesture { gesture: TouchGesture },
}

/// Complete compositor state snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WmState {
    #[serde(default)]
    pub compositor: String,
    #[serde(default)]
    pub outputs: Vec<WmOutput>,
    #[serde(default)]
    pub workspaces: Vec<WmWorkspace>,
    #[serde(default)]
    pub windows: Vec<WmWindow>,
    #[serde(default)]
    pub focused_output: String,
    #[serde(default)]
    pub focused_window: Option<String>,
}

impl WmState {
    /// Returns the currently focused output, falling back to the first output.
    pub fn focused_output_ref(&self) -> Option<&WmOutput> {
        self.outputs
            .iter()
            .find(|o| o.focused || (!self.focused_output.is_empty() && o.name == self.focused_output))
            .or_else(|| self.outputs.first())
    }
}

/// Connected compositor output / monitor.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WmOutput {
    #[serde(default)]
    pub id: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub make: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub serial: String,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub refresh_hz: f64,
    #[serde(default)]
    pub scale: f64,
    #[serde(default)]
    pub transform: i32,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub active_workspace: i32,
}

impl WmOutput {
    /// Logical `(width, height)` with scale and rotation transform applied.
    pub fn logical_size(&self) -> (f64, f64) {
        let scale = if self.scale.is_finite() && self.scale > 0.0 { self.scale } else { 1.0 };
        let rotated = self.transform.rem_euclid(2) == 1;
        let (w, h) = if rotated {
            (f64::from(self.height), f64::from(self.width))
        } else {
            (f64::from(self.width), f64::from(self.height))
        };
        if w <= 0.0 || h <= 0.0 {
            return (1920.0, 1080.0);
        }
        (w / scale, h / scale)
    }
}

/// Workspace owned by an output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WmWorkspace {
    #[serde(default)]
    pub id: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub windows: i32,
}

/// Mapped toplevel window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WmWindow {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub app_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub workspace_id: i32,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub floating: bool,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default)]
    pub minimized: bool,
}

/// Action sent from shell/apps to the compositor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WmAction {
    FocusWorkspace { id: i32 },
    FocusWindow { id: String },
    CloseWindow { id: String },
    MinimizeWindow { id: String },
    ToggleFloat { id: String },
    ToggleFullscreen { id: String },
    Exec { cmd: String },
    SetTheme { dark: bool, accent: String },
    SetBlur { enabled: bool },
    SetAnimations { enabled: bool },
}

/// Touchpad / touchscreen gesture event streamed by `lume-comp`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TouchGesture {
    /// One of `"edge_bottom_up"`, `"edge_top_left_down"`, `"edge_top_right_down"`,
    /// `"swipe_3_left"`, `"swipe_3_right"`, `"swipe_3_up"`, `"pinch_4_in"`, `"pinch_4_out"`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub progress: f32,
}
