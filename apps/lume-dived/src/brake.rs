// SPDX-License-Identifier: GPL-3.0-or-later
//! The brake: the one door for whatever the Dive does outside itself.
//!
//! A click, a key, a window action, an app that opens: each is an [`Action`], and none goes out
//! without passing [`Brake::admit`]. A new rule about what the Dive may do belongs there, in its
//! place in the order, and holds for every way an action can be asked for.
//!
//! What comes back knows the generation its task began with. A stop, a new prompt or the user
//! speaking bumps `halt`, and that check is made once more at the very end, after everything the
//! action had to wait for. Checks spread over the callers were forgotten more than once;
//! `nothing_acts_around_the_brake` fails when a new call goes around.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use lume_dive_core::safety::AGENTS_OFF;
use lume_wm::lume_comp::{DiveLeaseClient, InputReason, InputRefused, LumeCompBackend, PinnedWindow};
use lume_wm::{DiveInputOp, WmAction};
use tokio::sync::Mutex;

use crate::daemon::{DIVE_OFF, OLD_SESSION, STOPPED, SharedState, hands_off, is_allowed_window_action, refresh_windows, shows_a_terminal, task_gen};
use crate::glide::Halt;
use crate::scene::Element;
use crate::window::{NO_STEP, focused_id, note_sent, step_in_front, step_window, window_changed, window_for};

/// How long a menu, or the user's own hand, gets to let go of the pointer before the screen is read
/// again, and how long a batch waits for the one before it to end, each time.
const GRAB_PAUSE: Duration = Duration::from_millis(250);
const BATCH_PAUSE: Duration = Duration::from_millis(80);
const BATCH_WAITS: u32 = 10;

/// What is about to be done.
#[derive(Debug)]
pub(crate) enum Action<'a> {
    /// The controls are taken, and nothing is sent yet.
    Lease,
    Input(&'a [DiveInputOp]),
    Window(&'a WmAction),
    /// A window action the user named in a shortcut, on the window they see in front.
    Shortcut(&'a WmAction),
    /// An app opens: which one is for `open.rs`.
    Open,
    /// The app does it itself, asked through the accessibility tree.
    Element { element: &'a Element, touch: Touch },
}

/// What the app is asked to do with an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Touch {
    /// It gets the keyboard.
    Focus,
    /// It scrolls into view.
    Reveal,
}

#[derive(Debug, Clone)]
pub(crate) struct Brake {
    halt: Halt,
    epoch: u64,
}

/// An action that may go out, and the window its input is for.
#[derive(Debug)]
pub(crate) struct Admitted {
    pub(crate) brake: Brake,
    pub(crate) target: Option<PinnedWindow>,
}

impl Brake {
    /// Every rule, in this order; the first that refuses gives the reason. Outside a task the
    /// generation is the one of now, so whoever has to wait before the action reads it first and
    /// calls this with `in_task`.
    pub(crate) async fn admit(shared: &Arc<Mutex<SharedState>>, action: &Action<'_>) -> Result<Admitted, String> {
        match Self::rules(shared, action).await {
            // A click of the step may have moved the focus, and that news may still be on its way.
            Err(why) if window_changed(&why) => {
                refresh_windows(shared).await;
                Self::rules(shared, action).await
            }
            outcome => outcome,
        }
    }

    async fn rules(shared: &Arc<Mutex<SharedState>>, action: &Action<'_>) -> Result<Admitted, String> {
        let epoch = task_gen(shared).await;
        let st = shared.lock().await;
        // 1. The Dive is on.
        if !st.config.enabled {
            return Err(DIVE_OFF.into());
        }
        // 2. It may act, and nobody stopped the task.
        if !st.may_act(epoch) {
            return Err(STOPPED.into());
        }
        // 3. The window and its program: for input, the one its step began with (`window.rs`).
        let target = window_of(&st, action)?;
        // 4. The focus and the field: `field_of(&st, action)?` goes here.
        // 5. The risk of the target: `risk_of(&st, action)?` goes here.
        //
        // The state is locked from 1 to here and nothing waits, so 2 and 3 still hold for what 4
        // and 5 say. A rule that has to read the screen reads it before `admit` and hands the
        // result in with the action; it must never let go of the lock in the middle.
        // 6. It goes out: `check` is asked again right before.
        Ok(Admitted { brake: Self { halt: Arc::clone(&st.halt), epoch }, target })
    }

    /// Call it right before the action, with nothing to wait for in between.
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.halt.load(Ordering::Acquire) == self.epoch { Ok(()) } else { Err(STOPPED.into()) }
    }

    /// Returns once the task is stopped.
    async fn pulled(&self) {
        while self.check().is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Asks the compositor for a window action.
    pub(crate) async fn window(&self, comp: &LumeCompBackend, action: WmAction) -> Result<(), String> {
        self.check()?;
        comp.send_action(action).await.map_err(|err| format!("lume-comp window action failed: {err}"))
    }

    /// Starts an app.
    pub(crate) fn start(&self, cmd: &mut tokio::process::Command) -> Result<tokio::process::Child, String> {
        self.check()?;
        cmd.spawn().map_err(|err| err.to_string())
    }
}

/// The window the input of `action` is for, or why the Dive leaves that window alone.
fn window_of(st: &SharedState, action: &Action<'_>) -> Result<Option<PinnedWindow>, String> {
    match action {
        Action::Input(ops) => window_for(st, ops),
        Action::Window(action) | Action::Shortcut(action) if !is_allowed_window_action(action) => {
            Err("the Dive only focuses, moves, minimizes, restores, closes, floats or fullscreens windows".into())
        }
        Action::Window(action) => shows_a_terminal(&st.wm_state, action).map_or(Ok(None), |why| Err(why.into())),
        Action::Element { touch, .. } => {
            let wm = &st.wm_state;
            // The keyboard goes to an element only while the window of the step is in front.
            if *touch == Touch::Focus {
                step_in_front(wm)?;
            }
            let held = step_window();
            let home = held.as_deref().or_else(|| focused_id(wm)).and_then(|id| wm.windows.iter().find(|w| w.id == id));
            // An app that only takes no orders may still scroll.
            let why = home.and_then(hands_off).filter(|why| !(*touch == Touch::Reveal && *why == AGENTS_OFF));
            why.map_or(Ok(None), |why| Err(why.into()))
        }
        Action::Lease | Action::Shortcut(_) | Action::Open => Ok(None),
    }
}

/// The lease while one task has it: the only way to send input to the compositor.
pub(crate) struct HeldLease {
    client: DiveLeaseClient,
    brake: Brake,
}

impl HeldLease {
    pub(crate) fn new(client: DiveLeaseClient, brake: Brake) -> Self {
        Self { client, brake }
    }

    /// Sends one batch to the window it was admitted for, and only where the compositor can hold it to
    /// that window. Waits for a batch that is still being delivered, and gives a pointer that is held a
    /// moment before the caller looks at the screen again. A stop while the compositor carries it out ends the wait, and the lease must
    /// be dropped then, which closes its socket: `return_lease` does so for every stopped task.
    pub(crate) async fn send(&mut self, ops: Vec<DiveInputOp>, target: Option<&PinnedWindow>) -> std::io::Result<()> {
        let stopped = || std::io::Error::other(STOPPED);
        let Self { client, brake } = self;
        brake.check().map_err(|_| stopped())?;
        if !ops.is_empty() {
            if target.is_none() {
                return Err(std::io::Error::other(NO_STEP));
            }
            if !client.pins_target() {
                return Err(std::io::Error::other(OLD_SESSION));
            }
        }
        let sending = async {
            let mut waits = 0;
            loop {
                brake.check().map_err(|_| stopped())?;
                let sent = client.send_input_to(ops.clone(), target).await;
                let refused = sent.as_ref().err().and_then(InputRefused::of);
                match refused.and_then(|r| r.reason) {
                    Some(InputReason::BatchRunning) if waits < BATCH_WAITS && refused.is_some_and(InputRefused::sent_nothing) => {
                        waits += 1;
                        tokio::time::sleep(BATCH_PAUSE).await;
                    }
                    Some(InputReason::PointerGrabbed) => {
                        tokio::time::sleep(GRAB_PAUSE).await;
                        return sent;
                    }
                    _ => return sent,
                }
            }
        };
        let sent = tokio::select! {
            biased;
            sent = sending => sent,
            () = brake.pulled() => Err(stopped()),
        };
        note_sent(&ops, &sent);
        sent
    }

    pub(crate) fn into_client(self) -> DiveLeaseClient {
        self.client
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn nothing_acts_around_the_brake() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut read = 0;
        for file in std::fs::read_dir(src).unwrap().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name == "brake.rs" || !name.ends_with(".rs") {
                continue;
            }
            let text = std::fs::read_to_string(file.path()).unwrap();
            let code = text.split("mod tests {").next().unwrap();
            let lines: Vec<&str> = code.lines().collect();
            read += 1;
            for (at, line) in lines.iter().enumerate() {
                assert!(!["\"DoAction\"", "uinput", "\"wtype\""].iter().any(|way| line.contains(way)), "{name}:{}: another way out", at + 1);
                let around = [".send_action(", ".send_input_to(", ".send_input("].iter().any(|call| line.contains(call))
                    || name == "daemon.rs" && line.contains("cmd.spawn()");
                assert!(!around, "{name}:{}: goes around brake.rs: {}", at + 1, line.trim());
                // Only a step chooses the window its input is for.
                let chosen = name == "window.rs" || !line.contains("chosen_as_the_step_began(");
                assert!(chosen, "{name}:{}: chooses a window outside a step: {}", at + 1, line.trim());
                // What the accessibility tree does needs the check on the line before it.
                if line.contains("\"GrabFocus\"") || line.contains("\"ScrollTo\"") {
                    assert!(lines[at - 1].contains("brake.check()"), "{name}:{}: no brake: {}", at + 1, line.trim());
                }
            }
        }
        assert!(read > 20, "the sources are there");
    }
}
