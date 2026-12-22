// SPDX-License-Identifier: GPL-3.0-or-later
//! The window a step is for.
//!
//! A step chooses its window once, on the screen it began with, and every click, key and text of it
//! goes there or nowhere. A window that takes the focus in the middle of a text used to get the rest
//! of it and the Enter. `lume-comp` checks the same window again as it delivers each input.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lume_wm::lume_comp::{InputReason, InputRefused, PinnedWindow};
use lume_wm::{DiveInputOp, WmState};
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::{OLD_SESSION, STOPPED, SharedState, input_target_of, refresh_windows};
use crate::trace;

tokio::task_local! {
    /// The window the running step is for.
    static STEP: Arc<StepWindow>;
}

/// The window of a step: chosen once, on the screen the step began with, and the same to its last
/// key. Whatever takes the focus meanwhile gets nothing.
struct StepWindow {
    began: WmState,
    id: std::sync::OnceLock<PinnedWindow>,
    /// Whether something that must not happen twice (a click, a key, a text) may have gone out.
    sent: AtomicBool,
}

/// The first words of an error, for whoever decides whether to try again: the window of the step was
/// left behind or covered, or closed. Nothing of the step was sent in either case.
pub(crate) const WINDOW_LOST: &str =
    "refused: the window changed: the one of this step is not in front any more, and nothing was sent. Read the screen again and go on";
pub(crate) const WINDOW_GONE: &str =
    "refused: the window changed: the one of this step is gone, and nothing was sent. Read the screen again and go on";
/// The same after part of the step went out: repeating it would type or click twice.
pub(crate) const WINDOW_CHANGED_MIDWAY: &str =
    "refused: the window changed after part of this step was sent. Do not repeat it: read the screen again and go on from what it shows";

impl StepWindow {
    /// Settles on `id`, or says why not when the step is for another window already.
    fn hold(&self, id: &str) -> Result<(), String> {
        let held = self.id.get_or_init(|| PinnedWindow::chosen_as_the_step_began(id));
        if held.id() == id {
            return Ok(());
        }
        let app = |id: &str| self.began.windows.iter().find(|w| w.id == id).map_or("another window", |w| w.app_id.as_str());
        Err(self.told(format!("{WINDOW_LOST}: it is for '{}', and '{}' has come to the front", app(held.id()), app(id))))
    }

    /// `err` as it is once something of the step was sent.
    fn told(&self, err: String) -> String {
        if !self.sent.load(Ordering::Acquire) {
            return err;
        }
        let detail = [WINDOW_LOST, WINDOW_GONE].iter().find_map(|why| err.strip_prefix(why));
        detail.map_or_else(|| err.clone(), |detail| format!("{WINDOW_CHANGED_MIDWAY}{detail}"))
    }
}

/// Input that no step asked for has no window it was meant for.
pub(crate) const NO_STEP: &str = "refused: this input is not part of a step, so nobody knows the window it is for";

pub(crate) fn focused_id(wm: &WmState) -> Option<&str> {
    let known = |id: &&str| wm.windows.iter().any(|w| w.id == *id);
    wm.focused_window.as_deref().filter(known).or_else(|| wm.windows.iter().find(|w| w.focused).map(|w| w.id.as_str()))
}

/// Runs one step, whose input goes to a single window: `held` when it is known already (what came
/// before it in the batch chose it), or else the one its first target is in. Gives back that window.
pub(crate) async fn in_step<F: std::future::Future>(
    shared: &Arc<Mutex<SharedState>>,
    held: Option<String>,
    step: F,
) -> (F::Output, Option<String>) {
    // A step holds the search, the picture and the scroll: on the heap, so that nesting it does not
    // eat the stack of the thread.
    let step = Box::pin(step);
    refresh_windows(shared).await;
    let began = shared.lock().await.wm_state.clone();
    let id = held.map(|id| PinnedWindow::chosen_as_the_step_began(id).into()).unwrap_or_default();
    let window = Arc::new(StepWindow { began, id, sent: AtomicBool::new(false) });
    let out = STEP.scope(Arc::clone(&window), step).await;
    (out, window.id.get().map(|w| w.id().to_string()))
}

/// The step is for window `id`, where its target was found. Refused when it is for another one.
pub(crate) fn hold_step_to(id: &str) -> Result<(), String> {
    STEP.try_with(|step| step.hold(id)).unwrap_or(Ok(()))
}

/// A target looked for by its name or its looks is in the window that had the focus as the step
/// began, not in what comes to the front while it is looked for.
pub(crate) fn hold_step_to_focus() -> Result<(), String> {
    STEP.try_with(|step| match focused_id(&step.began) {
        _ if step.id.get().is_some() => Ok(()),
        Some(id) => step.hold(id),
        None => Err("refused: no window had the focus when this step began".into()),
    })
    .unwrap_or(Ok(()))
}

/// The window the running step is for, once it is known.
pub(crate) fn step_window() -> Option<String> {
    STEP.try_with(|step| step.id.get().map(|w| w.id().to_string())).ok().flatten()
}

/// The window `ops` go to: the one of the step, if it can still take them. It is never chosen again.
/// `None` only without ops.
pub(crate) fn window_for(st: &SharedState, ops: &[DiveInputOp]) -> Result<Option<PinnedWindow>, String> {
    if ops.is_empty() {
        return Ok(None);
    }
    let Ok(step) = STEP.try_with(Arc::clone) else { return Err(NO_STEP.into()) };
    let held = match step.id.get() {
        Some(held) => held,
        None => {
            let id = input_target_of(&step.began, &st.config, ops, None)?.ok_or(NO_STEP)?;
            step.id.get_or_init(|| PinnedWindow::chosen_as_the_step_began(id))
        }
    };
    input_target_of(&st.wm_state, &st.config, ops, Some(held.id())).map_err(|err| step.told(err))?;
    Ok(Some(held.clone()))
}

/// The window of the step has to be in front for what the app does itself with the keyboard focus.
pub(crate) fn step_in_front(wm: &WmState) -> Result<(), String> {
    STEP.try_with(|step| match (step.id.get(), focused_id(wm)) {
        (Some(held), Some(front)) if held.id() != front => step.hold(front),
        _ => Ok(()),
    })
    .unwrap_or(Ok(()))
}

/// Whether `err` is about the window of the step, and not a refusal that stays.
pub(crate) fn window_changed(err: &str) -> bool {
    [WINDOW_LOST, WINDOW_GONE, WINDOW_CHANGED_MIDWAY].iter().any(|why| err.starts_with(why))
}

/// Remembers that input of the running step went out, or may have: no answer is no proof that it did not.
pub(crate) fn note_sent(ops: &[DiveInputOp], outcome: &io::Result<()>) {
    let acts = ops.iter().any(|op| !matches!(op, DiveInputOp::PointerMoveAbs { .. }));
    let nothing = outcome.as_ref().err().and_then(InputRefused::of).is_some_and(InputRefused::sent_nothing);
    if acts && !nothing {
        let _ = STEP.try_with(|step| step.sent.store(true, Ordering::Release));
    }
}

/// Puts an input that failed into words, for the model and the user, and stops the task when that is
/// what the user did.
pub(crate) async fn input_failed(shared: &Arc<Mutex<SharedState>>, err: &io::Error) -> String {
    let own = err.to_string();
    if [STOPPED, OLD_SESSION, NO_STEP].contains(&own.as_str()) {
        return own;
    }
    let Some(refused) = InputRefused::of(err) else {
        return format!("lume-comp did not answer the input: {err}");
    };
    let st = shared.lock().await;
    if refused.ends_the_task() {
        // `dive_aborted` says it too, but later: nothing of this task may act until then.
        st.halt_motion();
    }
    let holder = refused.focused_window_id.as_deref().and_then(|id| st.wm_state.windows.iter().find(|w| w.id == id));
    trace::emit(
        "input.refused",
        json!({
            "reason": refused.reason,
            "ops_done": refused.ops_done,
            "sent_chars": refused.typed,
            "keyboard": holder.map(|w| w.app_id.as_str()),
        }),
    );
    let sent = if refused.sent_nothing() {
        String::new()
    } else {
        format!(" ({} operations and {} characters were sent)", refused.ops_done, refused.typed)
    };
    let err = match refused.reason {
        Some(InputReason::TargetGone) => WINDOW_GONE.into(),
        Some(InputReason::FocusElsewhere) => match holder {
            Some(w) => format!("{WINDOW_LOST}: '{}' has the keyboard now", w.app_id),
            None => format!("{WINDOW_LOST}: no known window has the keyboard now"),
        },
        Some(InputReason::PointerElsewhere) => format!("{WINDOW_LOST}: something else is at that point"),
        Some(InputReason::PointerGrabbed) => "refused: the user or a menu holds the pointer".into(),
        Some(InputReason::BatchRunning) => "refused: the input before this one has not ended".into(),
        Some(InputReason::LeaseLost) => "refused: the controls were taken back".into(),
        Some(InputReason::SessionLocked) => "refused: the screen is locked".into(),
        Some(InputReason::TargetNotPinned | InputReason::Unknown) | None => {
            format!("refused: {}", refused.error.strip_prefix("refused: ").unwrap_or(&refused.error))
        }
    };
    let err = STEP.try_with(|step| step.told(err.clone())).unwrap_or(err);
    format!("{err}{sent}")
}
