// SPDX-License-Identifier: GPL-3.0-only

//! The requests, one at a time: polkitd's `BeginAuthentication` calls wait in
//! a queue; the one on screen gets a helper conversation for the chosen user
//! only once the user submits an answer.
//!
//! Not before: a PAM conversation that ends unanswered (Cancel, Esc, the
//! caller dying, polkitd cancelling) counts as a failed login for
//! pam_faillock, and three lock the account for minutes. Opening PAM only on
//! Authenticate means a request the user does not answer never touches it,
//! so no program can lock the account by asking and dying. The dialog only shows what this tells it and hands back what
//! the user does, tagged with the request's serial, so that nothing typed for
//! one request can ever reach the helper of the next.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::helper::{self, Connect, End, Event};
use crate::request::{Shown, clean};
use crate::secret::Secret;

/// More waiting requests than this are refused (a flood of pkexec calls
/// cannot pile up dialogs).
pub const MAX_QUEUE: usize = 16;
/// A helper that cannot start this many times in a row is given up on until
/// the user tries again.
const MAX_BROKEN_RUNS: u32 = 3;

/// How a request ended, for polkitd.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The helper said SUCCESS (it has told polkitd).
    Authenticated,
    /// The user, polkitd or the caller cancelled.
    Cancelled,
    /// Refused before it was shown (a repeated cookie, a full queue, no user).
    Failed,
}

/// From the D-Bus side.
#[derive(Debug)]
pub enum FromBus {
    Begin {
        cookie: String,
        shown: Box<Shown>,
        reply: oneshot::Sender<Outcome>,
    },
    Cancel {
        cookie: String,
    },
    /// polkitd went away: none of its requests can be answered any more.
    Reset,
}

/// From the dialog: always about the request with `serial`.
#[derive(Debug)]
pub enum FromUi {
    Submit { serial: u64, answer: Secret },
    Pick { serial: u64, identity: usize },
    Cancel { serial: u64 },
}

/// To the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToUi {
    /// A request to show; `picked` is the user selected first.
    Show {
        serial: u64,
        shown: Arc<Shown>,
        picked: usize,
    },
    /// The helper asks (the field takes input); `echo` shows what is typed.
    Prompt {
        serial: u64,
        text: String,
        echo: bool,
    },
    /// Checking what was typed.
    Busy { serial: u64 },
    /// The answer was refused: shake, empty the field; PAM's reason if any.
    Refused { serial: u64, note: Option<String> },
    /// PAM says something (a fingerprint reader, an expired password).
    Note {
        serial: u64,
        text: String,
        error: bool,
    },
    /// The helper cannot be started (polkit broken or missing).
    Unavailable { serial: u64 },
    /// What was typed early was not used (the helper did not ask for a
    /// password in time, or asked something else): the field takes input
    /// again, empty.
    Retry { serial: u64 },
    /// Done with this request: dissolve the dialog.
    Close { serial: u64 },
}

struct Pending {
    cookie: String,
    shown: Arc<Shown>,
    reply: oneshot::Sender<Outcome>,
}

struct Talk {
    generation: u64,
    task: JoinHandle<()>,
    answers: mpsc::UnboundedSender<Secret>,
}

impl Drop for Talk {
    fn drop(&mut self) {
        // Drops the helper's ends: a spawned helper is killed, a socket closed.
        self.task.abort();
    }
}

struct Active {
    request: Pending,
    serial: u64,
    picked: usize,
    talk: Option<Talk>,
    /// The helper asked and waits for the user.
    prompt_open: bool,
    /// Submitted before the helper asked (always so for the first answer: the
    /// helper starts on Submit): sent with its first hidden prompt.
    early: Option<Secret>,
    broken_runs: u32,
    last_error: Option<String>,
}

enum TalkMsg {
    Event(Event),
    End(End),
    /// The helper did not ask in time for what was typed early.
    EarlyExpired,
}

/// The timeouts of a helper conversation.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// To reach the helper and hand it the user and the cookie.
    pub connect: Duration,
    /// For the helper to say something after an answer (PAM's delay after a
    /// wrong password is ~2 s).
    pub reply: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            connect: Duration::from_secs(10),
            reply: Duration::from_secs(60),
        }
    }
}

pub struct Manager {
    connector: Arc<dyn Connect>,
    timeouts: Timeouts,
    to_ui: mpsc::UnboundedSender<ToUi>,
    queue: VecDeque<Pending>,
    active: Option<Active>,
    serial: u64,
    generation: u64,
    talk_tx: mpsc::UnboundedSender<(u64, TalkMsg)>,
    talk_rx: mpsc::UnboundedReceiver<(u64, TalkMsg)>,
}

enum Step {
    Bus(Option<FromBus>),
    Ui(Option<FromUi>),
    Talk(u64, TalkMsg),
    CallerGone,
}

impl Manager {
    pub fn new(
        connector: Arc<dyn Connect>,
        timeouts: Timeouts,
        to_ui: mpsc::UnboundedSender<ToUi>,
    ) -> Manager {
        let (talk_tx, talk_rx) = mpsc::unbounded_channel();
        Manager {
            connector,
            timeouts,
            to_ui,
            queue: VecDeque::new(),
            active: None,
            serial: 0,
            generation: 0,
            talk_tx,
            talk_rx,
        }
    }

    /// Runs until the D-Bus side goes away.
    pub async fn run(
        mut self,
        mut bus: mpsc::UnboundedReceiver<FromBus>,
        mut ui: mpsc::UnboundedReceiver<FromUi>,
    ) {
        let mut ui_open = true;
        loop {
            let step = {
                let Manager {
                    active, talk_rx, ..
                } = &mut self;
                let caller_gone = async {
                    match active.as_mut() {
                        Some(a) => a.request.reply.closed().await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    m = bus.recv() => Step::Bus(m),
                    m = ui.recv(), if ui_open => Step::Ui(m),
                    Some((g, t)) = talk_rx.recv() => Step::Talk(g, t),
                    () = caller_gone => Step::CallerGone,
                }
            };
            match step {
                Step::Bus(Some(m)) => self.on_bus(m),
                Step::Bus(None) => break,
                Step::Ui(Some(m)) => self.on_ui(m),
                Step::Ui(None) => {
                    // No dialog any more: nothing can be answered.
                    ui_open = false;
                    self.finish(Outcome::Cancelled);
                    while let Some(p) = self.queue.pop_front() {
                        let _ = p.reply.send(Outcome::Cancelled);
                    }
                }
                Step::Talk(g, t) => self.on_talk(g, t),
                Step::CallerGone => self.finish(Outcome::Cancelled),
            }
            if !ui_open {
                // Every new request is refused at once from now on.
                while let Some(p) = self.queue.pop_front() {
                    let _ = p.reply.send(Outcome::Cancelled);
                }
            }
        }
        self.finish(Outcome::Cancelled);
        while let Some(p) = self.queue.pop_front() {
            let _ = p.reply.send(Outcome::Cancelled);
        }
    }

    fn on_bus(&mut self, m: FromBus) {
        match m {
            FromBus::Begin {
                cookie,
                shown,
                reply,
            } => {
                let known = self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.request.cookie == cookie)
                    || self.queue.iter().any(|p| p.cookie == cookie);
                if known
                    || self.queue.len() >= MAX_QUEUE
                    || shown.identities.is_empty()
                    || !helper::valid_cookie(&cookie)
                {
                    let _ = reply.send(Outcome::Failed);
                    return;
                }
                self.queue.push_back(Pending {
                    cookie,
                    shown: Arc::new(*shown),
                    reply,
                });
                if self.active.is_none() {
                    self.next();
                }
            }
            FromBus::Reset => {
                while let Some(p) = self.queue.pop_front() {
                    let _ = p.reply.send(Outcome::Cancelled);
                }
                self.finish(Outcome::Cancelled);
            }
            FromBus::Cancel { cookie } => {
                log::info!("polkitd cancelled a request");
                if self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.request.cookie == cookie)
                {
                    self.finish(Outcome::Cancelled);
                } else if let Some(at) = self.queue.iter().position(|p| p.cookie == cookie)
                    && let Some(p) = self.queue.remove(at)
                {
                    let _ = p.reply.send(Outcome::Cancelled);
                }
            }
        }
    }

    fn on_ui(&mut self, m: FromUi) {
        let serial = match &m {
            FromUi::Submit { serial, .. }
            | FromUi::Pick { serial, .. }
            | FromUi::Cancel { serial } => *serial,
        };
        let Some(a) = self.active.as_mut().filter(|a| a.serial == serial) else {
            // About a request that is gone: an Enter that came too late.
            if let FromUi::Submit { mut answer, .. } = m {
                answer.wipe();
            }
            return;
        };
        match m {
            FromUi::Submit { answer, .. } => {
                if answer.is_empty() {
                    return;
                }
                if a.prompt_open
                    && let Some(t) = &a.talk
                {
                    a.prompt_open = false;
                    let _ = t.answers.send(answer);
                    let _ = self.to_ui.send(ToUi::Busy { serial });
                    return;
                }
                // The helper starts now (or has not asked yet): the answer
                // waits for its first prompt, for a while.
                if let Some(mut old) = a.early.replace(answer) {
                    old.wipe();
                }
                let _ = self.to_ui.send(ToUi::Busy { serial });
                if a.talk.is_none() {
                    a.broken_runs = 0;
                    self.start_talk();
                }
            }
            FromUi::Pick { identity, .. } => {
                if identity < a.request.shown.identities.len() && identity != a.picked {
                    // The next Submit starts the helper for this user.
                    a.picked = identity;
                    if let Some(mut s) = a.early.take() {
                        s.wipe();
                    }
                    a.broken_runs = 0;
                    a.talk = None;
                    a.prompt_open = false;
                }
            }
            FromUi::Cancel { .. } => self.finish(Outcome::Cancelled),
        }
    }

    fn on_talk(&mut self, generation: u64, msg: TalkMsg) {
        let Some(a) = self.active.as_mut() else {
            return;
        };
        if a.talk.as_ref().map(|t| t.generation) != Some(generation) {
            return; // a conversation already given up
        }
        let serial = a.serial;
        match msg {
            TalkMsg::Event(Event::Prompt { text, echo }) => {
                a.broken_runs = 0;
                match (a.early.take(), &a.talk) {
                    // Only a hidden prompt gets what was typed (hidden) early.
                    (Some(answer), Some(t)) if !echo => {
                        let _ = t.answers.send(answer);
                    }
                    (early, _) => {
                        if let Some(mut s) = early {
                            s.wipe();
                        }
                        a.prompt_open = true;
                        let _ = self.to_ui.send(ToUi::Prompt {
                            serial,
                            text: clean(&text, 120),
                            echo,
                        });
                    }
                }
            }
            TalkMsg::Event(Event::Error(s)) => {
                let text = clean(&s, 200);
                a.last_error = Some(text.clone());
                let _ = self.to_ui.send(ToUi::Note {
                    serial,
                    text,
                    error: true,
                });
            }
            TalkMsg::Event(Event::Info(s)) => {
                let _ = self.to_ui.send(ToUi::Note {
                    serial,
                    text: clean(&s, 200),
                    error: false,
                });
            }
            TalkMsg::EarlyExpired => {
                if let Some(mut s) = a.early.take() {
                    s.wipe();
                    a.talk = None;
                    a.prompt_open = false;
                    log::warn!("request {serial}: the helper did not ask in time");
                    let _ = self.to_ui.send(ToUi::Note {
                        serial,
                        text: "Not ready for the password yet. Try again.".into(),
                        error: true,
                    });
                    let _ = self.to_ui.send(ToUi::Retry { serial });
                }
            }
            TalkMsg::End(End::Success) => self.finish(Outcome::Authenticated),
            TalkMsg::End(End::Refused) => {
                log::info!("request {serial}: refused, asking again");
                let note = a.last_error.take();
                let _ = self.to_ui.send(ToUi::Refused { serial, note });
                // The next try gets a new conversation when it is submitted,
                // and nothing typed for this one may carry over to it.
                if let Some(mut s) = a.early.take() {
                    s.wipe();
                }
                a.talk = None;
                a.prompt_open = false;
            }
            TalkMsg::End(End::Broken) => {
                a.broken_runs += 1;
                log::warn!(
                    "request {serial}: the helper stopped ({} in a row)",
                    a.broken_runs
                );
                if a.early.is_some() && a.broken_runs < MAX_BROKEN_RUNS {
                    // The answer still waits: another helper gets it.
                    self.start_talk();
                    return;
                }
                if let Some(mut s) = a.early.take() {
                    s.wipe();
                }
                a.talk = None;
                a.prompt_open = false;
                if a.broken_runs >= MAX_BROKEN_RUNS {
                    let _ = self.to_ui.send(ToUi::Unavailable { serial });
                } else {
                    // Nothing waits for it: no new conversation until the
                    // user submits again.
                    let _ = self.to_ui.send(ToUi::Note {
                        serial,
                        text: "The password could not be checked. Try again.".into(),
                        error: true,
                    });
                    let _ = self.to_ui.send(ToUi::Retry { serial });
                }
            }
        }
    }

    /// Shows the next request in the queue, if any.
    fn next(&mut self) {
        let Some(request) = self.queue.pop_front() else {
            return;
        };
        self.serial += 1;
        let serial = self.serial;
        log::info!(
            "request {serial}: {} for {} ({} waiting)",
            request.shown.action_id,
            if request.shown.requester.chain.is_empty() {
                "?"
            } else {
                &request.shown.requester.chain
            },
            self.queue.len()
        );
        let _ = self.to_ui.send(ToUi::Show {
            serial,
            shown: request.shown.clone(),
            picked: 0,
        });
        self.active = Some(Active {
            request,
            serial,
            picked: 0,
            talk: None,
            prompt_open: false,
            early: None,
            broken_runs: 0,
            last_error: None,
        });
    }

    /// A new helper conversation for the active request and its chosen user
    /// (the previous one, if any, is closed), started by a Submit; the
    /// waiting answer expires if the helper does not ask in time.
    fn start_talk(&mut self) {
        let Some(a) = self.active.as_mut() else {
            return;
        };
        a.talk = None;
        a.prompt_open = false;
        a.last_error = None;
        self.generation += 1;
        let generation = self.generation;
        let Some(user) = a
            .request
            .shown
            .identities
            .get(a.picked)
            .map(|i| i.name.clone())
        else {
            return;
        };
        let cookie = a.request.cookie.clone();
        let connector = self.connector.clone();
        let timeouts = self.timeouts;
        let tx = self.talk_tx.clone();
        let (answers, answers_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            let io = match tokio::time::timeout(timeouts.connect, connector.connect(&user, &cookie))
                .await
            {
                Ok(Ok(io)) => io,
                Ok(Err(e)) => {
                    log::warn!("polkit helper: {e}");
                    let _ = tx.send((generation, TalkMsg::End(End::Broken)));
                    return;
                }
                Err(_) => {
                    log::warn!("polkit helper: no connection in {:?}", timeouts.connect);
                    let _ = tx.send((generation, TalkMsg::End(End::Broken)));
                    return;
                }
            };
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
            let talk = helper::converse(io, ev_tx, answers_rx, timeouts.reply);
            tokio::pin!(talk);
            let end = loop {
                tokio::select! {
                    end = &mut talk => break end,
                    Some(ev) = ev_rx.recv() => { let _ = tx.send((generation, TalkMsg::Event(ev))); }
                }
            };
            while let Ok(ev) = ev_rx.try_recv() {
                let _ = tx.send((generation, TalkMsg::Event(ev)));
            }
            let _ = tx.send((generation, TalkMsg::End(end)));
        });
        a.talk = Some(Talk {
            generation,
            task,
            answers,
        });
        if a.early.is_some() {
            let tx = self.talk_tx.clone();
            let wait = self.timeouts.connect;
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                let _ = tx.send((generation, TalkMsg::EarlyExpired));
            });
        }
    }

    /// Ends the active request with `outcome` and shows the next.
    fn finish(&mut self, outcome: Outcome) {
        let Some(mut a) = self.active.take() else {
            return;
        };
        a.talk = None;
        if let Some(mut s) = a.early.take() {
            s.wipe();
        }
        log::info!("request {}: {outcome:?}", a.serial);
        let _ = a.request.reply.send(outcome);
        let _ = self.to_ui.send(ToUi::Close { serial: a.serial });
        self.next();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::helper::{Connecting, HelperIo};
    use crate::request::{Identity, Requester};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// A helper behind a pipe: asks with `first` (nothing at all when empty),
    /// answers SUCCESS for `good`, FAILURE otherwise. `broken` ones cannot be
    /// reached.
    pub struct FakeHelper {
        pub good: String,
        pub broken: bool,
        pub first: &'static str,
        /// (user, cookie) of every connection, and every answer it read.
        pub connections: Mutex<Vec<(String, String)>>,
        pub answers: Arc<Mutex<Vec<String>>>,
    }

    impl FakeHelper {
        pub fn new(good: &str) -> Arc<FakeHelper> {
            Arc::new(FakeHelper {
                good: good.into(),
                broken: false,
                first: "PAM_PROMPT_ECHO_OFF Password: \n",
                connections: Mutex::default(),
                answers: Arc::default(),
            })
        }
    }

    impl Connect for FakeHelper {
        fn connect<'a>(&'a self, user: &'a str, cookie: &'a str) -> Connecting<'a> {
            Box::pin(async move {
                self.connections
                    .lock()
                    .unwrap()
                    .push((user.to_string(), cookie.to_string()));
                if self.broken {
                    return Err(std::io::Error::other("no helper"));
                }
                let (agent_side, helper_side) = tokio::io::duplex(4096);
                let (ar, aw) = tokio::io::split(agent_side);
                let (hr, mut hw) = tokio::io::split(helper_side);
                let good = format!("{}\n", self.good);
                let answers = self.answers.clone();
                let first = self.first;
                tokio::spawn(async move {
                    let mut r = BufReader::new(hr);
                    if first.is_empty() {
                        // Silent: holds the line open until it is closed.
                        let mut sink = String::new();
                        let _ = r.read_line(&mut sink).await;
                        return;
                    }
                    if hw.write_all(first.as_bytes()).await.is_err() {
                        return;
                    }
                    let mut got = String::new();
                    if r.read_line(&mut got).await.unwrap_or(0) == 0 {
                        return;
                    }
                    answers.lock().unwrap().push(got.trim_end().to_string());
                    let _ = hw
                        .write_all(if got == good {
                            b"SUCCESS\n"
                        } else {
                            b"FAILURE\n"
                        })
                        .await;
                });
                Ok(HelperIo::new(ar, aw))
            })
        }
    }

    pub fn shown(n: usize) -> Shown {
        let me = unsafe { libc::getuid() };
        let ids = (0..n)
            .map(|i| Identity {
                uid: me + i as u32,
                name: format!("user{i}"),
                real_name: format!("User {i}"),
            })
            .collect();
        Shown::new(
            "org.example.do",
            "Authentication is required",
            "",
            &HashMap::new(),
            ids,
            Requester::default(),
        )
    }

    struct Rig {
        bus: mpsc::UnboundedSender<FromBus>,
        ui: mpsc::UnboundedSender<FromUi>,
        seen: mpsc::UnboundedReceiver<ToUi>,
    }

    fn rig(helper: Arc<FakeHelper>) -> Rig {
        let (bus, bus_rx) = mpsc::unbounded_channel();
        let (ui, ui_rx) = mpsc::unbounded_channel();
        let (to_ui, seen) = mpsc::unbounded_channel();
        let m = Manager::new(
            helper,
            Timeouts {
                connect: Duration::from_secs(2),
                reply: Duration::from_secs(5),
            },
            to_ui,
        );
        tokio::spawn(m.run(bus_rx, ui_rx));
        Rig { bus, ui, seen }
    }

    impl Rig {
        fn begin(&self, cookie: &str, shown: Shown) -> oneshot::Receiver<Outcome> {
            let (reply, rx) = oneshot::channel();
            self.bus
                .send(FromBus::Begin {
                    cookie: cookie.into(),
                    shown: Box::new(shown),
                    reply,
                })
                .unwrap();
            rx
        }
        async fn next(&mut self) -> ToUi {
            tokio::time::timeout(Duration::from_secs(5), self.seen.recv())
                .await
                .expect("ui message")
                .unwrap()
        }
        async fn shown(&mut self) -> u64 {
            loop {
                if let ToUi::Show { serial, .. } = self.next().await {
                    return serial;
                }
            }
        }
        fn submit(&self, serial: u64, pw: &str) {
            self.ui
                .send(FromUi::Submit {
                    serial,
                    answer: Secret::new(pw.into()),
                })
                .unwrap();
        }
    }

    fn cookies(h: &FakeHelper) -> Vec<String> {
        h.connections
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.1.clone())
            .collect()
    }

    #[tokio::test]
    async fn the_right_password_authenticates() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        r.submit(serial, "right");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Close { serial });
        assert_eq!(done.await.unwrap(), Outcome::Authenticated);
        assert_eq!(
            *h.connections.lock().unwrap(),
            vec![("user0".to_string(), "c-1".to_string())]
        );
    }

    #[tokio::test]
    async fn nothing_reaches_pam_before_the_user_submits() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(cookies(&h).is_empty(), "no helper while nobody answered");
        r.submit(serial, "right");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Close { serial });
        assert_eq!(done.await.unwrap(), Outcome::Authenticated);
        assert_eq!(*h.answers.lock().unwrap(), vec!["right".to_string()]);
    }

    #[tokio::test]
    async fn a_wrong_password_shakes_and_the_next_try_has_its_own_helper() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        r.submit(serial, "wrong");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Refused { serial, note: None });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(cookies(&h).len(), 1, "no new helper until the next try");
        r.submit(serial, "right");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Close { serial });
        assert_eq!(done.await.unwrap(), Outcome::Authenticated);
        assert_eq!(cookies(&h).len(), 2);
        assert_eq!(
            *h.answers.lock().unwrap(),
            vec!["wrong".to_string(), "right".to_string()]
        );
    }

    #[tokio::test]
    async fn the_user_cancels_without_touching_pam() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        r.ui.send(FromUi::Cancel { serial }).unwrap();
        assert_eq!(r.next().await, ToUi::Close { serial });
        assert_eq!(done.await.unwrap(), Outcome::Cancelled);
        assert!(cookies(&h).is_empty());
    }

    #[tokio::test]
    async fn after_a_wrong_password_a_cancel_starts_nothing_more() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        r.submit(serial, "wrong");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Refused { serial, note: None });
        r.ui.send(FromUi::Cancel { serial }).unwrap();
        assert_eq!(r.next().await, ToUi::Close { serial });
        assert_eq!(done.await.unwrap(), Outcome::Cancelled);
        assert_eq!(cookies(&h).len(), 1, "only the wrong try reached PAM");
    }

    #[tokio::test]
    async fn polkitd_cancels_the_active_and_a_queued_request() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let first = r.begin("c-1", shown(1));
        let second = r.begin("c-2", shown(1));
        let third = r.begin("c-3", shown(1));
        let s1 = r.shown().await;
        r.bus
            .send(FromBus::Cancel {
                cookie: "c-2".into(),
            })
            .unwrap();
        assert_eq!(second.await.unwrap(), Outcome::Cancelled);
        r.bus
            .send(FromBus::Cancel {
                cookie: "c-1".into(),
            })
            .unwrap();
        assert_eq!(r.next().await, ToUi::Close { serial: s1 });
        assert_eq!(first.await.unwrap(), Outcome::Cancelled);
        // The third comes next.
        let s3 = r.shown().await;
        assert!(s3 > s1);
        r.submit(s3, "right");
        assert_eq!(r.next().await, ToUi::Busy { serial: s3 });
        assert_eq!(r.next().await, ToUi::Close { serial: s3 });
        assert_eq!(third.await.unwrap(), Outcome::Authenticated);
        // The cancelled ones never reached PAM.
        assert_eq!(cookies(&h), vec!["c-3".to_string()]);
    }

    #[tokio::test]
    async fn two_requests_one_at_a_time_and_a_late_enter_goes_nowhere() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let first = r.begin("c-1", shown(1));
        let second = r.begin("c-2", shown(1));
        let s1 = r.shown().await;
        r.submit(s1, "right");
        assert_eq!(r.next().await, ToUi::Busy { serial: s1 });
        assert_eq!(r.next().await, ToUi::Close { serial: s1 });
        assert_eq!(first.await.unwrap(), Outcome::Authenticated);
        let s2 = r.shown().await;
        assert_ne!(s1, s2);
        // Something typed for the first one, arriving now: ignored.
        r.submit(s1, "right");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(h.answers.lock().unwrap().len(), 1);
        assert_eq!(cookies(&h).len(), 1);
        r.submit(s2, "right");
        assert_eq!(r.next().await, ToUi::Busy { serial: s2 });
        assert_eq!(r.next().await, ToUi::Close { serial: s2 });
        assert_eq!(second.await.unwrap(), Outcome::Authenticated);
    }

    #[tokio::test]
    async fn an_echoed_first_prompt_does_not_get_the_password() {
        let h = Arc::new(FakeHelper {
            first: "PAM_PROMPT_ECHO_ON Login code: \n",
            ..Arc::try_unwrap(FakeHelper::new("1234")).ok().unwrap()
        });
        let mut r = rig(h.clone());
        let done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        r.submit(serial, "hunter2");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(
            r.next().await,
            ToUi::Prompt {
                serial,
                text: "Login code:".into(),
                echo: true
            }
        );
        assert!(
            h.answers.lock().unwrap().is_empty(),
            "the password was not sent"
        );
        r.submit(serial, "1234");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Close { serial });
        assert_eq!(done.await.unwrap(), Outcome::Authenticated);
        assert_eq!(*h.answers.lock().unwrap(), vec!["1234".to_string()]);
    }

    #[tokio::test]
    async fn an_answer_the_helper_never_asks_for_expires() {
        let h = Arc::new(FakeHelper {
            first: "",
            ..Arc::try_unwrap(FakeHelper::new("right")).ok().unwrap()
        });
        let mut r = rig(h.clone());
        let _done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        r.submit(serial, "right");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert!(matches!(r.next().await, ToUi::Note { error: true, .. }));
        assert_eq!(r.next().await, ToUi::Retry { serial });
        assert!(h.answers.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn picking_another_user_starts_the_helper_for_them_on_submit() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let done = r.begin("c-1", shown(2));
        let serial = r.shown().await;
        r.ui.send(FromUi::Pick {
            serial,
            identity: 1,
        })
        .unwrap();
        // An index out of range changes nothing.
        r.ui.send(FromUi::Pick {
            serial,
            identity: 9,
        })
        .unwrap();
        r.submit(serial, "right");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Close { serial });
        assert_eq!(done.await.unwrap(), Outcome::Authenticated);
        let users: Vec<String> = h
            .connections
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.0.clone())
            .collect();
        assert_eq!(users, vec!["user1".to_string()]);
    }

    #[tokio::test]
    async fn the_caller_going_away_closes_the_dialog() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        drop(done);
        assert_eq!(r.next().await, ToUi::Close { serial });
        assert!(cookies(&h).is_empty());
    }

    #[tokio::test]
    async fn repeated_cookies_full_queues_and_no_users_are_refused() {
        let h = FakeHelper::new("right");
        let mut r = rig(h.clone());
        let _a = r.begin("c-1", shown(1));
        let _ = r.shown().await;
        assert_eq!(r.begin("c-1", shown(1)).await.unwrap(), Outcome::Failed);
        assert_eq!(r.begin("c-x", shown(0)).await.unwrap(), Outcome::Failed);
        assert_eq!(
            r.begin("bad cookie", shown(1)).await.unwrap(),
            Outcome::Failed
        );
        let mut queued = vec![];
        for i in 0..MAX_QUEUE {
            queued.push(r.begin(&format!("q-{i}"), shown(1)));
        }
        assert_eq!(
            r.begin("one-too-many", shown(1)).await.unwrap(),
            Outcome::Failed
        );
    }

    #[tokio::test]
    async fn a_helper_that_never_starts_is_given_up_on() {
        let h = Arc::new(FakeHelper {
            broken: true,
            ..Arc::try_unwrap(FakeHelper::new("x")).ok().unwrap()
        });
        let mut r = rig(h.clone());
        let _done = r.begin("c-1", shown(1));
        let serial = r.shown().await;
        r.submit(serial, "x");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Unavailable { serial });
        assert_eq!(cookies(&h).len(), MAX_BROKEN_RUNS as usize);
        // Trying again starts it again.
        r.submit(serial, "x");
        assert_eq!(r.next().await, ToUi::Busy { serial });
        assert_eq!(r.next().await, ToUi::Unavailable { serial });
    }
}
