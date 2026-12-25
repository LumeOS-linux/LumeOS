// SPDX-License-Identifier: GPL-3.0-or-later
//! Wire protocol for `$XDG_RUNTIME_DIR/lume-comp.sock` (newline-delimited JSON).
//!
//! Matches `lume-comp/src/lume/ipc.rs` byte-for-byte:
//! - `{"op":"snapshot"}` -> `{"ok":true,"state":<WmState>}`
//! - `{"op":"subscribe"}` -> streams `{"event":"state","state":<WmState>}` and
//!   `{"event":"touch_gesture","gesture":<TouchGesture>}`, and
//!   `{"event":"popup_tone",...}` when a popup of the shell changes glass (see [`PopupTone`])
//! - `{"op":"popup_tones"}` -> `{"ok":true,"tones":[<PopupTone>...]}`
//! - `{"op":"action","action":<WmAction>}` -> `{"ok":true}` or `{"ok":false,"error":"..."}`

use serde::{Deserialize, Serialize};

/// Client-to-compositor IPC request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WmRequest {
    Snapshot,
    Subscribe,
    Action { action: WmAction },
    /// Where the layer surface of `namespace` is: `{"ok":true,"layer":<WmLayerGeometry>}`.
    LayerGeometry { namespace: String },
    /// The glass every popup on the screen is made of now: `{"ok":true,"tones":[<PopupTone>...]}`.
    PopupTones,
    DiveAcquire {
        mode: DiveMode,
        #[serde(default)]
        holder: String,
        /// The turn (`DiveTurn`) it is for: refused once the user stopped that one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
    },
    /// A request of the user began. It goes on until this connection, which is for nothing else,
    /// closes, and Esc twice stops it from now on, before it has a lease too.
    DiveTurn {
        turn: u64,
    },
    DiveRelease {
        lease_id: u64,
    },
    DiveInput {
        lease_id: u64,
        ops: Vec<DiveInputOp>,
        /// The window the batch is meant for: `lume-comp` refuses the whole batch when a pointer
        /// op would land on another window or the keyboard focus is elsewhere.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_window_id: Option<String>,
        /// The daemon's word that `target_window_id` is the window its step chose when it began, and
        /// not the one that has the focus as the batch goes out. `lume-comp` refuses a batch without it.
        #[serde(default)]
        target_pinned: bool,
    },
}

/// Why `lume-comp` turned down a `dive_input`, or broke it off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiveReason {
    /// The batch came without a window chosen by its step.
    TargetNotPinned,
    TargetGone,
    /// The keyboard is on another window.
    FocusElsewhere,
    /// The point is not on the window.
    PointerElsewhere,
    /// The user, or a menu, holds the pointer.
    PointerGrabbed,
    LeaseLost,
    SessionLocked,
    /// The batch before is still going out.
    BatchRunning,
    /// The user holds a key that the text needs.
    KeyHeld,
    /// It went out, and nobody knows whether the app took it: the app did not answer in time, or the user took the
    /// pointer meanwhile.
    NotConfirmed,
    /// One that this version does not know.
    #[serde(other)]
    Unknown,
}

/// Single-line response to `snapshot`, `action`, or `dive_*`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WmResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<WmState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<DiveReason>,
    /// How many operations and characters of a `dive_input` went out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ops_done: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed: Option<u64>,
}

/// Streaming event emitted after `{"op":"subscribe"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WmEvent {
    State { state: WmState },
    TouchGesture { gesture: TouchGesture },
    DiveLease {
        #[serde(flatten)]
        lease: DiveLeaseSnapshot,
    },
    DiveAborted {
        /// 0 when it is of no lease.
        #[serde(default)]
        lease_id: u64,
        reason: DiveAbortReason,
        /// The turn it stopped. There is one of these for each that was open.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
    },
    /// A popup of the shell goes to its light glass or to its dark one.
    PopupTone {
        #[serde(flatten)]
        tone: PopupTone,
    },
}

/// The tone of a popup of the popups' material (F70), from how light what is behind it is:
/// `{"namespace":"lume_control_centre","dark":true,"target":1.0,"luma":0.11,"fade_ms":150}`.
/// With `dark` its client draws the card in the dark glass's gray (34) as opaque as Popup
/// transparency, and light text on it. Layer surfaces that share a namespace (the desktop's
/// widgets) share the tone last told for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PopupTone {
    /// The namespace of its layer surface.
    pub namespace: String,
    /// It goes to the dark glass: light text on it.
    pub dark: bool,
    /// Where its glass goes: 0 the light one, 1 the dark one.
    #[serde(default)]
    pub target: f32,
    /// How light what is behind it looks (0 to 1); `null` before it was measured.
    #[serde(default)]
    pub luma: Option<f32>,
    /// How long the glass takes to get there, milliseconds.
    #[serde(default)]
    pub fade_ms: u64,
}

/// The reply to [`WmRequest::PopupTones`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PopupTonesReply {
    pub ok: bool,
    /// How opaque `lume-comp` takes a popup's card for while settings.json does not say; an older
    /// one does not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup_default: Option<f32>,
    /// The hash of the values its glass was built with (`lume_tokens::glass_agrees`); one from
    /// before it does not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup_glass: Option<String>,
    #[serde(default)]
    pub tones: Vec<PopupTone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Operating mode for a Lume Dive control lease.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiveMode {
    #[default]
    Guide,
    Act,
}

/// Mouse button for synthetic pointer actions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiveMouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

const fn default_click_count() -> u8 {
    1
}

/// Single synthetic input primitive executed inside an active `Act` lease.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DiveInputOp {
    PointerMoveAbs { x: f64, y: f64 },
    PointerButton {
        #[serde(default)]
        button: DiveMouseButton,
        pressed: bool,
    },
    PointerClick {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
        #[serde(default)]
        button: DiveMouseButton,
        #[serde(default = "default_click_count")]
        count: u8,
    },
    PointerScroll {
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
    },
    KeySym { keysym: String, pressed: bool },
    KeyCombo { keys: Vec<String> },
    TypeText { text: String },
}

/// Reason a Lume Dive control lease ended or was aborted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiveAbortReason {
    PhysicalPointerMotion,
    PhysicalPointerButton,
    DoubleEscape,
    ClientDisconnected,
    ManualRelease,
    Superseded,
    /// The session was locked: nothing may reach the lock screen.
    SessionLocked,
}

impl DiveAbortReason {
    /// The user (or the system for them) took the controls back: the task stops. The other
    /// reasons are the lease's own bookkeeping and never stop anything by themselves.
    pub const fn is_user_stop(self) -> bool {
        matches!(
            self,
            Self::DoubleEscape | Self::PhysicalPointerMotion | Self::PhysicalPointerButton | Self::SessionLocked
        )
    }
}

/// Public snapshot of the active Lume Dive lease.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveLeaseSnapshot {
    #[serde(default)]
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<DiveMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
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
    /// The window whose menu has the keyboard. `Some(None)`: no menu has it. `None`: this `lume-comp` does not tell.
    /// A subscription tells it late, by up to 150 ms: whoever acts by it asks for a snapshot. The menus of Chrome are
    /// not in it, for there the keyboard stays on the window.
    #[serde(default, deserialize_with = "told", skip_serializing_if = "Option::is_none")]
    pub popup_window: Option<Option<String>>,
    /// The monitors on their cables and turned off, of no width and no height, with the place, the scale and the
    /// modes they had: `outputs` has only the lit ones. `None`: this `lume-comp` does not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs_off: Option<Vec<WmOutput>>,
    /// The lit monitors that show the picture of another ([`WmOutput::mirror`]). No program is told of them, and they
    /// are not in `outputs`. `None`: this `lume-comp` does not tell, and cannot mirror.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs_mirrored: Option<Vec<WmOutput>>,
    /// The external monitors that were turned off and then went from their cables, as one does that sleeps without a
    /// signal: only the monitor itself (its button) brings it back. `None`: this `lume-comp` does not tell, and has no
    /// [`WmAction::ProjectWhenBack`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs_asleep: Option<Vec<WmOutput>>,
    /// The [`WmAction::ProjectWhenBack`] that waits for a monitor, or ended with none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection_wait: Option<WmProjectionWait>,
}

/// How a [`WmAction::ProjectWhenBack`] goes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WmProjectionWait {
    /// The id it was asked with.
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub state: WmProjectionState,
    /// The outputs that are not back.
    #[serde(default)]
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WmProjectionState {
    #[default]
    Waiting,
    /// None came in time: nothing changed, and nothing will by itself.
    NoAnswer,
}

/// A field that is there, `null` or not. `default` is for one that is not.
fn told<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(from).map(Some)
}

impl WmState {
    /// Returns the currently focused output, falling back to the first output.
    pub fn focused_output_ref(&self) -> Option<&WmOutput> {
        self.outputs
            .iter()
            .find(|o| o.focused || (!self.focused_output.is_empty() && o.name == self.focused_output))
            .or_else(|| self.outputs.first())
    }

    /// The window of `app_id`, for an app of a single one: `pid`'s when it has
    /// one of that name, else the first of that name.
    pub fn window_of_app(&self, app_id: &str, pid: u32) -> Option<&WmWindow> {
        let named = || self.windows.iter().filter(|w| w.app_id == app_id);
        named().find(|w| w.pid != 0 && w.pid == pid).or_else(|| named().next())
    }

    /// What brings the window of `app_id` to the person: to the desktop looked at
    /// when it is on another of the same screen, back if minimized, focused and on
    /// top. On another screen it stays there. Empty: it has no window.
    pub fn bring_here(&self, app_id: &str, pid: u32) -> Vec<WmAction> {
        let Some(win) = self.window_of_app(app_id, pid) else { return Vec::new() };
        let mut steps = Vec::with_capacity(2);
        if let Some(out) = self.focused_output_ref()
            && out.name == win.output
            && out.active_workspace > 0
            && out.active_workspace != win.workspace_id
        {
            steps.push(WmAction::MoveWindowToWorkspace { id: win.id.clone(), workspace: out.active_workspace });
        }
        // Both focus it and raise it.
        steps.push(if win.minimized {
            WmAction::RestoreWindow { id: win.id.clone() }
        } else {
            WmAction::FocusWindow { id: win.id.clone() }
        });
        steps
    }

    /// Whether `win` can be on a screen: not minimized, and its workspace is the
    /// one its output shows. One covered by others counts as shown. A workspace
    /// the state does not tell of counts too.
    pub fn is_shown(&self, win: &WmWindow) -> bool {
        let away = self.workspaces.iter().any(|ws| ws.id == win.workspace_id && ws.output == win.output && !ws.active);
        !win.minimized && !away
    }
}

/// Available display mode reported by a compositor output.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WmOutputMode {
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: u32,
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
    #[serde(default)]
    pub modes: Vec<WmOutputMode>,
    /// The output it shows, for one of [`WmState::outputs_mirrored`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<String>,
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

/// A field told as `null` counts as not told.
fn null_as_zero<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    Ok(Option::<u32>::deserialize(d)?.unwrap_or(0))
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
    /// The process behind it; 0 when the compositor does not tell.
    #[serde(default, deserialize_with = "null_as_zero")]
    pub pid: u32,
}

/// Desired output configuration sent via [`WmAction::SetOutputs`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WmOutputSpec {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: u32,
    pub scale: f64,
    pub transform: i32,
    #[serde(default)]
    pub disabled: bool,
    /// The output it shows the picture of, whole and in the middle. A `lume-comp` from before it extends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<String>,
}

/// Action sent from shell/apps to the compositor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    SetOutputs { outputs: Vec<WmOutputSpec> },
    /// The same, for what may have to wait for a monitor that sleeps ([`WmState::outputs_asleep`]): those that are
    /// there change at once, and a panel that goes off does it only after an external one shows a frame.
    /// [`WmState::projection_wait`] tells of it by `id`.
    ProjectWhenBack { id: u64, outputs: Vec<WmOutputSpec>, timeout_ms: u64 },
    /// No more waiting for `id`. What is lit stays.
    ProjectCancel { id: u64 },
    MoveWindowToWorkspace { id: String, workspace: i32 },
    RestoreWindow { id: String },
    SetInput {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kb_layout: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kb_variant: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kb_model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kb_options: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat_rate: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repeat_delay: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accel_profile: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        accel_speed: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        left_handed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        natural_scroll: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tap_to_click: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disable_while_typing: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scroll_factor: Option<f64>,
    },
    SetDecorations {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rounding: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        border_size: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shadow: Option<bool>,
        /// How strong the shadow of the focused window is: 0 is none, 50 the
        /// compositor's own and 100 twice as opaque.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shadow_focused: Option<u8>,
        /// The same for all the other windows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shadow_unfocused: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ssd_enabled: Option<bool>,
    },
    /// The Dock's bottom-edge barrier on an output with another one right
    /// below it: the part `[a, b]` (% of the upper output's width) holds the
    /// pointer, or everything but it when `inside` is false. `mode` is 0 off,
    /// 1 soft (gives way to a long push), 2 firm. Only for relative motion.
    /// lume-comp keeps it as long as the connection that sent it is open.
    SetEdgeBarrier {
        enabled: bool,
        a: f64,
        b: f64,
        inside: bool,
        mode: u8,
        /// The upper outputs whose seam is held (those with a Dock at the
        /// bottom); empty for all of them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        outputs: Vec<String>,
    },
    /// Has `lume-comp` move the client's own layer surface of `namespace` with the pointer,
    /// from output to output, while the button that went down on it is held. Only for the
    /// Plume (`lume_plume`, asked over a connection of the `plume` executable that owns it);
    /// refused (`refused: ...`) otherwise, under the session lock, or when no button is held on
    /// that surface. `keep` is the part of the surface
    /// (surface coordinates) that stays on an output; the whole surface when absent.
    MoveLayer {
        namespace: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep: Option<WmLayerKeep>,
    },
    /// Leaves the asker's layer surfaces of `namespace` out of every screen capture (screenshots,
    /// screencasts, the Sidecar), or puts them back. They stay on the screen. Only for the Plume
    /// (`lume_plume`, from the `plume` executable), for as long as the connection it was asked
    /// on stays open; never under the session lock.
    SetLayerCaptureHidden { namespace: String, hidden: bool },
    /// Ends the session as Super+Shift+E does: `lume-comp` answers, then stops, and greetd
    /// shows the login screen. The shell's Log Out, once the user confirmed it.
    EndSession,
}

/// Part of a layer surface that has to stay on an output while `lume-comp` moves it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WmLayerKeep {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Where a layer surface is, answered to [`WmRequest::LayerGeometry`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WmLayerGeometry {
    #[serde(default)]
    pub namespace: String,
    /// Name of the output that shows it.
    #[serde(default)]
    pub output: String,
    /// Place and size on that output, logical pixels of the output.
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    /// The output in the global logical space.
    #[serde(default)]
    pub output_x: i32,
    #[serde(default)]
    pub output_y: i32,
    #[serde(default)]
    pub output_width: i32,
    #[serde(default)]
    pub output_height: i32,
    #[serde(default)]
    pub scale: f64,
}

/// Touchpad / touchscreen gesture event streamed by `lume-comp`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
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

impl<'de> Deserialize<'de> for TouchGesture {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum WireGesture {
            Kind(String),
            Full {
                #[serde(default)]
                kind: String,
                #[serde(default)]
                output: String,
                #[serde(default)]
                progress: f32,
            },
        }
        match WireGesture::deserialize(deserializer)? {
            WireGesture::Kind(kind) => Ok(Self { kind, output: String::new(), progress: 1.0 }),
            WireGesture::Full { kind, output, progress } => Ok(Self { kind, output, progress }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_projection_that_waits_is_told_as_lume_comp_tells_it() {
        let spec = WmOutputSpec { name: "HDMI-A-1".into(), x: 0, y: 0, width: 3840, height: 2160, refresh_mhz: 60_000, scale: 1.5, transform: 0, disabled: false, mirror: None };
        assert_eq!(
            serde_json::to_string(&WmAction::ProjectWhenBack { id: 7, outputs: vec![spec], timeout_ms: 30_000 }).unwrap(),
            r#"{"type":"project_when_back","id":7,"outputs":[{"name":"HDMI-A-1","x":0,"y":0,"width":3840,"height":2160,"refresh_mhz":60000,"scale":1.5,"transform":0,"disabled":false}],"timeout_ms":30000}"#
        );
        let mirror = WmOutputSpec { name: "DP-2".into(), x: 0, y: 0, width: 1920, height: 1080, refresh_mhz: 60_000, scale: 1.0, transform: 0, disabled: false, mirror: Some("eDP-1".into()) };
        assert!(serde_json::to_string(&mirror).unwrap().ends_with(r#""disabled":false,"mirror":"eDP-1"}"#));
        assert_eq!(serde_json::to_string(&WmAction::ProjectCancel { id: 7 }).unwrap(), r#"{"type":"project_cancel","id":7}"#);
        // One from before them tells nothing of them.
        let old: WmState = serde_json::from_str(r#"{"compositor":"lume-comp","outputs":[]}"#).unwrap();
        assert_eq!((&old.outputs_off, &old.outputs_asleep, &old.projection_wait), (&None, &None, &None));
        let new: WmState = serde_json::from_str(
            r#"{"outputs_off":[],"outputs_mirrored":[{"name":"DP-1","mirror":"eDP-1"}],"outputs_asleep":[{"name":"DP-2"}],"projection_wait":{"id":7,"state":"no_answer","missing":["DP-2"]}}"#,
        )
        .unwrap();
        assert_eq!(new.outputs_off, Some(Vec::new()));
        assert_eq!(new.outputs_mirrored.unwrap()[0].mirror.as_deref(), Some("eDP-1"));
        assert_eq!(new.outputs_asleep.unwrap()[0].name, "DP-2");
        assert_eq!(new.projection_wait, Some(WmProjectionWait { id: 7, state: WmProjectionState::NoAnswer, missing: vec!["DP-2".into()] }));
        assert_eq!(serde_json::from_str::<WmState>(r#"{"outputs_asleep":[],"projection_wait":null}"#).unwrap().projection_wait, None);
    }

    #[test]
    fn new_wm_action_variants_roundtrip() {
        let set_outputs = WmAction::SetOutputs {
            outputs: vec![
                WmOutputSpec {
                    name: "DP-1".into(),
                    x: 0,
                    y: 0,
                    width: 2560,
                    height: 1440,
                    refresh_mhz: 120_000,
                    scale: 1.25,
                    transform: 0,
                    disabled: false,
                    mirror: None,
                },
                WmOutputSpec {
                    name: "eDP-1".into(),
                    x: 2048,
                    y: 0,
                    width: 1920,
                    height: 1080,
                    refresh_mhz: 60_000,
                    scale: 1.0,
                    transform: 1,
                    disabled: true,
                    mirror: None,
                },
            ],
        };
        let move_ws = WmAction::MoveWindowToWorkspace { id: "win-42".into(), workspace: 3 };
        let restore = WmAction::RestoreWindow { id: "win-42".into() };
        let set_input = WmAction::SetInput {
            kb_layout: Some("br".into()),
            kb_variant: Some("abnt2".into()),
            kb_model: Some("pc105".into()),
            kb_options: Some("compose:ralt".into()),
            repeat_rate: Some(30),
            repeat_delay: Some(400),
            accel_profile: Some("flat".into()),
            accel_speed: Some(0.3),
            left_handed: Some(false),
            natural_scroll: Some(true),
            tap_to_click: Some(false),
            disable_while_typing: Some(true),
            scroll_factor: Some(1.25),
        };
        let set_decorations = WmAction::SetDecorations {
            rounding: Some(14),
            border_size: Some(2),
            shadow: Some(true),
            shadow_focused: Some(80),
            shadow_unfocused: Some(0),
            ssd_enabled: Some(true),
        };

        for action in [&set_outputs, &move_ws, &restore, &set_input, &set_decorations] {
            let json = serde_json::to_string(action).unwrap();
            let decoded: WmAction = serde_json::from_str(&json).unwrap();
            assert_eq!(&decoded, action);
        }

        // Verify wire tags, skip_serializing_if, and #[serde(default)] behavior.
        assert_eq!(
            serde_json::to_string(&move_ws).unwrap(),
            r#"{"type":"move_window_to_workspace","id":"win-42","workspace":3}"#
        );
        assert_eq!(
            serde_json::to_string(&restore).unwrap(),
            r#"{"type":"restore_window","id":"win-42"}"#
        );
        let sparse_input: WmAction =
            serde_json::from_str(r#"{"type":"set_input","natural_scroll":true}"#).unwrap();
        assert_eq!(
            sparse_input,
            WmAction::SetInput {
                kb_layout: None,
                kb_variant: None,
                kb_model: None,
                kb_options: None,
                repeat_rate: None,
                repeat_delay: None,
                accel_profile: None,
                accel_speed: None,
                left_handed: None,
                natural_scroll: Some(true),
                tap_to_click: None,
                disable_while_typing: None,
                scroll_factor: None,
            }
        );
        assert_eq!(
            serde_json::to_string(&sparse_input).unwrap(),
            r#"{"type":"set_input","natural_scroll":true}"#
        );
        let sparse_deco = WmAction::SetDecorations {
            rounding: Some(16),
            border_size: None,
            shadow: None,
            shadow_focused: None,
            shadow_unfocused: None,
            ssd_enabled: Some(false),
        };
        assert_eq!(
            serde_json::to_string(&sparse_deco).unwrap(),
            r#"{"type":"set_decorations","rounding":16,"ssd_enabled":false}"#
        );
        assert_eq!(
            serde_json::from_str::<WmAction>(r#"{"type":"set_decorations","rounding":16,"ssd_enabled":false}"#)
                .unwrap(),
            sparse_deco
        );
        let shadows = WmAction::SetDecorations {
            rounding: None,
            border_size: None,
            shadow: None,
            shadow_focused: Some(100),
            shadow_unfocused: Some(0),
            ssd_enabled: None,
        };
        assert_eq!(
            serde_json::to_string(&shadows).unwrap(),
            r#"{"type":"set_decorations","shadow_focused":100,"shadow_unfocused":0}"#
        );

        // A compositor from before the strengths reads what this sends, and the rest of the message
        // stays; what an older app sends still reads here.
        #[derive(Debug, PartialEq, serde::Deserialize, serde::Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Before {
            SetDecorations {
                #[serde(default)]
                rounding: Option<u8>,
                #[serde(default)]
                border_size: Option<u8>,
                #[serde(default)]
                shadow: Option<bool>,
                #[serde(default)]
                ssd_enabled: Option<bool>,
            },
        }
        let everything = WmAction::SetDecorations {
            rounding: Some(9),
            border_size: Some(1),
            shadow: Some(true),
            shadow_focused: Some(100),
            shadow_unfocused: Some(0),
            ssd_enabled: Some(false),
        };
        assert_eq!(
            serde_json::from_str::<Before>(&serde_json::to_string(&everything).unwrap()).unwrap(),
            Before::SetDecorations {
                rounding: Some(9),
                border_size: Some(1),
                shadow: Some(true),
                ssd_enabled: Some(false),
            }
        );
        let old = serde_json::to_string(&Before::SetDecorations {
            rounding: Some(9),
            border_size: None,
            shadow: Some(false),
            ssd_enabled: None,
        })
        .unwrap();
        assert_eq!(
            serde_json::from_str::<WmAction>(&old).unwrap(),
            WmAction::SetDecorations {
                rounding: Some(9),
                border_size: None,
                shadow: Some(false),
                shadow_focused: None,
                shadow_unfocused: None,
                ssd_enabled: None,
            }
        );
        let default_disabled: WmAction = serde_json::from_str(
            r#"{"type":"set_outputs","outputs":[{"name":"eDP-1","x":0,"y":0,"width":1920,"height":1080,"refresh_mhz":60000,"scale":1.0,"transform":0}]}"#,
        )
        .unwrap();
        assert_eq!(
            default_disabled,
            WmAction::SetOutputs {
                outputs: vec![WmOutputSpec {
                    name: "eDP-1".into(),
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                    refresh_mhz: 60_000,
                    scale: 1.0,
                    transform: 0,
                    disabled: false,
                    mirror: None,
                }],
            }
        );

        // TouchGesture accepts both string form (lume-comp) and struct form.
        let ev_str: WmEvent =
            serde_json::from_str(r#"{"event":"touch_gesture","gesture":"edge_bottom_up"}"#).unwrap();
        assert_eq!(
            ev_str,
            WmEvent::TouchGesture {
                gesture: TouchGesture {
                    kind: "edge_bottom_up".into(),
                    output: String::new(),
                    progress: 1.0,
                },
            }
        );
    }

    #[test]
    fn popup_tones_read_as_lume_comp_writes_them() {
        assert_eq!(serde_json::to_string(&WmRequest::PopupTones).unwrap(), r#"{"op":"popup_tones"}"#);
        let ev: WmEvent = serde_json::from_str(
            r#"{"event":"popup_tone","namespace":"lume_control_centre","dark":true,"target":1.0,"luma":0.11,"fade_ms":150}"#,
        )
        .unwrap();
        assert_eq!(
            ev,
            WmEvent::PopupTone {
                tone: PopupTone {
                    namespace: "lume_control_centre".into(),
                    dark: true,
                    target: 1.0,
                    luma: Some(0.11),
                    fade_ms: 150,
                },
            }
        );
        // Not measured yet: lume-comp's NaN goes out as null.
        let reply: PopupTonesReply = serde_json::from_str(
            r#"{"ok":true,"tones":[{"namespace":"lume_bar","dark":false,"target":0.0,"luma":null,"fade_ms":150}]}"#,
        )
        .unwrap();
        assert!(reply.ok);
        assert_eq!(reply.tones[0].namespace, "lume_bar");
        assert_eq!(reply.tones[0].luma, None);
        assert_eq!(reply.popup_default, None, "an older one");
        let reply: PopupTonesReply =
            serde_json::from_str(r#"{"ok":true,"window_glass":true,"popup_default":0.55,"tones":[]}"#).unwrap();
        assert_eq!(reply.popup_default, Some(0.55));
    }

    #[test]
    fn layer_requests_match_the_wire_of_lume_comp() {
        let mv = WmRequest::Action {
            action: WmAction::MoveLayer {
                namespace: "lume_plume".into(),
                keep: Some(WmLayerKeep { x: 211, y: 10, width: 478, height: 40 }),
            },
        };
        assert_eq!(
            serde_json::to_string(&mv).unwrap(),
            r#"{"op":"action","action":{"type":"move_layer","namespace":"lume_plume","keep":{"x":211,"y":10,"width":478,"height":40}}}"#
        );
        let bare = WmAction::MoveLayer { namespace: "lume_plume".into(), keep: None };
        assert_eq!(
            serde_json::to_string(&bare).unwrap(),
            r#"{"type":"move_layer","namespace":"lume_plume"}"#
        );
        let hide = WmAction::SetLayerCaptureHidden { namespace: "lume_plume".into(), hidden: true };
        assert_eq!(
            serde_json::to_string(&hide).unwrap(),
            r#"{"type":"set_layer_capture_hidden","namespace":"lume_plume","hidden":true}"#
        );
        assert_eq!(
            serde_json::to_string(&WmRequest::LayerGeometry { namespace: "lume_plume".into() }).unwrap(),
            r#"{"op":"layer_geometry","namespace":"lume_plume"}"#
        );
        let geo: WmLayerGeometry = serde_json::from_str(
            r#"{"namespace":"lume_plume","output":"Virtual-2","x":100,"y":42,"width":900,"height":824,"output_x":2560,"output_y":0,"output_width":1920,"output_height":1200,"scale":1.0}"#,
        )
        .unwrap();
        assert_eq!((geo.output.as_str(), geo.x, geo.output_x, geo.output_width), ("Virtual-2", 100, 2560, 1920));
    }

    #[test]
    fn an_app_is_brought_to_the_desktop_looked_at() {
        let out = |name: &str, focused, active_workspace| WmOutput { name: name.into(), focused, active_workspace, ..Default::default() };
        let mut wm = WmState {
            outputs: vec![out("A", true, 2), out("B", false, 1)],
            windows: vec![WmWindow { id: "win-3".into(), app_id: "x".into(), workspace_id: 2, output: "A".into(), ..Default::default() }],
            ..Default::default()
        };
        let id = || "win-3".to_string();
        let (focus, restore) = (WmAction::FocusWindow { id: id() }, WmAction::RestoreWindow { id: id() });
        let here = WmAction::MoveWindowToWorkspace { id: id(), workspace: 2 };
        assert!(wm.bring_here("y", 7).is_empty());
        assert_eq!(wm.bring_here("x", 7), [focus.clone()]);
        wm.windows[0].minimized = true;
        assert_eq!(wm.bring_here("x", 7), [restore.clone()]);
        wm.windows[0].workspace_id = 1;
        assert_eq!(wm.bring_here("x", 7), [here.clone(), restore]);
        wm.windows[0].minimized = false;
        assert_eq!(wm.bring_here("x", 7), [here, focus.clone()]);
        wm.windows[0].output = "B".into();
        assert_eq!(wm.bring_here("x", 7), [focus]);
        wm.windows[0].minimized = true;
        assert_eq!(wm.bring_here("x", 7), [WmAction::RestoreWindow { id: id() }], "on the other screen it stays there");
    }

    #[test]
    fn of_two_windows_of_a_name_the_process_own_one_is_taken() {
        let win = |id: &str, pid| WmWindow { id: id.into(), app_id: "x".into(), pid, ..Default::default() };
        let mut wm = WmState { windows: vec![win("a", 5), win("b", 7)], ..Default::default() };
        assert_eq!(wm.window_of_app("x", 7).unwrap().id, "b");
        assert_eq!(wm.window_of_app("x", 9).unwrap().id, "a");
        // A lume-comp that tells no pid.
        wm.windows = vec![win("a", 0), win("b", 0)];
        assert_eq!(wm.window_of_app("x", 7).unwrap().id, "a");
        assert_eq!(wm.window_of_app("x", 0).unwrap().id, "a");
    }

    #[test]
    fn a_pid_is_any_the_wire_can_carry_and_none_is_zero() {
        let pid = |json: &str| serde_json::from_str::<WmWindow>(json).unwrap().pid;
        assert_eq!(pid(r#"{"id": "a", "pid": 4242}"#), 4242);
        assert_eq!(pid(r#"{"id": "a", "pid": 4294967295}"#), u32::MAX);
        assert_eq!(pid(r#"{"id": "a", "pid": null}"#), 0);
        assert_eq!(pid(r#"{"id": "a"}"#), 0);
    }
}
