// SPDX-License-Identifier: GPL-3.0-only
//! The service: the engine on a thread of its own, and around it the window in
//! front (lume-comp), the lock (logind), the questions (the bar's notifications),
//! `routines.json` changed by hand, and `lume-routined.sock` (CONTRATO, 8).

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use lume_routines::catalog::Catalog;
use lume_routines::routine::Routine;
use lume_routines::texts;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};

use crate::engine::{AskKey, Engine, Front, Now, Out, Refusal};
use crate::front::FrontWatch;
use crate::hands::RealHands;
use crate::store::{self, FileStore, Paths};

pub enum Input {
    Front(Option<Front>),
    Locked(bool),
    Answered(AskKey, usize),
    AskClosed(AskKey),
    /// The button of a rest's notice.
    Resumed(AskKey),
    Cmd { msg: Value, conn: u64, reply: oneshot::Sender<Value> },
    Watch(mpsc::UnboundedSender<String>),
    /// A connection closed: its trials give back.
    Gone(u64),
    Reload,
    Quit,
}

#[derive(Debug)]
pub enum Effect {
    Ask { key: AskKey, title: String, text: String, answers: Vec<String>, timeout_ms: u64 },
    /// Told, not asked: it does not pass Do Not Disturb, and stays in the Notification Centre
    /// until it is closed. `resume`: with the button to go on at once.
    Tell { key: AskKey, title: String, text: String, resume: bool },
    CloseAsk(AskKey),
    Minimize(String),
}

pub fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub fn now() -> Now {
    Now { at: Instant::now(), ms: wall_ms() }
}

// ---- the engine's thread ----

pub fn engine_loop(rt: Handle, paths: Paths, rx: Receiver<Input>, fx: mpsc::UnboundedSender<Effect>) {
    let start = now();
    if let Err(e) = store::prune_history(&paths.history, start.ms) {
        log::warn!("history: {e}");
    }
    let routines = store::load_routines(&paths.routines);
    let owed = store::load_owed(&paths.owed);
    if !owed.owed.is_empty() {
        log::info!("{} debts from the last run: paying them first", owed.owed.len());
    }
    let state_path = paths.state.clone();
    let mut e = Engine::new(RealHands::new(rt), FileStore { paths }, routines, owed, start);
    let mut out = Publisher { epoch: start.ms, seq: 0, state_path, fx, watchers: Vec::new() };
    let mut front: Option<Front> = None;
    let mut locked = false;
    let mut trials: HashMap<u64, Vec<String>> = HashMap::new();
    let outs = e.take_out();
    out.publish(&mut e, outs, true);

    loop {
        let input = match e.next_due() {
            Some(due) => match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(i) => Some(i),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => Some(Input::Quit),
            },
            None => Some(rx.recv().unwrap_or(Input::Quit)),
        };
        let n = now();
        let mut force = false;
        match input {
            None => e.tick(n),
            Some(Input::Front(f)) => {
                front = f;
                e.front(n, front.clone(), locked);
            }
            Some(Input::Locked(l)) => {
                locked = l;
                e.front(n, front.clone(), locked);
            }
            Some(Input::Answered(k, i)) => e.answered(n, k, i),
            Some(Input::AskClosed(k)) => e.ask_closed(k),
            Some(Input::Resumed(k)) => e.resumed(n, k),
            Some(Input::Cmd { msg, conn, reply }) => {
                let r = command(&mut e, n, &msg, conn, &mut trials);
                let _ = reply.send(r);
            }
            Some(Input::Watch(w)) => {
                let s = e.state(n, out.epoch, out.seq);
                let _ = w.send(json!({ "event": "state", "data": s }).to_string());
                let _ = w.send(json!({ "event": "routines", "data": e.routines() }).to_string());
                out.watchers.push(w);
            }
            Some(Input::Gone(conn)) => {
                for id in trials.remove(&conn).unwrap_or_default() {
                    e.untry(n, &id);
                }
            }
            Some(Input::Reload) => {
                let r = store::load_routines(&e.store().paths.routines);
                if !(e.readable() && r.as_ref() == Some(e.routines())) {
                    log::info!("routines.json changed outside: read again");
                    e.reload(n, r);
                    force = true;
                }
            }
            Some(Input::Quit) => {
                e.quit(n);
                let outs = e.take_out();
                out.publish(&mut e, outs, false);
                let mut s = e.state(now(), out.epoch, out.seq + 1);
                s["reachable"] = json!(false);
                s["why"] = json!("stopped");
                let _ = store::write_whole(&out.state_path, &serde_json::to_vec_pretty(&s).unwrap_or_default());
                if !e.owed().owed.is_empty() {
                    log::warn!("leaving with {} debts: the next start pays them", e.owed().owed.len());
                }
                return;
            }
        }
        let outs = e.take_out();
        out.publish(&mut e, outs, force);
    }
}

/// Sends what the engine asked for out, and writes and tells `pc.json` when it changed.
struct Publisher {
    epoch: u64,
    seq: u64,
    state_path: std::path::PathBuf,
    fx: mpsc::UnboundedSender<Effect>,
    watchers: Vec<mpsc::UnboundedSender<String>>,
}

impl Publisher {
    fn publish(&mut self, e: &mut Engine<RealHands, FileStore>, outs: Vec<Out>, force: bool) {
        let mut state = force;
        let mut routines = force;
        for o in outs {
            match o {
                Out::Ask { key, routine, text, answers, timeout_ms } => {
                    let _ = self.fx.send(Effect::Ask { key, title: e.name_of(&routine), text, answers, timeout_ms });
                }
                Out::Rest { key, routine, until_ms } => {
                    let text = texts::resting(until_ms, texts::h24());
                    let _ = self.fx.send(Effect::Tell { key, title: e.name_of(&routine), text, resume: true });
                }
                Out::Loop { key, routine } => {
                    let text = format!("{}.", texts::error("loop").unwrap_or_default());
                    let _ = self.fx.send(Effect::Tell { key, title: e.name_of(&routine), text, resume: false });
                }
                Out::CloseAsk { key } => {
                    let _ = self.fx.send(Effect::CloseAsk(key));
                }
                Out::Minimize { window } => {
                    let _ = self.fx.send(Effect::Minimize(window));
                }
                Out::State => state = true,
                Out::Routines => routines = true,
            }
        }
        if state {
            self.seq += 1;
            let s = e.state(now(), self.epoch, self.seq);
            if let Err(err) = store::write_whole(&self.state_path, &serde_json::to_vec_pretty(&s).unwrap_or_default()) {
                log::warn!("pc.json: {err}");
            }
            let line = json!({ "event": "state", "data": s }).to_string();
            self.watchers.retain(|w| w.send(line.clone()).is_ok());
        }
        if routines {
            let line = json!({ "event": "routines", "data": e.routines() }).to_string();
            self.watchers.retain(|w| w.send(line.clone()).is_ok());
        }
    }
}

fn ok(data: Value) -> Value {
    json!({ "ok": true, "data": data })
}

fn refused(r: Refusal) -> Value {
    let mut v = json!({ "ok": false, "code": r.code, "error": lume_routines::texts::error(r.code).unwrap_or(r.code), "why": r.why });
    if let Some(at) = r.at {
        v["at"] = json!(at);
    }
    v
}

fn command(e: &mut Engine<RealHands, FileStore>, n: Now, msg: &Value, conn: u64, trials: &mut HashMap<u64, Vec<String>>) -> Value {
    let id = msg.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
    let base_rev = msg.get("base_rev").and_then(Value::as_u64).unwrap_or(0);
    let state = |e: &Engine<RealHands, FileStore>| e.state(n, 0, 0);
    let routine = |msg: &Value| -> Result<Routine, Refusal> {
        serde_json::from_value(msg.get("routine").cloned().unwrap_or(Value::Null))
            .map_err(|err| Refusal { code: "invalid", why: err.to_string(), at: Some("routine".into()) })
    };
    let r = match msg.get("cmd").and_then(Value::as_str).unwrap_or_default() {
        "set" => match msg.get("on").and_then(Value::as_bool) {
            Some(on) => e.set(n, &id, on).map(|_| state(e)),
            None => Err(Refusal { code: "invalid", why: "on".into(), at: Some("on".into()) }),
        },
        "stop" => e.stop(n, &id).map(|_| state(e)),
        "stop_all" => e.stop_all(n).map(|_| state(e)),
        "resume" => e.resume(n).map(|_| state(e)),
        "save" => match routine(msg).and_then(|r| e.save(n, r, base_rev)) {
            Ok(r) => Ok(json!(r)),
            Err(r) if r.code == "stale" => {
                let mut v = refused(r);
                let id = msg.pointer("/routine/id").and_then(Value::as_str).unwrap_or_default();
                v["data"] = json!(e.routines().routines.iter().find(|x| x.id == id));
                return v;
            }
            Err(r) => Err(r),
        },
        "move" => match msg.get("to").and_then(Value::as_u64) {
            Some(to) => e.move_to(n, &id, to as usize).map(|_| json!(e.routines())),
            None => Err(Refusal { code: "invalid", why: "to".into(), at: Some("to".into()) }),
        },
        "delete" => match e.delete(n, &id, base_rev) {
            Err(r) if r.code == "stale" => {
                let mut v = refused(r);
                v["data"] = json!(e.routines().routines.iter().find(|x| x.id == id));
                return v;
            }
            other => other.map(|_| state(e)),
        },
        "try" => routine(msg).and_then(|r| e.try_it(n, r)).map(|tid| {
            trials.entry(conn).or_default().push(tid.clone());
            json!({ "id": tid })
        }),
        other => Err(Refusal { code: "unsupported", why: format!("cmd {other}"), at: None }),
    };
    match r {
        Ok(v) => ok(v),
        Err(r) => refused(r),
    }
}

// ---- around it ----

/// The window in front, from lume-comp.
pub async fn watch_front(tx: Sender<Input>) {
    let mut rx = lume_wm::lume_comp::subscribe();
    let mut fw = FrontWatch::default();
    let mut last: Option<Option<Front>> = None;
    loop {
        let f = fw.see(&rx.borrow_and_update());
        if last.as_ref() != Some(&f) {
            last = Some(f.clone());
            if tx.send(Input::Front(f)).is_err() {
                return;
            }
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// The graphical session's `LockedHint` (lume-comp keeps it). A user service is in no
/// session itself, so the session is the user's `Display`.
pub async fn watch_lock(tx: Sender<Input>) {
    loop {
        if let Err(e) = lock_once(&tx).await {
            log::warn!("logind: {e}; the lock is not seen");
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

async fn lock_once(tx: &Sender<Input>) -> zbus::Result<()> {
    let sys = zbus::Connection::system().await?;
    let user = zbus::Proxy::new(&sys, "org.freedesktop.login1", "/org/freedesktop/login1/user/self", "org.freedesktop.login1.User").await?;
    let (_, path): (String, zbus::zvariant::OwnedObjectPath) = user.get_property("Display").await?;
    let session = zbus::Proxy::new(&sys, "org.freedesktop.login1", path, "org.freedesktop.login1.Session").await?;
    let mut changes = session.receive_property_changed::<bool>("LockedHint").await;
    let _ = tx.send(Input::Locked(session.get_property::<bool>("LockedHint").await?));
    while let Some(c) = changes.next().await {
        if let Ok(l) = c.get().await {
            let _ = tx.send(Input::Locked(l));
        }
    }
    Ok(())
}

/// `routines.json` changed outside (or became readable).
pub async fn watch_routines(path: std::path::PathBuf, tx: Sender<Input>) {
    let r = lume_shell_core::file_watch::watch_file(path, move || tx.send(Input::Reload).is_ok()).await;
    if let Err(e) = r {
        log::warn!("routines.json is not watched: {e}");
    }
}

const NOTIF: &str = "org.freedesktop.Notifications";
const NOTIF_PATH: &str = "/org/freedesktop/Notifications";
/// How long what is told stays over the windows; then it is in the Notification Centre.
const TELL_MS: i32 = 10_000;
const RESUME: &str = "resume";

/// Puts a card on the screen, and gives its id.
async fn show(conn: &zbus::Connection, icon: &str, title: &str, text: &str, actions: Vec<String>, pierce: bool, ms: i32) -> zbus::Result<u32> {
    let mut hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    if pierce {
        hints.insert("x-lume-pierce", true.into());
    }
    hints.insert("resident", true.into());
    hints.insert("urgency", 1u8.into());
    conn.call_method(Some(NOTIF), NOTIF_PATH, Some(NOTIF), "Notify", &("Routines", 0u32, icon, title, text, actions, hints, ms))
        .await?
        .body()
        .deserialize::<u32>()
}

/// Questions through the bar's notifications (with `x-lume-pierce`: he asked to be asked,
/// so it passes Do Not Disturb), and windows to minimize.
pub async fn effects(mut rx: mpsc::UnboundedReceiver<Effect>, tx: Sender<Input>) {
    let conn = match zbus::Connection::session().await {
        Ok(c) => c,
        Err(e) => {
            log::error!("session bus: {e}; no question can be asked");
            while let Some(fx) = rx.recv().await {
                if let Effect::Minimize(w) = fx {
                    minimize(w).await;
                }
            }
            return;
        }
    };
    let shown: Arc<Mutex<HashMap<u32, AskKey>>> = Arc::default();
    tokio::spawn(answers(conn.clone(), shown.clone(), tx.clone()));
    while let Some(fx) = rx.recv().await {
        match fx {
            Effect::Ask { key, title, text, answers, timeout_ms } => {
                let mut actions: Vec<String> = Vec::new();
                for (i, a) in answers.iter().enumerate() {
                    actions.push(format!("a{i}"));
                    actions.push(a.clone());
                }
                let title = if title.is_empty() { "Routines".to_string() } else { title };
                match show(&conn, "dialog-question", &text, &title, actions, true, timeout_ms as i32).await {
                    Ok(id) => {
                        shown.lock().unwrap().insert(id, key);
                        // Nobody answered: it goes on as it was, and the card goes.
                        let (conn, shown, tx) = (conn.clone(), shown.clone(), tx.clone());
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
                            // Of this question still: another bar counts its cards from one again.
                            let ours = {
                                let mut s = shown.lock().unwrap();
                                s.get(&id) == Some(&key) && s.remove(&id).is_some()
                            };
                            if ours {
                                close(&conn, id).await;
                                let _ = tx.send(Input::AskClosed(key));
                            }
                        });
                    }
                    Err(e) => {
                        log::warn!("the question could not be shown: {e}");
                        let _ = tx.send(Input::AskClosed(key));
                    }
                }
            }
            Effect::Tell { key, title, text, resume } => {
                let title = if title.is_empty() { "Routines".to_string() } else { title };
                let actions = if resume { vec![RESUME.to_string(), "Resume Now".to_string()] } else { Vec::new() };
                match show(&conn, "dialog-information", &title, &text, actions, false, TELL_MS).await {
                    Ok(id) => {
                        shown.lock().unwrap().insert(id, key);
                    }
                    Err(e) => log::warn!("the notice could not be shown: {e}"),
                }
            }
            Effect::CloseAsk(key) => {
                let id = {
                    let mut s = shown.lock().unwrap();
                    let id = s.iter().find(|(_, k)| **k == key).map(|(id, _)| *id);
                    if let Some(id) = id {
                        s.remove(&id);
                    }
                    id
                };
                if let Some(id) = id {
                    close(&conn, id).await;
                }
            }
            Effect::Minimize(w) => minimize(w).await,
        }
    }
}

async fn minimize(window: String) {
    if let Err(e) = lume_wm::lume_comp::send_action(lume_wm::WmAction::MinimizeWindow { id: window }).await {
        log::warn!("minimize: {e}");
    }
}

async fn close(conn: &zbus::Connection, id: u32) {
    let _ = conn.call_method(Some(NOTIF), NOTIF_PATH, Some(NOTIF), "CloseNotification", &(id,)).await;
}

async fn answers(conn: zbus::Connection, shown: Arc<Mutex<HashMap<u32, AskKey>>>, tx: Sender<Input>) {
    let run = async {
        let p = zbus::Proxy::new(&conn, NOTIF, NOTIF_PATH, NOTIF).await?;
        let mut invoked = p.receive_signal("ActionInvoked").await?;
        let mut closed = p.receive_signal("NotificationClosed").await?;
        let mut owner = p.receive_owner_changed().await?;
        loop {
            tokio::select! {
                Some(m) = invoked.next() => {
                    let Ok((id, action)) = m.body().deserialize::<(u32, String)>() else { continue };
                    let Some(key) = shown.lock().unwrap().remove(&id) else { continue };
                    match action.strip_prefix('a').and_then(|i| i.parse::<usize>().ok()) {
                        Some(i) => { let _ = tx.send(Input::Answered(key, i)); }
                        None if action == RESUME => { let _ = tx.send(Input::Resumed(key)); }
                        None => { let _ = tx.send(Input::AskClosed(key)); }
                    }
                    // Resident, so it would stay in the Notification Centre. After the answer: a
                    // bar that does not come back must not lose it.
                    close(&conn, id).await;
                }
                Some(m) = closed.next() => {
                    let Ok((id, _reason)) = m.body().deserialize::<(u32, u32)>() else { continue };
                    if let Some(key) = shown.lock().unwrap().remove(&id) {
                        let _ = tx.send(Input::AskClosed(key));
                    }
                }
                Some(_) = owner.next() => {
                    // The bar went, and its cards with it: the next one gives their numbers to others.
                    let gone: Vec<AskKey> = shown.lock().unwrap().drain().map(|(_, key)| key).collect();
                    for key in gone {
                        let _ = tx.send(Input::AskClosed(key));
                    }
                }
                else => return zbus::Result::Ok(()),
            }
        }
    };
    if let Err(e) = run.await {
        log::warn!("the answers are not heard: {e}");
    }
}

// ---- the socket ----

pub async fn serve(path: std::path::PathBuf, tx: Sender<Input>) {
    if UnixStream::connect(&path).await.is_ok() {
        log::error!("{} answers: another lume-routined runs", path.display());
        let _ = tx.send(Input::Quit);
        return;
    }
    let _ = std::fs::remove_file(&path);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            log::error!("{}: {e}", path.display());
            return;
        }
    };
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let me = unsafe { libc::getuid() };
    let mut next = 0u64;
    loop {
        let Ok((stream, _)) = listener.accept().await else { continue };
        // Only the same user.
        if stream.peer_cred().ok().map(|c| c.uid()) != Some(me) {
            continue;
        }
        next += 1;
        tokio::spawn(connection(stream, next, tx.clone()));
    }
}

async fn connection(stream: UnixStream, conn: u64, tx: Sender<Input>) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let (etx, mut erx) = mpsc::unbounded_channel::<String>();
    let mut watching = false;
    loop {
        let line = tokio::select! {
            l = lines.next_line() => match l { Ok(Some(l)) => l, _ => break },
            Some(ev) = erx.recv(), if watching => {
                if write.write_all(format!("{ev}\n").as_bytes()).await.is_err() { break }
                continue;
            }
        };
        let reply = match serde_json::from_str::<Value>(&line) {
            Err(e) => json!({ "ok": false, "code": "invalid", "error": lume_routines::texts::error("invalid"), "why": e.to_string() }),
            Ok(msg) => match msg.get("cmd").and_then(Value::as_str).unwrap_or_default() {
                "hello" => ok(json!({ "version": lume_routines::routine::V, "catalog": Catalog::get() })),
                "choices" => ok(choices(msg.get("type").and_then(Value::as_str).unwrap_or_default()).await),
                "watch" => {
                    watching = true;
                    let _ = tx.send(Input::Watch(etx.clone()));
                    continue;
                }
                _ => {
                    let (rtx, rrx) = oneshot::channel();
                    if tx.send(Input::Cmd { msg, conn, reply: rtx }).is_err() {
                        break;
                    }
                    rrx.await.unwrap_or_else(|_| json!({ "ok": false, "code": "not_ready", "error": lume_routines::texts::error("not_ready") }))
                }
            },
        };
        if write.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
            break;
        }
    }
    let _ = tx.send(Input::Gone(conn));
}

/// What a parameter of a type can be: the apps (with the known sites) or the displays.
async fn choices(kind: &str) -> Value {
    match kind {
        "app" => {
            let apps = crate::apps::installed();
            let browser = apps.iter().find(|a| crate::apps::is_browser(&a.id)).map_or("web-browser".to_string(), |a| a.icon.clone());
            let mut out = vec![json!({
                "value": { "kind": "site", "title": "YouTube", "name": "YouTube" },
                "name": "YouTube", "icon": browser, "detail": "Website",
            })];
            out.extend(apps.into_iter().map(|a| json!({
                "value": { "kind": "app", "app_id": a.id, "name": a.name },
                "name": a.name, "icon": a.icon, "detail": Value::Null,
            })));
            Value::Array(out)
        }
        "display" => {
            let mut out = vec![json!({ "value": "all", "name": "All Displays", "icon": "video-display", "detail": Value::Null })];
            for o in lume_shell_core::brightness::outputs().await {
                out.push(json!({ "value": o.id, "name": o.name, "icon": "video-display", "detail": o.connector }));
            }
            Value::Array(out)
        }
        _ => json!([]),
    }
}
