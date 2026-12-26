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

use std::collections::BTreeSet;
use std::sync::{Arc, Weak};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lume_dive_core::safety::is_window_blocked;
use lume_wm::lume_comp::{DiveFailure, DiveLeaseClient, DiveTurnClient, InputRefused, LumeCompBackend, classify_dive_error};
use lume_wm::{DiveInputOp, DiveReason, WmAction, WmState, WmWindow};
use serde_json::json;
use tokio::sync::Mutex;

use crate::accept::{NOT_HEARD, TOO_LATE};
use crate::actions::{MENU_OPEN, MENU_STAYED, Seen, is_browser, lists_a_menu, only_moves};
use crate::confirm::{self, ASKING, Subject, Yes};
use crate::daemon::{
    ask_what_opened, Brings, DEAF, DIVE_OFF, FRONT_CHANGED, FRONT_UNREAD, LOOK_AGAIN, Listens, MENU_IN_DOUBT, NO_FRONT, OLD_SESSION, PICTURE_OLD, Pinned, STOPPED, SharedState, covers, end_without_controls,
    first_point, hands_off, in_front, input_lands, is_allowed_window_action, left_alone, may_be_shown, only_scrolls, shifted, shows_a_terminal, task_gen,
    update_wm_state,
};
use crate::glide::Halt;
use crate::lumeos_apps::{is_same_picture, keeps_the_text};
use crate::porta::Passe;
use crate::risk::is_window_asked_for;
use crate::scene::{Element, Exit, NoExit, SceneClient};
use crate::terminals;
use crate::trace;

/// How long `lume-comp` has to say which windows there are. Without an answer nothing goes out.
const WINDOWS_WITHIN: Duration = Duration::from_secs(1);

pub(crate) const ANOTHER_PICTURE: &str = "refused: the viewer shows another picture now, so nothing was erased. Look again";

/// How long an open menu has to go after an Escape. A click that comes sooner is taken by the menu, and lume-comp says
/// that all went well. Without a menu nobody waits.
pub(crate) const MENU_GONE_WITHIN: Duration = Duration::from_millis(300);

/// What became of the menu that the last Escape went to, as lume-comp tells it. An Escape that found none is none of
/// these: the menu that opens after it is somebody else's doing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Escaped {
    /// Something else went out since, the menu is gone, or another request began.
    #[default]
    No,
    /// It went out just now.
    Just,
    /// A menu is still open. Only another Escape goes out until none is: lume-comp does not say where the menu is, so
    /// nobody knows of a click that it is on it.
    Stayed,
}

/// Whether a window whose menu has the keyboard, and whose app lists no menu, gets a click, a key or a text
/// (`false`: it does, and the trace says that a menu had the keyboard). Off until the menus are measured, and only if a
/// wrong click goes unnoticed without it: in Qt the list of suggestions under a field has the keyboard too, and the Dive
/// would stop in the middle of a text. Off, the app is not asked for its menus either, for that takes up to 300 ms at
/// each click, key or text. No setting and no request turns it on.
pub(crate) const POPUP_RULE: bool = false;

#[cfg(test)]
thread_local! {
    /// What the trace was told of the menus: whether one has the keyboard, and what went to its window.
    pub(crate) static MENUS_TOLD: std::cell::RefCell<Vec<(Option<bool>, Option<&'static str>)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What is about to be done.
#[derive(Debug)]
pub(crate) enum Action<'a> {
    /// The controls are taken, and nothing is sent yet.
    Lease,
    /// The pointer moves or scrolls. Anything else has to be looked at first, see `Seen`.
    Input { ops: &'a [DiveInputOp], only: &'a Pinned },
    /// Any input before it is looked at: its window is checked, and nothing goes out by this alone.
    Aim { ops: &'a [DiveInputOp], only: &'a Pinned },
    /// Clicks, text and keys, and what `actions::gate` saw on the screen right before.
    /// With the user's yes, when it needs one.
    Seen { ops: &'a [DiveInputOp], only: &'a Pinned, seen: &'a Seen, yes: Option<&'a Yes> },
    Window(&'a WmAction, Option<&'a Yes>),
    /// A window action the user named in a shortcut, on the window they see in front.
    Shortcut(&'a WmAction, Option<&'a Yes>),
    /// An app opens: which one is for `open.rs`. With what the user has to be asked about it, and their yes.
    Open(Option<&'a Subject>, Option<&'a Yes>),
    /// The window that the user was asked about comes to the front again, for the HUD had the keyboard.
    Back(&'a WmAction),
    /// A window action of the direct way, by the pass of that act: `porta.rs` looked at the screen, and asked when it had to.
    Direct(&'a WmAction, &'a Passe),
    /// The same for an app that opens.
    Opens(Option<&'a Subject>, Option<&'a Yes>, &'a Passe),
    /// The same for a program of the system that runs to its end, see `sistema.rs`. It opens no window.
    Program(&'a Passe),
    /// A program of the system that only tells something, and changes nothing.
    Reads,
    /// The app does it itself, asked through the accessibility tree.
    Element {
        /// For the rules of the field and of its risk.
        #[allow(dead_code)]
        element: &'a Element,
        /// The window it was read in.
        on: &'a str,
        touch: Touch,
    },
}

/// What the app is asked to do with an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Touch {
    /// It gets the keyboard.
    Focus,
    /// It scrolls into view.
    Reveal,
}

/// Which Dive opens something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum By {
    /// The one of before: its shortcuts, its plans and the tools of its models.
    Old,
    Direct,
}

/// Why nothing goes out by a way of the Dive of before.
pub(crate) const OLD_WAY: &str = "refused: this way of acting is closed, and only what the user asks for in the window of Lume Dive is done. \
     Tell them what to do instead of doing it";

#[derive(Debug, Clone)]
pub(crate) struct Brake {
    halt: Halt,
    epoch: u64,
}

/// An action that may go out.
#[derive(Debug)]
pub(crate) struct Admitted {
    pub(crate) brake: Brake,
    /// The input, with its points where the window is now.
    pub(crate) ops: Vec<DiveInputOp>,
    /// It is an Escape for an open menu.
    pub(crate) closes_menu: bool,
    /// The turn it is of, as it was let through: never one that began since.
    pub(crate) turn: Option<u64>,
    /// See `SharedState::needs_a_turn`.
    needs_a_turn: bool,
    /// Nobody else makes one: whatever goes out was let through by [`Brake::admit`].
    comp: LumeCompBackend,
}

impl Admitted {
    /// Asks `lume-comp` whether the turn still goes on, for what does not go through it. Call it right before the act, with
    /// nothing to wait for in between: an Esc after the answer comes too late for that one act.
    pub(crate) async fn clear(&self) -> Result<Clear, String> {
        self.brake.check()?;
        self.is_heard()?;
        if let Some(turn) = self.turn
            && let Err(err) = DiveTurnClient::goes_on_at(self.comp.socket_path(), turn).await
        {
            trace::emit("turn.unclear", json!({ "error": err.to_string() }));
            // Whoever stopped it, the daemon hears of it by itself.
            return Err(if matches!(classify_dive_error(&err), DiveFailure::Refused(_)) { STOPPED } else { NOT_HEARD }.into());
        }
        self.brake.check()?;
        Ok(Clear { brake: Some(self.brake.clone()), at: Instant::now() })
    }

    /// Asks the compositor for a window action of the turn. It hears of Esc twice before the Dive does, and turns down what
    /// comes after it by that turn.
    pub(crate) async fn window(&self, action: WmAction) -> std::io::Result<()> {
        self.brake.check().and_then(|()| self.is_heard()).map_err(std::io::Error::other)?;
        self.comp.send_action_of_turn(action, self.turn).await
    }

    /// The same for a window that goes to another monitor. Where it is then.
    pub(crate) async fn window_to_output(&self, id: &str, output: &str) -> std::io::Result<String> {
        self.brake.check().and_then(|()| self.is_heard()).map_err(std::io::Error::other)?;
        self.comp.move_window_to_output(id, output, self.turn).await
    }

    /// The controls are let through before they have a turn, and what only asked for those does nothing else.
    fn is_heard(&self) -> Result<(), String> {
        if self.needs_a_turn && self.turn.is_none() { Err(NOT_HEARD.into()) } else { Ok(()) }
    }
}

/// For how long the answer of `lume-comp` that the turn goes on counts. Whoever had to wait longer than this between it and the
/// act does not act: the user may have pressed Esc since. The record `esc.gap` tells how long it really takes.
pub(crate) const CLEAR_FOR: Duration = Duration::from_millis(100);

/// The turn went on a moment ago: what an app is opened with, and what the accessibility tree is asked for. It is for one act.
pub(crate) struct Clear {
    /// `None`: see [`Clear::to_leave`].
    brake: Option<Brake>,
    at: Instant,
}

impl Clear {
    /// For what [`off_the_button`] does once the task is over, and for nothing else.
    pub(crate) fn to_leave() -> Self {
        Self { brake: None, at: Instant::now() }
    }

    /// Starts an app.
    pub(crate) fn start(self, cmd: &mut tokio::process::Command) -> Result<tokio::process::Child, String> {
        let gap = self.still_holds()?;
        let child = cmd.spawn().map_err(|err| err.to_string());
        self.tell("open", gap);
        child
    }

    /// Asks an app for something through the accessibility tree.
    pub(crate) async fn touch<F: Future>(self, act: F) -> Result<F::Output, String> {
        let gap = self.still_holds()?;
        let done = act.await;
        self.tell("touch", gap);
        Ok(done)
    }

    /// Whether it is too old to act on: ask again.
    pub(crate) fn is_late(&self) -> bool {
        self.at.elapsed() > CLEAR_FOR
    }

    /// How old the answer is, while it counts.
    fn still_holds(&self) -> Result<Duration, String> {
        self.brake.as_ref().map_or(Ok(()), Brake::check)?;
        let gap = self.at.elapsed();
        if gap <= CLEAR_FOR {
            return Ok(gap);
        }
        self.tell("late", gap);
        Err(TOO_LATE.into())
    }

    /// How long an Esc could still come between the answer of `lume-comp` and the act.
    fn tell(&self, what: &str, gap: Duration) {
        trace::emit("esc.gap", json!({ "what": what, "us": gap.as_micros() as u64 }));
    }
}

/// The window whose menu has the keyboard. No window has it then, so only `popup_window` says where a key goes; a
/// lume-comp that does not tell, and a menu that leaves the keyboard to its window (Chrome), give none.
pub(crate) fn menu_owner(wm: &WmState) -> Option<&WmWindow> {
    let of = wm.popup_window.as_ref()?.as_ref()?;
    if in_front(wm).is_some() { None } else { wm.windows.iter().find(|w| w.id == *of) }
}

/// Whether lume-comp says, in `wm`, that a menu has the keyboard and is of the window `id`. Nothing else tells: a
/// lume-comp that is silent about it, and the menu of any other window, are a no.
pub(crate) fn has_its_menu_open(wm: &WmState, id: &str) -> bool {
    menu_owner(wm).is_some_and(|owner| owner.id == id)
}

/// Why what is for the window `id` stays in while a menu has the keyboard.
pub(crate) fn held_by_a_menu(st: &mut SharedState, id: Option<&str>, epoch: u64) -> Option<&'static str> {
    // First: to look again, or to close the menu, does not help the model there.
    if id.is_some_and(|id| st.menu_in_doubt(id, epoch)) {
        return Some(MENU_IN_DOUBT);
    }
    let owner = menu_owner(&st.wm_state)?.id.clone();
    Some(match st.escaped {
        _ if Some(owner.as_str()) != id => st.meets_menu_of(&owner),
        Escaped::No => MENU_OPEN,
        Escaped::Just | Escaped::Stayed => MENU_STAYED,
    })
}

impl Brake {
    /// Every rule, in this order; the first that refuses gives the reason. Outside a task the
    /// generation is the one of now, so whoever has to wait before the action reads it first and
    /// calls this with `in_task`.
    pub(crate) async fn admit(shared: &Arc<Mutex<SharedState>>, action: &Action<'_>) -> Result<Admitted, String> {
        let admitted = Self::rules(shared, action).await?;
        if matches!(action, Action::Lease) || batch_of(action).is_some() {
            // It takes the controls next, or has them.
            return Ok(admitted);
        }
        // What is no input needs them as well: without them Esc twice stops nothing, and only whoever
        // asks for them learns whether this lume-comp can do all that the Dive needs.
        crate::daemon::arm_kill_switch(shared).await?;
        // Things may have changed while it asked.
        let admitted = Self::rules(shared, action).await?;
        admitted.is_heard()?;
        Ok(admitted)
    }

    /// The rules alone: whoever takes the controls asks them, and must not take them for that.
    pub(crate) async fn rules(shared: &Arc<Mutex<SharedState>>, action: &Action<'_>) -> Result<Admitted, String> {
        let epoch = task_gen(shared).await;
        let brake = Self { halt: Arc::clone(&shared.lock().await.halt), epoch };
        // The lease is for no window yet. Everything else goes by the windows of now.
        if matches!(action, Action::Lease) {
            return brake.decide(&mut *shared.lock().await, action, &[]);
        }
        let mut asked = Instant::now();
        // Since when a menu is waited for that an Escape is to close.
        let mut closing: Option<Instant> = None;
        loop {
            let (comp, news) = {
                let st = shared.lock().await;
                // An off Dive asks lume-comp for nothing, and a stopped task keeps nobody waiting.
                may_go(&st, epoch)?;
                (st.comp.clone(), st.windows_news)
            };
            let left = WINDOWS_WITHIN.saturating_sub(asked.elapsed());
            let read = tokio::select! {
                biased;
                () = brake.pulled() => return Err(STOPPED.into()),
                read = tokio::time::timeout(left, comp.snapshot()) => read,
            };
            let now = match read {
                Ok(Ok(now)) => now,
                Ok(Err(err)) if classify_dive_error(&err) == DiveFailure::NoDiveProtocol => return Err(OLD_SESSION.into()),
                Ok(Err(_)) | Err(_) => return Err(FRONT_UNREAD.into()),
            };
            let mut st = shared.lock().await;
            // lume-comp said something meanwhile, and which of the two is newer is not known.
            if st.windows_news != news {
                continue;
            }
            let windows = now.windows.len();
            // `null`: this lume-comp does not tell.
            let menu = now.popup_window.as_ref().map(Option::is_some);
            update_wm_state(&mut st, now);
            ask_what_opened(shared, &mut st);
            // Whether the user went to another window is known a moment later, and then this may go on or it is over.
            if may_go(&st, epoch).is_ok() && st.doubts_the_front().is_some() {
                drop(st);
                tokio::time::sleep(Duration::from_millis(10)).await;
                asked = Instant::now();
                continue;
            }
            if st.escaped != Escaped::No
                && let Some((ops, only)) = batch_of(action)
                && !escapes(ops)
                && !st.menu_in_doubt(&only.id, epoch)
                && may_go(&st, epoch).is_ok()
            {
                // Only as lume-comp tells it. One that does not tell, and the menus of Chrome, are left to the list of
                // the app (`left_menu` in `steps_now`), which has looked by now where there was one to look at.
                let open = st.wm_state.popup_window.clone().flatten();
                let since = *closing.get_or_insert_with(Instant::now);
                let why = |st: &mut SharedState, of: &String| if *of == only.id { MENU_STAYED } else { st.meets_menu_of(of) };
                match open {
                    Some(of) if st.escaped == Escaped::Stayed => return Err(why(&mut st, &of).into()),
                    Some(_) if since.elapsed() < MENU_GONE_WITHIN => {
                        drop(st);
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        asked = Instant::now();
                        continue;
                    }
                    Some(of) => {
                        trace::emit("escape.waited", json!({ "ms": since.elapsed().as_millis() as u64, "gone": false }));
                        // Whatever is sent now goes into that menu, and lume-comp says that all went well.
                        st.escaped = Escaped::Stayed;
                        return Err(why(&mut st, &of).into());
                    }
                    // The menu is gone before its window has the keyboard back.
                    None if st.wm_state.popup_window.is_some() && in_front(&st.wm_state).is_none() && since.elapsed() < MENU_GONE_WITHIN => {
                        drop(st);
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        asked = Instant::now();
                        continue;
                    }
                    None => {
                        if since.elapsed() >= Duration::from_millis(10) {
                            trace::emit("escape.waited", json!({ "ms": since.elapsed().as_millis() as u64, "gone": true }));
                        }
                        st.escaped = Escaped::No;
                    }
                }
            }
            let (took, misses) = (asked.elapsed(), st.misses);
            // The programs that would get a click or a key, `None` when nothing goes out anyway.
            let programs = may_go(&st, epoch).ok().and_then(|()| window_of(&st, action).ok()).map(|(_, programs)| programs);
            let under = programs.as_ref().and_then(|_| under_a_popup(&st, action));
            let into = under.and_then(|_| kind_of(action));
            let popup = under.filter(|_| st.popup_rule).map(|w| (w.clone(), st.wm_state.clone(), st.scene_client.clone()));
            let decided = match &programs {
                Some(programs) if !programs.is_empty() || popup.is_some() => None,
                _ => Some(brake.decide(&mut st, action, &[])),
            };
            drop(st);
            trace::emit("windows.read", json!({ "us": took.as_micros() as u64, "windows": windows, "popup": menu, "into_popup": into }));
            #[cfg(test)]
            MENUS_TOLD.with_borrow_mut(|all| all.push((menu, into)));
            if let Some(decided) = decided {
                return decided;
            }
            if let Some((window, wm, client)) = popup {
                // Asked with the state free, as the files of the programs are.
                let lists = tokio::select! {
                    biased;
                    () = brake.pulled() => return Err(STOPPED.into()),
                    lists = lists_a_menu(&client, &window, &wm) => lists,
                };
                if lists != Some(true) {
                    trace::emit("popup.refused", json!({ "told": lists.is_some(), "into_popup": into }));
                    return Err(MENU_OPEN.into());
                }
            }
            // Their open files are read with the state free, and 3 refuses any other program. What is heard
            // meanwhile is newer than what was read.
            let looked = terminals::look_at(programs.unwrap_or_default(), brake.pulled()).await;
            let mut st = shared.lock().await;
            if st.misses == misses {
                return brake.decide(&mut st, action, &looked);
            }
        }
    }

    /// The rules, on a state that stays locked. `looked` is what was seen of the programs that would get it.
    fn decide(&self, st: &mut SharedState, action: &Action<'_>, looked: &[terminals::Looked]) -> Result<Admitted, String> {
        // 1 and 2: the Dive is on, it may act, nobody stopped the task, and Esc twice would be heard.
        may_go(st, self.epoch)?;
        if is_of_before(action) && !crate::onde::the_old_may_act() {
            return Err(OLD_WAY.into());
        }
        // 3. The window and its program. First whether a menu may be anywhere: where it is matters to every other rule.
        if let Some((id, false)) = acts_on(action)
            && st.menu_in_doubt(id, self.epoch)
            && !batch_of(action).is_some_and(|(ops, _)| escapes(ops))
        {
            return Err(MENU_IN_DOUBT.into());
        }
        let (mut ops, programs) = window_of(st, action)?;
        if let Some(why) = terminals::refusal(&programs, looked) {
            return Err(why.into());
        }
        if let Some((id, false)) = acts_on(action) {
            st.keeps_off(id)?;
        }
        // The user is being asked about something, and only that goes on.
        if st.confirm.is_open() {
            return Err(ASKING.into());
        }
        if batch_of(action).is_some() && st.looks_first() {
            // It was decided on a window that closed since.
            return Err(LOOK_AGAIN.into());
        }
        // 3 to 5. The window the step began with, the field that has the keyboard and the risk of the
        // target. What a model asks to close may not be saved.
        match action {
            Action::Input { ops, .. } if !only_moves(ops) => return Err("refused: nobody looked at what this would press".into()),
            Action::Seen { ops: given, only, seen, yes } => {
                seen.holds(&st.wm_state)?;
                let agreed = seen.asks.as_ref().map(|subject| subject.name.as_str());
                // The window that gets it, whichever is in front.
                let to = st.wm_state.windows.iter().find(|w| w.id == only.id).or_else(|| in_front(&st.wm_state));
                if to.is_some_and(|to| !is_same_picture(to, given, &st.asked, &st.typed_now(self.epoch), agreed)) {
                    return Err(ANOTHER_PICTURE.into());
                }
                confirm::allows(seen.asks.as_ref(), *yes)?;
                if let Some(to) = to {
                    let focused = in_front(&st.wm_state).is_some_and(|front| front.id == to.id);
                    ops = keeps_the_text(to, focused, ops, &st.asked, &st.typed_now(self.epoch).pointing_at(&seen.said));
                    // It may put an Escape before a text, which no menu can take: with one open no window has the
                    // keyboard, and the text was refused above.
                }
            }
            Action::Window(action, yes) => confirm::allows(confirm::closing(st, action, false)?.as_ref(), *yes)?,
            Action::Shortcut(action, yes) => confirm::allows(confirm::closing(st, action, true)?.as_ref(), *yes)?,
            Action::Open(asks, yes) | Action::Opens(asks, yes, _) => confirm::allows(*asks, *yes)?,
            Action::Back(action) if !matches!(action, WmAction::FocusWindow { .. }) => return Err("refused: a window only comes back to the front".into()),
            Action::Lease | Action::Input { .. } | Action::Aim { .. } | Action::Element { .. } | Action::Back(..) | Action::Direct(..) | Action::Program(..) | Action::Reads => {}
        }
        //
        // The state is locked from 1 to here and nothing waits, so 2 and 3 still hold for what 4
        // and 5 say. A rule that has to read the screen reads it before `admit` and hands the
        // result in with the action; it must never let go of the lock in the middle.
        // 6. It goes out: `check` is asked again right before.
        if let Some(ops) = goes_out(action) {
            let keys = ops.iter().find_map(|op| if let DiveInputOp::KeyCombo { keys } = op { Some(keys) } else { None });
            // Whoever clicks says so before, with the name of what it clicks.
            let points = |op: &DiveInputOp| matches!(op, DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. });
            if !ops.iter().any(points) {
                let app = in_front(&st.wm_state).map(|front| front.app_id.clone()).unwrap_or_default();
                st.asks_for_a_window(keys.is_some_and(|keys| asks_for_a_window(keys) || crate::actions::opens_private(keys, &app)));
            }
        }
        match action {
            Action::Window(..) | Action::Shortcut(..) | Action::Open(..) | Action::Opens(..) | Action::Back(..) | Action::Direct(..) => st.asks_for_a_window(false),
            Action::Program(..) | Action::Reads | Action::Lease | Action::Input { .. } | Action::Aim { .. } | Action::Seen { .. } | Action::Element { .. } => {}
        }
        if let Some((id, true)) = acts_on(action).filter(|_| !matches!(action, Action::Window(WmAction::ToggleFloat { .. } | WmAction::ToggleFullscreen { .. }, _))) {
            st.puts_away(id);
        }
        if let Action::Direct(WmAction::CloseWindow { id } | WmAction::MinimizeWindow { id } | WmAction::MoveWindowToWorkspace { id, .. } | WmAction::MoveWindowToOutput { id, .. }, _) = action {
            st.puts_away(id);
        }
        match action {
            Action::Lease | Action::Aim { .. } | Action::Program(..) | Action::Reads => {}
            Action::Input { only, .. } | Action::Seen { only, .. } => st.acts(Brings::This(only.id.clone())),
            Action::Element { on, .. } => st.acts(Brings::This((*on).into())),
            Action::Window(WmAction::FocusWindow { id } | WmAction::RestoreWindow { id }, _) | Action::Direct(WmAction::FocusWindow { id } | WmAction::RestoreWindow { id }, _) | Action::Back(WmAction::FocusWindow { id }) => {
                st.goes_to(id);
                st.acts(Brings::This(id.clone()));
            }
            Action::Window(WmAction::FocusWorkspace { id }, _) => st.acts(Brings::Desktop(*id)),
            Action::Window(..) | Action::Shortcut(..) | Action::Back(..) | Action::Direct(..) => st.acts(Brings::Any),
            Action::Open(..) | Action::Opens(..) => st.acts(Brings::Opened { bin: String::new(), site: None }),
        }
        let closes_menu = escapes(&ops) && menu_owner(&st.wm_state).is_some();
        Ok(Admitted { brake: self.clone(), ops, closes_menu, turn: st.lease_turn(), needs_a_turn: st.needs_a_turn(), comp: st.comp.clone() })
    }

    /// Call it right before the action, with nothing to wait for in between.
    /// Right before the act: the task was not stopped, and this machine still lets the Dive act.
    pub(crate) fn check(&self) -> Result<(), String> {
        if !self.goes_on() {
            return Err(STOPPED.into());
        }
        if crate::onde::lets(crate::onde::Lock::Brake) { Ok(()) } else { Err(crate::onde::ONLY_LOOKS.into()) }
    }

    fn goes_on(&self) -> bool {
        self.halt.load(Ordering::Acquire) == self.epoch
    }

    /// Returns once the task is stopped.
    async fn pulled(&self) {
        while self.goes_on() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// The window that `action` does something to, and whether to the whole of it. To go to a window does nothing to it.
fn acts_on<'a>(action: &Action<'a>) -> Option<(&'a str, bool)> {
    match action {
        Action::Input { only, .. } | Action::Aim { only, .. } | Action::Seen { only, .. } => Some((only.id.as_str(), false)),
        Action::Element { on, .. } => Some((*on, false)),
        Action::Window(
            WmAction::CloseWindow { id }
            | WmAction::MinimizeWindow { id }
            | WmAction::MoveWindowToWorkspace { id, .. }
            | WmAction::MoveWindowToOutput { id, .. }
            | WmAction::ToggleFloat { id }
            | WmAction::ToggleFullscreen { id },
            _,
        ) => Some((id.as_str(), true)),
        // No `_`: an action that comes later has to say here which window it is on.
        Action::Window(
            WmAction::FocusWindow { .. }
            | WmAction::RestoreWindow { .. }
            | WmAction::FocusWorkspace { .. }
            | WmAction::Exec { .. }
            | WmAction::SetTheme { .. }
            | WmAction::SetBlur { .. }
            | WmAction::SetAnimations { .. }
            | WmAction::SetOutputs { .. }
            | WmAction::SetInput { .. }
            | WmAction::SetDecorations { .. }
            | WmAction::SetEdgeBarrier { .. }
            | WmAction::MoveLayer { .. }
            | WmAction::SetLayerCaptureHidden { .. }
            | WmAction::EndSession,
            _,
        )
        | Action::Shortcut(..)
        | Action::Lease
        | Action::Back(..)
        | Action::Direct(..)
        | Action::Program(..)
        | Action::Reads
        | Action::Open(..)
        | Action::Opens(..) => None,
    }
}

/// Whether `action` is of the Dive of before the direct one, which nobody asks about what is on the screen as `porta.rs` does. Without a `_`: an
/// action that comes later has to say so here, and then goes into `each_of_before` of the tests.
fn is_of_before(action: &Action<'_>) -> bool {
    match action {
        Action::Input { .. } | Action::Aim { .. } | Action::Seen { .. } | Action::Window(..) | Action::Shortcut(..) | Action::Open(..) | Action::Element { .. } => true,
        // The controls send nothing by themselves, and what comes back was in front already.
        Action::Lease | Action::Back(..) | Action::Direct(..) | Action::Opens(..) | Action::Program(..) | Action::Reads => false,
    }
}

/// Whether these keys ask for another window of the program: Ctrl+N, and Ctrl+Shift+N. Ctrl+Shift+P does in Firefox alone.
fn asks_for_a_window(keys: &[String]) -> bool {
    let keys: Vec<String> = keys.iter().map(|key| key.trim().to_lowercase()).collect();
    let ctrl = keys.iter().any(|key| ["ctrl", "control"].contains(&key.as_str()));
    ctrl && keys.last().is_some_and(|key| key == "n") && keys.iter().all(|key| ["ctrl", "control", "shift", "n"].contains(&key.as_str()))
}

/// Whether a task of `epoch` may do anything at all.
fn may_go(st: &SharedState, epoch: u64) -> Result<(), String> {
    if !st.config.enabled {
        return Err(DIVE_OFF.into());
    }
    // Before the stop: with the machine closed nothing may act, and that is no doing of the user.
    if !crate::onde::lets(crate::onde::Lock::Brake) {
        return Err(crate::onde::ONLY_LOOKS.into());
    }
    if !st.may_act(epoch) {
        return Err(STOPPED.into());
    }
    if st.deaf { Err(DEAF.into()) } else { Ok(()) }
}

/// Whether the request is to close the window with this id, and no other could be meant. A terminal may have
/// something running in it.
pub(crate) fn closes_what_was_asked(st: &SharedState, id: &str) -> bool {
    let meant = |w: &&WmWindow| is_window_asked_for(&st.asked, &w.app_id, &w.title, st.asked_in.as_deref() == Some(w.id.as_str()));
    let mut found = st.wm_state.windows.iter().filter(meant);
    let losing = |w: &WmWindow| confirm::has_unsaved(w) && !st.lets_go(w);
    matches!((found.next(), found.next()), (Some(w), None) if w.id == id && hands_off(w).is_none() && !losing(w))
}

/// The input of `action` and the window it is for, looked at already or not. Every rule about input asks here: the window
/// that is not of the request, the open menu, and the wait for the menu that an Escape is to close.
fn batch_of<'a>(action: &Action<'a>) -> Option<(&'a [DiveInputOp], &'a Pinned)> {
    match action {
        Action::Input { ops, only } | Action::Aim { ops, only } | Action::Seen { ops, only, .. } => Some((ops, only)),
        // No `_`: an action that comes later has to say here whether it is input, and then goes into `each_input` of the tests.
        Action::Lease | Action::Window(..) | Action::Shortcut(..) | Action::Open(..) | Action::Opens(..) | Action::Back(..) | Action::Direct(..) | Action::Program(..) | Action::Reads | Action::Element { .. } => None,
    }
}

/// The input that is sent once `action` is admitted, and so counts as an act.
fn goes_out<'a>(action: &Action<'a>) -> Option<&'a [DiveInputOp]> {
    match action {
        Action::Input { ops, .. } | Action::Seen { ops, .. } => Some(ops),
        Action::Lease | Action::Aim { .. } | Action::Window(..) | Action::Shortcut(..) | Action::Open(..) | Action::Opens(..) | Action::Back(..) | Action::Direct(..) | Action::Program(..) | Action::Reads | Action::Element { .. } => None,
    }
}

/// The window of `action` when a menu of it has the keyboard, for what the menu would take: a click, a key or a text.
/// Escape alone only closes it.
fn under_a_popup<'a>(st: &'a SharedState, action: &Action<'_>) -> Option<&'a WmWindow> {
    let (ops, only) = batch_of(action)?;
    // As in the snapshot that was asked for right before. A lume-comp that does not tell leaves it to the list of the app.
    if st.wm_state.popup_window.as_ref().and_then(Option::as_ref) != Some(&only.id) || kind_of(action).is_none() {
        return None;
    }
    if escapes(ops) {
        return None;
    }
    st.wm_state.windows.iter().find(|w| w.id == only.id)
}

/// Whether `ops` are an Escape and nothing else.
pub(crate) fn escapes(ops: &[DiveInputOp]) -> bool {
    matches!(ops, [DiveInputOp::KeyCombo { keys }] if matches!(&keys[..], [key] if ["esc", "escape"].contains(&key.trim().to_lowercase().as_str())))
}

/// The first thing in `action` that a menu would take.
fn kind_of(action: &Action<'_>) -> Option<&'static str> {
    let (ops, _) = batch_of(action)?;
    ops.iter().find_map(|op| match op {
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } => Some("click"),
        DiveInputOp::KeySym { .. } | DiveInputOp::KeyCombo { .. } => Some("key"),
        DiveInputOp::TypeText { .. } => Some("text"),
        DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => None,
    })
}

/// The input of `action`, with its points where its window is now, and the programs that would get a click, a key
/// or the keyboard of it; or why the Dive leaves that window alone.
fn window_of(st: &SharedState, action: &Action<'_>) -> Result<(Vec<DiveInputOp>, BTreeSet<u32>), String> {
    let nothing = Ok((Vec::new(), BTreeSet::new()));
    match action {
        Action::Input { ops, only } | Action::Aim { ops, only } | Action::Seen { ops, only, .. } => {
            if first_point(ops).is_some() && only.outdated(st) {
                return Err(PICTURE_OLD.into());
            }
            // Before the reasons of the window that is there now, which may name its app.
            let ops = shifted(ops, only.moved_for(ops, &st.wm_state)?);
            let (target, mut programs) = input_lands(&st.wm_state, &st.config, &ops)?;
            // A menu of the window in front may go over its edge, on another window. Whether it is one is for
            // lume-comp to say, which takes a point outside only on a popup of the window.
            let menu = || in_front(&st.wm_state).filter(|w| w.id == only.id && first_point(&ops).is_some_and(|at| !covers(w, at)));
            // Whoever is only after a menu does not get the window, which may cover the point by now.
            if !only.menu && target.as_ref() == Some(&only.id) {
                return Ok((ops, programs));
            }
            // `input_lands` asked for the window under the point; the click goes to the one of the menu.
            let owner = menu().ok_or(FRONT_CHANGED)?;
            if let Some(why) = left_alone(owner, &st.config, &ops) {
                return Err(why);
            }
            if !only_scrolls(&ops) {
                programs.insert(owner.pid);
            }
            Ok((ops, programs))
        }
        Action::Window(action, _) | Action::Shortcut(action, _) if !is_allowed_window_action(action) => {
            Err("the Dive only focuses, moves, minimizes, restores, closes, floats or fullscreens windows".into())
        }
        Action::Direct(action, _) if !is_allowed_window_action(action) && !matches!(action, WmAction::MoveWindowToOutput { .. }) => Err("the direct Dive takes no such action to lume-comp".into()),
        Action::Window(action, _) | Action::Back(action) => shows_a_terminal(&st.wm_state, action).map_or(nothing, |why| Err(why.into())),
        Action::Element { on, touch, .. } => {
            let wm = &st.wm_state;
            // Without one nobody knows which window the element is of.
            let front = in_front(wm).ok_or(NO_FRONT)?;
            if front.id != *on {
                return Err(FRONT_CHANGED.into());
            }
            if is_window_blocked(&front.app_id, &front.title, &st.config) {
                return Err(format!("refused: '{}' has the focus and is on the sensitive-app blocklist", front.app_id));
            }
            // An app that only takes no orders may still scroll.
            let why = hands_off(front).filter(|why| !(*touch == Touch::Reveal && may_be_shown(why)));
            match why {
                Some(why) => Err(why.into()),
                None if *touch == Touch::Focus => Ok((Vec::new(), BTreeSet::from([front.pid]))),
                None => nothing,
            }
        }
        Action::Lease | Action::Shortcut(..) | Action::Open(..) | Action::Opens(..) | Action::Direct(..) | Action::Program(..) | Action::Reads => nothing,
    }
}

/// The debt of a task that takes the controls out of the state, or asks lume-comp for them. Without
/// a lease Esc twice stops nothing, so there are two ways out of it: [`Loan::settle`], once the lease
/// is back in the state, or the whole task ends. A client that goes away, a panic, a refusal and a
/// future nobody waits for any more all take the second one, because it is what `drop` does.
pub(crate) struct Loan {
    shared: Arc<Mutex<SharedState>>,
    brake: Brake,
    runtime: tokio::runtime::Handle,
    open: bool,
}

impl Loan {
    pub(crate) fn new(shared: &Arc<Mutex<SharedState>>, brake: &Brake) -> Self {
        Self { shared: Arc::clone(shared), brake: brake.clone(), runtime: tokio::runtime::Handle::current(), open: true }
    }

    pub(crate) fn settle(mut self) {
        self.open = false;
    }

    /// Ends the task, and returns when the reason is known: Esc itself takes the lease too.
    pub(crate) async fn lost(mut self) {
        if let Some(told) = self.end() {
            let _ = told.await;
        }
    }

    /// From here on nothing of the task goes out, before anybody waits for a lock. `None`: it was
    /// settled, or somebody stopped the task already and said why.
    fn end(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let (halt, epoch) = (&self.brake.halt, self.brake.epoch);
        if !std::mem::take(&mut self.open) || halt.compare_exchange(epoch, epoch + 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return None;
        }
        Some(self.runtime.spawn(end_without_controls(Arc::clone(&self.shared), epoch + 1)))
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        self.end();
    }
}

/// How long a key that may be on a button is held for want of a place where the keyboard is seen to be instead. It does not repeat meanwhile:
/// a program repeats the last key that went down, and that is the Tab of [`crate::direct::off_the_space`], which goes out right before. In
/// Chromium a space that was down for that long came 10 times without the Tab, and never with it (26/12/2026, 30 times).
pub(crate) const LEAVES_WITHIN: Duration = Duration::from_millis(if cfg!(test) { 600 } else { 1000 });
/// What lume-comp may take on top of it, for the keys themselves. After that the connection closes, and it lets go of what is down.
const KEYS_WITHIN: Duration = Duration::from_millis(100);
/// How long one that said yes has before the other is asked. Chromium told of it 18 ms after it was asked, at the most (26/12/2026, 60 times).
const EACH_WITHIN: Duration = Duration::from_millis(60);
/// How long a window that nobody finds is looked for: its title may change just now.
const FOUND_WITHIN: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 100 });

/// Where the keyboard is, when a key that may be on a button comes up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Off {
    /// It was seen there, and so on no button.
    At(Exit),
    /// Nobody saw it leave the button in time.
    Unseen,
    /// The same, and all that was asked said no.
    Refused,
    /// The window or its page was not found.
    NoPage,
    /// Nothing can be asked in this program.
    NotBrowser,
    /// Whoever asked was stopped, or has no controls any more.
    Stopped,
}

impl Off {
    /// For the trace: where it was seen is told apart from that.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::At(_) => "seen",
            Self::Unseen => "unseen",
            Self::Refused => "refused",
            Self::NoPage => "no_page",
            Self::NotBrowser => "not_browser",
            Self::Stopped => "stopped",
        }
    }

    pub(crate) fn to(self) -> Option<&'static str> {
        if let Self::At(exit) = self { Some(exit.name()) } else { None }
    }

    /// Whether something was asked to take it, and it was not seen to.
    pub(crate) fn is_kept(self) -> bool {
        matches!(self, Self::Unseen | Self::Refused)
    }

    /// What the user reads after the words that ended the request.
    fn says(self) -> Option<&'static str> {
        match self {
            Self::At(_) | Self::Stopped => None,
            Self::Unseen | Self::Refused => Some(KEPT),
            Self::NoPage | Self::NotBrowser => Some(MAY_HAVE),
        }
    }
}

pub(crate) const KEPT: &str = "Mas não consegui tirar o teclado do aviso que abriu; ele pode ter sido aceito. Confira na tela.";
/// Of a program that cannot be asked: that a box came up is not known either.
pub(crate) const MAY_HAVE: &str = "O Espaço estava em baixo: se um aviso tinha acabado de abrir, ele pode ter sido aceito. Confira na tela.";

/// The page in the window `id` takes the keyboard from the button that may have it, and where it does not, the address bar. Whoever is asked
/// says yes before it is so, and the key would still press the button then: only the one that is seen to have it counts. Until `by`.
/// `task`: whose turn has to go on for it, and `None` once that one is over.
pub(crate) async fn off_the_button(client: &SceneClient, wm: &WmState, id: &str, by: Instant, task: Option<&Arc<Mutex<SharedState>>>) -> Off {
    let Some(window) = wm.windows.iter().find(|w| w.id == id).filter(|w| is_browser(&w.app_id)) else { return Off::NotBrowser };
    let found_by = by.min(Instant::now() + FOUND_WITHIN);
    let exits = loop {
        match tokio::time::timeout_at(found_by.into(), client.exits(window, wm)).await {
            Ok(Ok(exits)) => break exits,
            Ok(Err(NoExit::Another)) => return Off::NotBrowser,
            Ok(Err(NoExit::NotThere)) if Instant::now() < found_by => tokio::time::sleep(LOOKS_AGAIN).await,
            Ok(Err(NoExit::NotThere)) | Err(_) => return Off::NoPage,
        }
    };
    let mut only_no = true;
    // Whoever said to have it before it was asked says nothing of the button by that: what the app tells comes a while after what it does.
    let mut had = [None; 2];
    while Instant::now() < by {
        for (exit, had) in [Exit::Page, Exit::Bar].into_iter().zip(&mut had) {
            // To find the bar may take longer than to ask it.
            if had.is_none() {
                *had = tokio::time::timeout_at(by.into(), exits.has(exit)).await.ok();
            }
            if *had != Some(false) {
                only_no = false;
                continue;
            }
            let takes = async {
                let clear = match task {
                    Some(shared) => Brake::admit(shared, &Action::Lease).await?.clear().await?,
                    None => Clear::to_leave(),
                };
                let said = exits.takes(exit, clear).await?;
                while said == Some(true) && !exits.has(exit).await {
                    tokio::time::sleep(LOOKS_AGAIN).await;
                }
                Ok::<_, String>(said)
            };
            match tokio::time::timeout_at(by.min(Instant::now() + EACH_WITHIN).into(), takes).await {
                Ok(Ok(Some(true))) => return Off::At(exit),
                Ok(Ok(Some(false) | None)) => {}
                Ok(Err(_)) => return Off::Stopped,
                Err(_) => only_no = false,
            }
        }
        tokio::time::sleep(LOOKS_AGAIN).await;
    }
    if only_no { Off::Refused } else { Off::Unseen }
}

const LOOKS_AGAIN: Duration = Duration::from_millis(2);

/// What [`leaves_the_space`] needs of the state, from when the controls were taken.
#[derive(Clone)]
pub(crate) struct Away {
    pub(crate) scene: SceneClient,
    pub(crate) wm: WmState,
    /// Held until it is over: the next one to take the controls waits for that.
    pub(crate) leaving: Arc<Mutex<()>>,
    /// The turn that the controls are for. It stays open for as long as this has it at hand, see [`HeldLease::turn`].
    pub(crate) turn: Option<Weak<Listens>>,
    /// Its number, for what the user reads.
    pub(crate) of: u64,
    pub(crate) shared: Weak<Mutex<SharedState>>,
}

/// The last of a lease that ends with a space down in `window`: the keyboard goes on to the next thing, and then off every button, for a box may
/// keep it on its own. Only then the key comes up, and nothing more goes out. The answer may be the one to the space itself, for whoever sent
/// it was stopped, so the lease is given back before the connection closes.
fn leaves_the_space(mut lease: DiveLeaseClient, window: String, turn: Option<Arc<Listens>>, Away { scene, wm, leaving, of, shared, .. }: Away) -> impl Future<Output = ()> + Send + 'static {
    // From now on, and not once somebody comes to run it.
    let first = Arc::clone(&leaving).try_lock_owned();
    async move {
        let _over = match first {
            Ok(over) => over,
            Err(_) => leaving.lock_owned().await,
        };
        // The request is over, and lume-comp turns down what comes after it was told so: that is once this ends.
        let _open = turn;
        let (began, [tab, up]) = (Instant::now(), crate::direct::off_the_space());
        let away = async {
            let tabbed = lease.send_input_to(vec![tab], &window).await;
            // Whoever took the controls away let go of the key too.
            let is_gone = tabbed.is_err_and(|err| InputRefused::of(&err).is_none_or(|no| no.reason == Some(DiveReason::LeaseLost)));
            let off = if is_gone {
                Off::Stopped
            } else {
                // The title of the window may be another one since.
                let now = match shared.upgrade() {
                    Some(shared) => shared.lock().await.wm_state.clone(),
                    None => wm,
                };
                off_the_button(&scene, &now, &window, began + LEAVES_WITHIN, None).await
            };
            let _ = lease.send_input_to(vec![up], &window).await;
            trace::emit("space.left", json!({ "by": off.name(), "to": off.to(), "ms": began.elapsed().as_millis() as u64 }));
            let _ = lease.release().await;
            off
        };
        let off = tokio::time::timeout(LEAVES_WITHIN + KEYS_WITHIN, away).await.unwrap_or(Off::Unseen);
        if let (Some(says), Some(shared)) = (off.says(), shared.upgrade()) {
            shared.lock().await.says_late(of, says);
        }
    }
}

impl Away {
    /// For a turn that is open still.
    pub(crate) fn leaves_the_space(self, lease: DiveLeaseClient, window: String) -> impl Future<Output = ()> + Send + 'static {
        leaves_the_space(lease, window, self.open(), self)
    }

    fn open(&self) -> Option<Arc<Listens>> {
        self.turn.as_ref().and_then(Weak::upgrade)
    }
}

/// The lease while one task has it: the only way to send input to the compositor.
pub(crate) struct HeldLease {
    /// First, so that nothing more of the task goes out by the time the lease is dropped.
    loan: Loan,
    /// There until it is given back.
    client: Option<DiveLeaseClient>,
    brake: Brake,
    /// The window where a space is down, or may be. The task ends at any moment, also while the answer to it is on its way.
    space: Option<String>,
    /// For as long as that is so: whoever stops the task lets go of the turn first.
    turn: Option<Arc<Listens>>,
    away: Away,
}

impl HeldLease {
    pub(crate) fn new(client: DiveLeaseClient, brake: Brake, loan: Loan, space: Option<String>, away: Away) -> Self {
        let turn = space.as_ref().and_then(|_| away.open());
        Self { loan, client: Some(client), brake, space, turn, away }
    }

    pub(crate) fn client(&self) -> &DiveLeaseClient {
        self.client.as_ref().expect("it is there until the lease is given back")
    }

    /// Sends one batch to the window that its step chose. A stop while the compositor carries it out ends the wait, and the lease must
    /// be dropped then, which closes its socket: `return_lease` does so for every stopped task.
    pub(crate) async fn send(&mut self, ops: Vec<DiveInputOp>, to: &Pinned) -> std::io::Result<()> {
        let stopped = || std::io::Error::other(STOPPED);
        self.brake.check().map_err(|_| stopped())?;
        let client = self.client.as_mut().ok_or_else(stopped)?;
        let is_down = crate::direct::touches_the_space(&ops);
        if is_down == Some(true) {
            (self.space, self.turn) = (Some(to.id.clone()), self.away.open());
        }
        tokio::select! {
            biased;
            sent = client.send_input_to(ops, &to.id) => {
                // lume-comp lets nothing in while the user drags a window.
                if let (Ok(()), Some(seen)) = (&sent, &to.seen) {
                    seen.confirm();
                }
                // It lets go of all with a batch that it turns down.
                if is_down == Some(false) && sent.is_ok() || sent.as_ref().is_err_and(|err| lume_wm::lume_comp::InputRefused::of(err).is_some()) {
                    (self.space, self.turn) = (None, None);
                }
                sent
            }
            () = self.brake.pulled() => Err(stopped()),
        }
    }

    /// How often the hand of the user was in the window `id`: see [`DiveLeaseClient::hand_in`].
    pub(crate) async fn hand_in(&mut self, id: &str) -> std::io::Result<u64> {
        let stopped = || std::io::Error::other(STOPPED);
        self.brake.check().map_err(|_| stopped())?;
        let client = self.client.as_mut().ok_or_else(stopped)?;
        tokio::select! {
            biased;
            hand = client.hand_in(id) => hand,
            () = self.brake.pulled() => Err(stopped()),
        }
    }

    /// The next batch goes out only for that count of it.
    pub(crate) fn only_after(&mut self, hand: Option<u64>) {
        if let Some(client) = &mut self.client {
            client.only_after(hand);
        }
    }

    /// Has the window of `to` say which of its fields takes a text: see [`DiveLeaseClient::prepare_text`].
    pub(crate) async fn prepare_text(&mut self, to: &Pinned) -> std::io::Result<u64> {
        let stopped = || std::io::Error::other(STOPPED);
        self.brake.check().map_err(|_| stopped())?;
        let client = self.client.as_mut().ok_or_else(stopped)?;
        tokio::select! {
            biased;
            field = client.prepare_text(&to.id) => field,
            () = self.brake.pulled() => Err(stopped()),
        }
    }

    /// Puts `text` in that field, or nothing of it anywhere.
    pub(crate) async fn insert_text(&mut self, text: &str, field: u64, to: &Pinned) -> std::io::Result<()> {
        let stopped = || std::io::Error::other(STOPPED);
        self.brake.check().map_err(|_| stopped())?;
        let client = self.client.as_mut().ok_or_else(stopped)?;
        tokio::select! {
            biased;
            sent = client.insert_text(text, field, &to.id) => sent,
            () = self.brake.pulled() => Err(stopped()),
        }
    }

    /// Whether the program confirmed the last batch. It means something after a scroll only.
    pub(crate) fn settled(&self) -> Option<bool> {
        self.client().settled()
    }

    /// The lease goes back where it came from, and the window where a space is down: call it with the state locked.
    pub(crate) fn into_client(mut self) -> (DiveLeaseClient, Option<String>) {
        self.loan.open = false;
        (self.client.take().expect("it is there until the lease is given back"), self.space.take())
    }

    /// The lease is gone, or good for nothing: lume-comp lets go of what it held at once, and the
    /// task ends as in [`Loan::lost`].
    pub(crate) async fn lost(mut self) {
        let told = self.loan.end();
        drop(self);
        if let Some(told) = told {
            let _ = told.await;
        }
    }
}

/// However the task ends that had it.
impl Drop for HeldLease {
    fn drop(&mut self) {
        self.loan.end();
        if let (Some(client), Some(window)) = (self.client.take(), self.space.take()) {
            self.loan.runtime.spawn(leaves_the_space(client, window, self.turn.take(), self.away.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::sources::{code_in, without_tests};

    /// What may start a process, by file and how many times. Which programs they are is for
    /// `nothing_else_in_dive_starts_a_model`; the apps the user asks for start here, in `Clear::start`.
    const SPAWNS: [(&str, usize); 10] = [
        ("aim.rs", 1),
        ("brain.rs", 1),
        ("brake.rs", 1),
        ("direto.rs", 1),
        ("ears.rs", 2),
        ("engine.rs", 1),
        ("review.rs", 1),
        ("speaker.rs", 1),
        ("tray.rs", 1),
        ("worker_pool.rs", 1),
    ];

    /// Every place of `code` that acts without asking the brake.
    fn around(name: &str, code: &str) -> Vec<String> {
        let mut found = Vec::new();
        let lines: Vec<&str> = code.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            let mut bad = |why: &str| found.push(format!("{name}:{}: {why}: {}", at + 1, line.trim()));
            if ["\"DoAction\"", "uinput", "\"wtype\""].iter().any(|way| line.contains(way)) {
                bad("another way out");
            }
            // However it is called: of the backend, of the lease, or free in `lume_comp`.
            let calls = ["send_action", "send_input", "spawn_exec_command", "try_exec_", "lume_comp::start", "Command::spawn"];
            if name != "brake.rs" && calls.iter().any(|call| line.contains(call)) {
                bad("goes around brake.rs");
            }
            // What the accessibility tree does goes through `Clear::touch`, which nobody has without having asked lume-comp.
            if (line.contains("\"GrabFocus\"") || line.contains("\"ScrollTo\"")) && !line.contains(".touch(call(") {
                bad("no brake");
            }
        }
        let tight: String = code.split_whitespace().collect();
        let times = |call: &str| tight.matches(call).count();
        let spawns = SPAWNS.iter().find(|(file, _)| *file == name).map_or(0, |(_, times)| *times);
        if times(".spawn()") != spawns {
            found.push(format!("{name}: starts {} processes, not {spawns}", times(".spawn()")));
        }
        // The turn of a prompt and `ensure_heard` open them for what acts, and two more only listen.
        let turns = if name == "daemon.rs" { 4 } else { 0 };
        if times("DiveTurnClient::open_at") != turns {
            found.push(format!("{name}: opens {} turns, not {turns}", times("DiveTurnClient::open_at")));
        }
        // An app has one way to open, and the controls two: a step takes them, and the Esc waits with them.
        let (apps, leases) = if name == "daemon.rs" { (2, 2) } else { (0, 0) };
        if times("app_command(") != apps || times("DiveLeaseClient::acquire") != leases {
            found.push(format!("{name}: opens an app or takes the controls by itself"));
        }
        found
    }

    #[test]
    fn nothing_acts_around_the_brake() {
        let found: Vec<String> = code_in("src").iter().flat_map(|(name, code)| around(name, code)).collect();
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn what_acts_after_code_only_tests_have_is_found() {
        for bad in [
            "comp.send_action(close).await",
            "lume_comp::send_action_blocking(close)",
            "lease.send_input(ops).await",
            "LumeCompBackend::send_action(&comp, close)",
            "anything.spawn()",
            "app_command(&bin)?\n        .spawn()",
            "app_command(&bin)?.status()",
            "Command::spawn(&mut anything)",
            "DiveLeaseClient::acquire_at(&socket)",
            "node.call(\"GrabFocus\", &())",
            "brake.check()?;\n    call(&conn, &element.obj, COMPONENT, \"GrabFocus\", &()).await",
            "DiveTurnClient::open_at(&socket, 7, None).await",
        ] {
            let text = format!("#[cfg(test)]\nuse x;\n#[cfg(test)]\nmod tests {{\n    {bad};\n}}\n");
            assert!(around("look.rs", &without_tests(&text)).is_empty(), "a test may: {bad}");
            let text = format!("{text}fn f() {{\n    {bad};\n}}\n");
            assert!(!around("look.rs", &without_tests(&text)).is_empty(), "{bad}");
        }
    }
}
