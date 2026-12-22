// SPDX-License-Identifier: GPL-3.0-or-later
//! What a test may never reach: the session of whoever runs it.
//!
//! The suite inherits the environment of the user, and there `wtype`, `lume-comp` and `claude` are
//! the real ones. So the places that open a way out ask here first, and in a test the answer is no
//! unless the test brought its own: a socket for the compositor, a program in the temporary folder.
//! Outside tests nothing changes.

use std::path::Path;

use lume_wm::lume_comp::LumeCompBackend;

/// Whether the session may be used for `what`.
pub(crate) fn reach(what: &str) -> Result<(), String> {
    if cfg!(test) { Err(format!("no {what} in tests")) } else { Ok(()) }
}

/// Whether the program `bin` may start. A test starts only what it wrote itself.
pub(crate) fn program(bin: &str) -> Result<(), String> {
    if Path::new(bin).starts_with(std::env::temp_dir()) && !bin.contains("..") { Ok(()) } else { reach(bin) }
}

/// The compositor of the session. A test gets a socket that can never exist; what it does not
/// find there is an error and not "no compositor", so no other way of giving input is tried.
pub(crate) fn comp() -> LumeCompBackend {
    if cfg!(test) { LumeCompBackend::with_socket("/dev/null/no-lume-comp-in-tests") } else { LumeCompBackend::new() }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lume_dive_core::config::DiveConfig;
    use lume_wm::{DiveInputOp, DiveMode, DiveMouseButton, WmAction, WmState, WmWindow};
    use tokio::sync::{Mutex, broadcast};

    use super::*;
    use crate::daemon::{SharedState, app_command, dispatch_ops};
    use crate::input_fallback::execute_fallback_batch;
    use crate::model_cli::{Reach, claude, claude_bin};

    /// A Dive that may do everything, with a window in front and nothing injected.
    fn unprepared() -> Arc<Mutex<SharedState>> {
        let mut st = SharedState::new(DiveConfig::default(), broadcast::channel(4).0);
        st.config.enabled = true;
        st.status.mode = DiveMode::Act;
        let window = WmWindow { id: "1".into(), app_id: "firefox".into(), pid: std::process::id(), focused: true, ..WmWindow::default() };
        st.wm_state = WmState { windows: vec![window], focused_window: Some("1".into()), ..WmState::default() };
        Arc::new(Mutex::new(st))
    }

    fn key() -> DiveInputOp {
        DiveInputOp::KeyCombo { keys: vec!["Tab".into()] }
    }

    #[tokio::test]
    async fn a_test_gives_no_input_to_the_compositor_of_the_session() {
        let shared = unprepared();
        let comp = shared.lock().await.comp.clone();
        assert_ne!(comp.socket_path(), LumeCompBackend::new().socket_path());
        assert!(comp.snapshot().await.is_err());
        assert!(comp.send_action(WmAction::CloseWindow { id: "1".into() }).await.is_err());
        // refused there, and not sent around it through wtype
        let refused = dispatch_ops(&shared, &[key()]).await.unwrap_err();
        assert!(refused.starts_with("lume-comp refused the input"), "{refused}");
    }

    #[tokio::test]
    async fn a_test_gives_no_input_without_the_compositor_either() {
        let wm = WmState::default();
        let refused = |what: &str| Err(format!("no {what} in tests"));
        assert_eq!(execute_fallback_batch(&[key()], &wm).await, refused("wtype"));
        assert_eq!(execute_fallback_batch(&[DiveInputOp::TypeText { text: "x".into() }], &wm).await, refused("wtype"));
        for op in [
            DiveInputOp::PointerMoveAbs { x: 1.0, y: 1.0 },
            DiveInputOp::PointerButton { button: DiveMouseButton::Left, pressed: true },
            DiveInputOp::PointerScroll { dx: 0.0, dy: 80.0 },
        ] {
            assert_eq!(execute_fallback_batch(&[op], &wm).await, refused("uinput"));
        }
    }

    #[test]
    fn a_test_opens_no_app() {
        for bin in ["firefox", "/usr/bin/firefox"] {
            assert_eq!(app_command(bin).err(), Some(format!("no {bin} in tests")));
        }
    }

    #[test]
    fn a_test_starts_no_model_but_its_own() {
        let config = DiveConfig::default();
        assert_eq!(claude(&claude_bin(&config), Reach::Nothing).err().as_deref(), Some("no claude in tests"));
        let temp = std::env::temp_dir();
        assert!(program(&temp.join("cli").to_string_lossy()).is_ok());
        assert!(program(&temp.join("../usr/bin/claude").to_string_lossy()).is_err());
    }
}
