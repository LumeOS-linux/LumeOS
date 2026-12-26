// SPDX-License-Identifier: GPL-3.0-or-later
//! `lume-wm`: compositor-agnostic Window Manager abstraction layer and
//! [`lume_comp::LumeCompBackend`] for LumeOS.

mod dive_feed;
pub mod drag;
pub mod lume_comp;
pub mod protocol;

use std::path::Path;

pub use dive_feed::{DiveHearer, DiveTeller, Heard, dive_feed};
pub use lume_comp::{DiveFailure, DiveLeaseClient, DiveStreamEvent, InputRefused, LumeCompBackend, SHORT_TEXT, ToneNews, classify_dive_error, lease_survives};
pub use protocol::{
    DiveAbortReason, DiveInputOp, DiveLeaseSnapshot, DiveMode, DiveMouseButton, DiveReason, PopupTone, PopupTonesReply, TouchGesture,
    WmAction, WmEvent, WmLayerGeometry, WmLayerKeep, WmOutput, WmOutputMode, WmOutputSpec,
    WmRequest, WmResponse, WmState,
    WmWindow, WmWorkspace,
};

/// Active Wayland compositor backend detected for the current session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompositorKind {
    Hyprland,
    LumeComp,
    Unknown,
}

/// Detects the active compositor for the current session:
/// 1. If `LUME_COMP_SOCK` is set and points to an existing path -> [`CompositorKind::LumeComp`].
/// 2. Else if `HYPRLAND_INSTANCE_SIGNATURE` is non-empty -> [`CompositorKind::Hyprland`].
/// 3. Else if `$XDG_RUNTIME_DIR/lume-comp.sock` exists -> [`CompositorKind::LumeComp`].
/// 4. Else [`CompositorKind::Unknown`].
pub fn detect_compositor() -> CompositorKind {
    let lume_sock = std::env::var("LUME_COMP_SOCK").ok();
    let hypr_sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    detect_compositor_with(lume_sock.as_deref(), hypr_sig.as_deref(), runtime_dir.as_deref())
}

fn detect_compositor_with(
    lume_sock: Option<&str>,
    hypr_sig: Option<&str>,
    runtime_dir: Option<&str>,
) -> CompositorKind {
    if let Some(sock) = lume_sock.map(str::trim).filter(|s| !s.is_empty())
        && Path::new(sock).exists()
    {
        return CompositorKind::LumeComp;
    }

    if hypr_sig.map(str::trim).is_some_and(|s| !s.is_empty()) {
        return CompositorKind::Hyprland;
    }

    let rt = runtime_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("/tmp");
    if Path::new(rt).join("lume-comp.sock").exists() {
        return CompositorKind::LumeComp;
    }

    CompositorKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_wire_json_roundtrip_matches_lume_comp_ipc_spec() {
        // Requests
        assert_eq!(serde_json::to_string(&WmRequest::Snapshot).unwrap(), r#"{"op":"snapshot"}"#);
        assert_eq!(serde_json::to_string(&WmRequest::Subscribe).unwrap(), r#"{"op":"subscribe"}"#);

        let act_req = WmRequest::Action {
            action: WmAction::SetTheme { dark: true, accent: "#3b82f6".into() },
            turn: None,
        };
        let act_json = serde_json::to_string(&act_req).unwrap();
        assert_eq!(
            act_json,
            r##"{"op":"action","action":{"type":"set_theme","dark":true,"accent":"#3b82f6"}}"##
        );
        assert_eq!(serde_json::from_str::<WmRequest>(&act_json).unwrap(), act_req);

        // Of a turn of the Dive: beside the action, and never in it
        let of_turn = WmRequest::Action { action: WmAction::CloseWindow { id: "w1".into() }, turn: Some(7) };
        let json = serde_json::to_string(&of_turn).unwrap();
        assert_eq!(json, r#"{"op":"action","action":{"type":"close_window","id":"w1"},"turn":7}"#);
        assert_eq!(serde_json::from_str::<WmRequest>(&json).unwrap(), of_turn);

        // All WmAction variants
        let actions = vec![
            (WmAction::FocusWorkspace { id: 3 }, r#"{"type":"focus_workspace","id":3}"#),
            (WmAction::FocusWindow { id: "w1".into() }, r#"{"type":"focus_window","id":"w1"}"#),
            (WmAction::CloseWindow { id: "w1".into() }, r#"{"type":"close_window","id":"w1"}"#),
            (WmAction::MinimizeWindow { id: "w1".into() }, r#"{"type":"minimize_window","id":"w1"}"#),
            (WmAction::ToggleFloat { id: "w1".into() }, r#"{"type":"toggle_float","id":"w1"}"#),
            (WmAction::ToggleFullscreen { id: "w1".into() }, r#"{"type":"toggle_fullscreen","id":"w1"}"#),
            (WmAction::Exec { cmd: "kitty".into() }, r#"{"type":"exec","cmd":"kitty"}"#),
            (WmAction::SetBlur { enabled: false }, r#"{"type":"set_blur","enabled":false}"#),
            (WmAction::SetAnimations { enabled: true }, r#"{"type":"set_animations","enabled":true}"#),
            (
                WmAction::SetEdgeBarrier { enabled: true, a: 30.0, b: 70.5, inside: false, mode: 2, outputs: vec![] },
                r#"{"type":"set_edge_barrier","enabled":true,"a":30.0,"b":70.5,"inside":false,"mode":2}"#,
            ),
            (
                WmAction::SetEdgeBarrier {
                    enabled: true,
                    a: 30.0,
                    b: 70.0,
                    inside: true,
                    mode: 1,
                    outputs: vec!["HDMI-A-1".into()],
                },
                r#"{"type":"set_edge_barrier","enabled":true,"a":30.0,"b":70.0,"inside":true,"mode":1,"outputs":["HDMI-A-1"]}"#,
            ),
        ];
        for (action, expected_json) in actions {
            let s = serde_json::to_string(&action).unwrap();
            assert_eq!(s, expected_json);
            assert_eq!(serde_json::from_str::<WmAction>(&s).unwrap(), action);
        }

        // Full WmState + WmResponse + WmEvent roundtrip
        let state = WmState {
            compositor: "lume-comp".into(),
            outputs: vec![WmOutput {
                id: 1,
                name: "DP-1".into(),
                make: "Dell".into(),
                model: "U2723QE".into(),
                serial: "ABC123".into(),
                x: 0,
                y: 0,
                width: 3840,
                height: 2160,
                refresh_hz: 60.0,
                scale: 1.5,
                transform: 0,
                focused: true,
                active_workspace: 2,
                modes: vec![
                    WmOutputMode { width: 3840, height: 2160, refresh_mhz: 60_000 },
                    WmOutputMode { width: 2560, height: 1440, refresh_mhz: 60_000 },
                ],
            }],
            workspaces: vec![WmWorkspace {
                id: 2,
                name: "2".into(),
                output: "DP-1".into(),
                active: true,
                windows: 1,
            }],
            windows: vec![WmWindow {
                id: "0xdeadbeef".into(),
                app_id: "kitty".into(),
                title: "zsh".into(),
                workspace_id: 2,
                output: "DP-1".into(),
                x: 20,
                y: 40,
                width: 1200,
                height: 800,
                focused: true,
                floating: true,
                fullscreen: false,
                minimized: false,
                pid: 0,
            }],
            focused_output: "DP-1".into(),
            focused_window: Some("0xdeadbeef".into()),
            popup_window: Some(Some("0xdeadbeef".into())),
        };

        let resp = WmResponse { ok: true, state: Some(state.clone()), ..WmResponse::default() };
        let resp_json = serde_json::to_string(&resp).unwrap();
        assert_eq!(serde_json::from_str::<WmResponse>(&resp_json).unwrap(), resp);

        let ev_state = WmEvent::State { state };
        let ev_state_json = serde_json::to_string(&ev_state).unwrap();
        assert!(ev_state_json.starts_with(r#"{"event":"state","state":{"#));
        assert_eq!(serde_json::from_str::<WmEvent>(&ev_state_json).unwrap(), ev_state);

        let ev_gesture = WmEvent::TouchGesture {
            gesture: TouchGesture {
                kind: "swipe_3_left".into(),
                output: "DP-1".into(),
                progress: 0.5,
            },
        };
        let ev_gesture_json = serde_json::to_string(&ev_gesture).unwrap();
        assert_eq!(
            ev_gesture_json,
            r#"{"event":"touch_gesture","gesture":{"kind":"swipe_3_left","output":"DP-1","progress":0.5}}"#
        );
        assert_eq!(serde_json::from_str::<WmEvent>(&ev_gesture_json).unwrap(), ev_gesture);
    }

    #[test]
    fn detect_compositor_respects_precedence_rules() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lume-wm-detect-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let explicit_sock = dir.join("custom.sock");
        let default_sock = dir.join("lume-comp.sock");
        std::fs::write(&explicit_sock, b"").unwrap();
        std::fs::write(&default_sock, b"").unwrap();

        let empty_dir = dir.join("empty");
        std::fs::create_dir_all(&empty_dir).unwrap();

        // 1. Explicit LUME_COMP_SOCK wins even if HYPRLAND_INSTANCE_SIGNATURE is set.
        assert_eq!(
            detect_compositor_with(
                explicit_sock.to_str(),
                Some("hypr-sig-123"),
                empty_dir.to_str(),
            ),
            CompositorKind::LumeComp
        );

        // 2. Non-existent LUME_COMP_SOCK falls through to HYPRLAND_INSTANCE_SIGNATURE.
        let missing = dir.join("does-not-exist.sock");
        assert_eq!(
            detect_compositor_with(missing.to_str(), Some("hypr-sig-123"), dir.to_str()),
            CompositorKind::Hyprland
        );

        // 3. HYPRLAND_INSTANCE_SIGNATURE wins over default $XDG_RUNTIME_DIR/lume-comp.sock.
        assert_eq!(
            detect_compositor_with(None, Some("hypr-sig-123"), dir.to_str()),
            CompositorKind::Hyprland
        );

        // 4. Without HYPRLAND_INSTANCE_SIGNATURE, existing $XDG_RUNTIME_DIR/lume-comp.sock -> LumeComp.
        assert_eq!(
            detect_compositor_with(None, Some(""), dir.to_str()),
            CompositorKind::LumeComp
        );
        assert_eq!(
            detect_compositor_with(None, None, dir.to_str()),
            CompositorKind::LumeComp
        );

        // 5. Nothing present -> Unknown.
        assert_eq!(
            detect_compositor_with(None, None, empty_dir.to_str()),
            CompositorKind::Unknown
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
