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
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use lume_dive_core::safety::is_window_blocked;
use lume_wm::lume_comp::{DiveLeaseClient, LumeCompBackend};
use lume_wm::{DiveInputOp, WmAction, WmWindow};
use tokio::sync::Mutex;

use crate::daemon::{DEAF, DIVE_OFF, STOPPED, SharedState, end_without_controls, hands_off, input_lands, input_target, is_allowed_window_action, may_be_shown, shows_a_terminal, task_gen, update_wm_state};
use crate::actions::{Seen, only_moves, only_the_user};
use crate::glide::Halt;
use crate::risk::{Kind, Verdict, is_unsaved, lets_go, is_window_asked_for};
use crate::scene::Element;
use crate::terminals;

/// What is about to be done.
#[derive(Debug)]
pub(crate) enum Action<'a> {
    /// The controls are taken, and nothing is sent yet.
    Lease,
    /// The pointer moves or scrolls. Anything else has to be looked at first, see `Seen`.
    Input(&'a [DiveInputOp]),
    /// Clicks, text and keys, and what `actions::gate` saw on the screen right before.
    Seen(&'a [DiveInputOp], &'a Seen),
    Window(&'a WmAction),
    /// A window action the user named in a shortcut, on the window they see in front.
    Shortcut(&'a WmAction),
    /// An app opens: which one is for `open.rs`.
    Open,
    /// The app does it itself, asked through the accessibility tree.
    Element {
        /// For the rules of the field and of its risk.
        #[allow(dead_code)]
        element: &'a Element,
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

#[derive(Debug, Clone)]
pub(crate) struct Brake {
    halt: Halt,
    epoch: u64,
}

/// An action that may go out, and the window its input is for.
#[derive(Debug)]
pub(crate) struct Admitted {
    pub(crate) brake: Brake,
    pub(crate) target: Option<String>,
}

impl Brake {
    /// Every rule, in this order; the first that refuses gives the reason. Outside a task the
    /// generation is the one of now, so whoever has to wait before the action reads it first and
    /// calls this with `in_task`.
    pub(crate) async fn admit(shared: &Arc<Mutex<SharedState>>, action: &Action<'_>) -> Result<Admitted, String> {
        let admitted = Self::rules(shared, action).await?;
        if matches!(action, Action::Lease | Action::Input(_) | Action::Seen(..)) {
            // It takes the controls next, or has them.
            return Ok(admitted);
        }
        // What is no input needs them as well: without them Esc twice stops nothing, and only whoever
        // asks for them learns whether this lume-comp can do all that the Dive needs.
        crate::daemon::arm_kill_switch(shared).await?;
        // Things may have changed while it asked.
        Self::rules(shared, action).await
    }

    /// The rules alone: whoever takes the controls asks them, and must not take them for that.
    pub(crate) async fn rules(shared: &Arc<Mutex<SharedState>>, action: &Action<'_>) -> Result<Admitted, String> {
        let epoch = task_gen(shared).await;
        read_windows_again(shared, epoch).await;
        // The programs that would get a click or a key are read before 1, with the state free, and 3
        // refuses any other.
        let (brake, programs) = {
            let st = shared.lock().await;
            let goes_on = st.config.enabled && st.may_act(epoch) && !st.deaf && !st.stale;
            (Self { halt: Arc::clone(&st.halt), epoch }, if goes_on { programs_of(&st, action) } else { BTreeSet::new() })
        };
        let looked = terminals::look_at(programs, brake.pulled()).await;
        let st = shared.lock().await;
        // 1. The Dive is on.
        if !st.config.enabled {
            return Err(DIVE_OFF.into());
        }
        // 2. It may act, and nobody stopped the task.
        if !st.may_act(epoch) {
            return Err(STOPPED.into());
        }
        // And Esc twice would be heard, and the windows are the ones of now.
        if st.deaf || st.stale {
            return Err(DEAF.into());
        }
        // 3. The window and its program.
        let target = window_of(&st, action)?;
        if let Some(why) = terminals::refusal(&programs_of(&st, action), &looked) {
            return Err(why.into());
        }
        // 3 to 5. The window the step began with, the field that has the keyboard and the risk of the
        // target. What a model asks to close may not be saved.
        match action {
            Action::Input(ops) if !only_moves(ops) => return Err("refused: nobody looked at what this would press".into()),
            Action::Seen(_, seen) => seen.holds(&st.wm_state)?,
            Action::Window(WmAction::CloseWindow { id }) if !closes_what_was_asked(&st, id) => {
                only_the_user(Verdict::Ask(Kind::Close)).map_or(Ok(()), Err)?;
            }
            // The user named the act, and maybe did not see that something is not saved.
            Action::Shortcut(WmAction::CloseWindow { id }) if st.wm_state.windows.iter().any(|w| w.id == *id && is_unsaved(&w.title)) && !lets_go(&st.asked) => {
                only_the_user(Verdict::Ask(Kind::Close)).map_or(Ok(()), Err)?;
            }
            _ => {}
        }
        //
        // The state is locked from 1 to here and nothing waits, so 2 and 3 still hold for what 4
        // and 5 say. A rule that has to read the screen reads it before `admit` and hands the
        // result in with the action; it must never let go of the lock in the middle.
        // 6. It goes out: `check` is asked again right before.
        Ok(Admitted { brake, target })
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

/// Reads the windows again when something of what lume-comp said was missed. If it does not answer, the
/// door stays shut. A task that may not act anyway does not wait for it: others wait for the controls.
async fn read_windows_again(shared: &Arc<Mutex<SharedState>>, epoch: u64) {
    let read = async {
        loop {
            let (comp, misses) = {
                let st = shared.lock().await;
                if !st.stale || st.deaf || !st.config.enabled || !st.may_act(epoch) {
                    return;
                }
                (st.comp.clone(), st.misses)
            };
            let Ok(now) = comp.snapshot().await else { return };
            let mut st = shared.lock().await;
            // An event may have said it meanwhile, and it is the newer one. If more was missed, this
            // answer may be of before that.
            if st.stale && !st.deaf && st.misses == misses {
                update_wm_state(&mut st, now);
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), read).await;
}

/// The programs `action` would give a click, a key or the keyboard. None when it is refused anyway.
fn programs_of(st: &SharedState, action: &Action<'_>) -> BTreeSet<u32> {
    match action {
        Action::Input(ops) | Action::Seen(ops, _) => input_lands(&st.wm_state, &st.config, ops).map(|(_, programs)| programs).unwrap_or_default(),
        Action::Element { touch: Touch::Focus, .. } => front_of(st).map(|w| w.pid).into_iter().collect(),
        // No click and no key: an app only shows a part of itself, or the compositor moves a window.
        Action::Element { touch: Touch::Reveal, .. } | Action::Lease | Action::Window(_) | Action::Shortcut(_) | Action::Open => BTreeSet::new(),
    }
}

/// The window that has the keyboard.
fn front_of(st: &SharedState) -> Option<&WmWindow> {
    let wm = &st.wm_state;
    let named = wm.focused_window.as_deref().and_then(|id| wm.windows.iter().find(|w| w.id == id));
    named.or_else(|| wm.windows.iter().find(|w| w.focused))
}

/// Whether the request is to close the window with this id, and no other could be meant. A terminal may have
/// something running in it.
fn closes_what_was_asked(st: &SharedState, id: &str) -> bool {
    let meant = |w: &&WmWindow| is_window_asked_for(&st.asked, &w.app_id, &w.title, st.asked_in.as_deref() == Some(w.id.as_str()));
    let mut found = st.wm_state.windows.iter().filter(meant);
    let losing = |w: &WmWindow| is_unsaved(&w.title) && !lets_go(&st.asked);
    matches!((found.next(), found.next()), (Some(w), None) if w.id == id && hands_off(w).is_none() && !losing(w))
}

/// The window the input of `action` is for, or why the Dive leaves that window alone.
fn window_of(st: &SharedState, action: &Action<'_>) -> Result<Option<String>, String> {
    match action {
        Action::Input(ops) | Action::Seen(ops, _) => input_target(&st.wm_state, &st.config, ops),
        Action::Window(action) | Action::Shortcut(action) if !is_allowed_window_action(action) => {
            Err("the Dive only focuses, moves, minimizes, restores, closes, floats or fullscreens windows".into())
        }
        Action::Window(action) => shows_a_terminal(&st.wm_state, action).map_or(Ok(None), |why| Err(why.into())),
        Action::Element { touch, .. } => {
            let front = front_of(st);
            if let Some(front) = front.filter(|w| is_window_blocked(&w.app_id, &w.title, &st.config)) {
                return Err(format!("refused: '{}' has the focus and is on the sensitive-app blocklist", front.app_id));
            }
            // An app that only takes no orders may still scroll.
            let why = front.and_then(hands_off).filter(|why| !(*touch == Touch::Reveal && may_be_shown(why)));
            why.map_or(Ok(None), |why| Err(why.into()))
        }
        Action::Lease | Action::Shortcut(_) | Action::Open => Ok(None),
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

/// The lease while one task has it: the only way to send input to the compositor.
pub(crate) struct HeldLease {
    /// First, so that nothing more of the task goes out by the time the lease is dropped.
    loan: Loan,
    client: DiveLeaseClient,
    brake: Brake,
}

impl HeldLease {
    pub(crate) fn new(client: DiveLeaseClient, brake: Brake, loan: Loan) -> Self {
        Self { loan, client, brake }
    }

    /// Sends one batch. A stop while the compositor carries it out ends the wait, and the lease must
    /// be dropped then, which closes its socket: `return_lease` does so for every stopped task.
    pub(crate) async fn send(&mut self, ops: Vec<DiveInputOp>, target: Option<String>) -> std::io::Result<()> {
        let stopped = || std::io::Error::other(STOPPED);
        self.brake.check().map_err(|_| stopped())?;
        tokio::select! {
            biased;
            sent = self.client.send_input_to(ops, target) => sent,
            () = self.brake.pulled() => Err(stopped()),
        }
    }

    /// The lease goes back where it came from: call it with the state locked.
    pub(crate) fn into_client(self) -> DiveLeaseClient {
        self.loan.settle();
        self.client
    }

    /// The lease is gone, or good for nothing: lume-comp lets go of what it held at once, and the
    /// task ends as in [`Loan::lost`].
    pub(crate) async fn lost(self) {
        let Self { mut loan, client, .. } = self;
        let told = loan.end();
        drop(client);
        if let Some(told) = told {
            let _ = told.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::sources::{code_in, without_tests};

    /// What may start a process, by file and how many times. Which programs they are is for
    /// `nothing_else_in_dive_starts_a_model`; the apps the user asks for start here, in `Brake::start`.
    const SPAWNS: [(&str, usize); 9] = [
        ("aim.rs", 1),
        ("brain.rs", 1),
        ("brake.rs", 1),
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
            // What the accessibility tree does needs the check on the line before it.
            if (line.contains("\"GrabFocus\"") || line.contains("\"ScrollTo\""))
                && !at.checked_sub(1).is_some_and(|before| lines[before].contains("brake.check()"))
            {
                bad("no brake");
            }
        }
        let tight: String = code.split_whitespace().collect();
        let times = |call: &str| tight.matches(call).count();
        let spawns = SPAWNS.iter().find(|(file, _)| *file == name).map_or(0, |(_, times)| *times);
        if times(".spawn()") != spawns {
            found.push(format!("{name}: starts {} processes, not {spawns}", times(".spawn()")));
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
        ] {
            let text = format!("#[cfg(test)]\nuse x;\n#[cfg(test)]\nmod tests {{\n    {bad};\n}}\n");
            assert!(around("look.rs", &without_tests(&text)).is_empty(), "a test may: {bad}");
            let text = format!("{text}fn f() {{\n    {bad};\n}}\n");
            assert!(!around("look.rs", &without_tests(&text)).is_empty(), "{bad}");
        }
    }
}
