// SPDX-License-Identifier: GPL-3.0-or-later
//! Accessibility of the session, which the Dive turns on and which stays on without it.
//!
//! No app says where its buttons are without it. `at-spi-bus-launcher` writes it into the settings of the desktop as
//! well (`toolkit-accessibility`), so neither the end of the Dive nor a logout takes it back. What it was like before is
//! written down before anything changes, in a file of its own: `dive.json` is written by others too. It is only
//! ever given back when the user asks for that.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use lume_dive_core::protocol::{Accessibility, DaemonReply};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::scene::SceneClient;
use crate::trace;

pub(crate) const DIVE_IS_ON: &str = "Dive needs accessibility while it is on. Turn Dive off first.";

/// No answer of the bus or of the settings is waited for longer.
const WITHIN: Duration = Duration::from_secs(2);
/// The user waits for the whole of it, with the button gone.
const BACK_WITHIN: Duration = Duration::from_secs(4);

/// What accessibility is like. `None`: the settings of the desktop do not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct State {
    /// `IsEnabled` of the running session.
    pub enabled: bool,
    /// `toolkit-accessibility`, which stays on the disk.
    pub setting: Option<bool>,
}

impl State {
    /// Whoever turned it on may need it: only what was all off is the Dive's to turn off again. Settings that do not
    /// answer are not off.
    fn is_off(self) -> bool {
        !self.enabled && self.setting == Some(false)
    }

    /// Neither on nor off: the session has it off, as each one that begins, and the settings do not say.
    fn is_unknown(self) -> bool {
        !self.enabled && self.setting.is_none()
    }

    async fn now() -> Result<Self, String> {
        #[cfg(test)]
        {
            tests::READS.set(tests::READS.get() + 1);
            if tests::HANGS.get() {
                std::future::pending::<()>().await;
            }
            if let Some(fake) = tests::NOW.get() {
                return Ok(fake);
            }
        }
        // The apps that open with the session wait for nobody: both at once.
        let (enabled, setting) = tokio::join!(
            tokio::time::timeout(WITHIN, SceneClient::session_accessibility()),
            setting("org.gnome.desktop.interface", "toolkit-accessibility"),
        );
        Ok(Self { enabled: enabled.map_err(|_| "the session bus does not answer")??, setting })
    }
}

/// Whether the screen reader is on: then somebody needs it. `None`: nobody knows, and it counts as if it were.
async fn reader() -> Option<bool> {
    #[cfg(test)]
    if tests::NOW.get().is_some() {
        return tests::READER.get();
    }
    setting("org.gnome.desktop.a11y.applications", "screen-reader-enabled").await
}

async fn setting(schema: &str, key: &str) -> Option<bool> {
    crate::session::reach("settings of the desktop").ok()?;
    let ask = tokio::process::Command::new("gsettings").args(["get", schema, key]).stdin(Stdio::null()).kill_on_drop(true).output();
    match tokio::time::timeout(WITHIN, ask).await.ok()?.ok()?.stdout.trim_ascii() {
        b"true" => Some(true),
        b"false" => Some(false),
        _ => None,
    }
}

/// Takes back the setting alone. A session that comes up with `IsEnabled` off keeps it (F89), and turning off what is
/// off already writes nothing.
async fn unset() {
    #[cfg(test)]
    if let Some(fake) = tests::NOW.get() {
        return tests::NOW.set(Some(State { setting: fake.setting.map(|_| false), ..fake }));
    }
    if crate::session::reach("settings of the desktop").is_err() {
        return;
    }
    let args = ["set", "org.gnome.desktop.interface", "toolkit-accessibility", "false"];
    let ask = tokio::process::Command::new("gsettings").args(args).stdin(Stdio::null()).stdout(Stdio::null()).kill_on_drop(true).status();
    let _ = tokio::time::timeout(WITHIN, ask).await;
}

/// Turns it on or off, in the session and, by way of it, in the settings.
async fn set(on: bool) -> Result<(), String> {
    tokio::time::timeout(WITHIN, SceneClient::set_session_accessibility(on)).await.map_err(|_| "the session bus does not answer")??;
    #[cfg(test)]
    if let Some(fake) = tests::NOW.get().filter(|fake| fake.enabled != on && (on || !tests::STUCK.get())) {
        tests::NOW.set(Some(State { enabled: on, setting: fake.setting.map(|_| on), ..fake }));
    }
    Ok(())
}

/// Where it stands what it was like, beside the settings of the Dive.
pub(crate) fn note_beside(settings: &Path) -> PathBuf {
    settings.with_file_name("dive-accessibility.json")
}

fn write_down(note: &Path, was: State) -> io::Result<()> {
    let tmp = note.with_extension("json.tmp");
    if let Some(dir) = note.parent() {
        fs::create_dir_all(dir)?;
    }
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(&was)?)?;
    file.sync_all()?;
    fs::rename(&tmp, note)?;
    // or a power cut takes the name of the file with it
    note.parent().map_or(Ok(()), |dir| fs::File::open(dir)?.sync_all())
}

/// What stands in the note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Noted {
    Nothing,
    /// It was all off: what is on is the Dive's own.
    Ours,
    /// It was on already. Nothing is ever offered for it.
    Theirs,
    /// It is there, or may be, and says nothing: whose it is nobody knows.
    Unreadable,
}

fn noted(note: &Path) -> Noted {
    match fs::read(note) {
        Ok(text) => match serde_json::from_slice::<State>(&text) {
            Ok(was) if was.is_off() => Noted::Ours,
            Ok(was) if !was.is_unknown() => Noted::Theirs,
            _ => Noted::Unreadable,
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => Noted::Nothing,
        Err(_) => Noted::Unreadable,
    }
}

/// For an app to say where its buttons are. What it was like is on the disk before anything changes, if the disk takes
/// it, and a note that is there stays: after a crash, what is on now is the Dive's own.
///
/// `clicked`: the user turned the Dive on just now. Otherwise the session begins, and an app that opens with it asks once
/// only whether to describe itself: it is turned on with nothing read before, however long the settings take to answer.
pub(crate) async fn light_up(shared: &Arc<Mutex<SharedState>>, clicked: bool) -> Result<(), String> {
    let (gate, note) = { let st = shared.lock().await; (Arc::clone(&st.a11y_gate), st.a11y_note()) };
    let _turn = gate.lock().await;
    let was = noted(&note);
    let mut way_back = matches!(was, Noted::Ours | Noted::Theirs);
    // Whoever turned all of it off since the note began anew.
    if clicked
        && let Ok(now) = State::now().await
        && !now.is_unknown()
        && (now.is_off() || !way_back)
    {
        let written = write(&note, now);
        way_back = if now.is_off() { written } else { was != Noted::Unreadable };
    }
    // The user read what it means and clicked: without a note it is turned on too, and they are told what is lost.
    set(true).await?;
    if !clicked && !way_back {
        // What it was like nobody can tell any more, so it is not the Dive's to take away. Told once, not at each login.
        write(&note, State { enabled: true, setting: None });
    }
    say(shared, (!way_back).then_some(Accessibility::NoWayBack)).await;
    Ok(())
}

/// Whether it stands on the disk.
fn write(note: &Path, was: State) -> bool {
    let written = write_down(note, was);
    trace::emit("a11y.noted", json!({ "enabled": was.enabled, "setting": was.setting, "error": written.as_ref().err().map(ToString::to_string) }));
    written.is_ok()
}

async fn say(shared: &Arc<Mutex<SharedState>>, what: Option<Accessibility>) {
    let mut st = shared.lock().await;
    if st.status.accessibility != what {
        st.status.accessibility = what;
        st.broadcast_status();
    }
}

/// Removes the note. One that stays goes the next time that all is seen to be off.
fn forget(note: &Path) {
    if let Err(err) = fs::remove_file(note) {
        log::warn!("lume-dived: cannot remove {}: {err}", note.display());
    }
}

/// With the Dive off: whether to ask the user if it goes off as well.
pub(crate) async fn offer(shared: &Arc<Mutex<SharedState>>) {
    let (gate, note) = {
        let st = shared.lock().await;
        // A Dive that is on turns it on at this moment, and that waits for nobody.
        if st.config.enabled {
            return;
        }
        (Arc::clone(&st.a11y_gate), st.a11y_note())
    };
    let _turn = gate.lock().await;
    let was = noted(&note);
    let mut what = None;
    if matches!(was, Noted::Ours | Noted::Theirs)
        && let Ok(now) = State::now().await
    {
        if now.is_off() {
            // Somebody turned it off by hand. Who turns it on from here on is not the Dive.
            forget(&note);
        } else if was == Noted::Ours && !now.is_unknown() {
            what = match reader().await {
                Some(false) => Some(if now.enabled { Accessibility::StillOn } else { Accessibility::SettingOn }),
                Some(true) => None,
                None => Some(Accessibility::ReaderUnknown),
            };
        }
    }
    let mut st = shared.lock().await;
    if !st.config.enabled && st.status.accessibility != what {
        st.status.accessibility = what;
        st.broadcast_status();
    }
}

/// The user said yes to that. The window does not wait for the answer: it reads in the status how it ended.
pub(crate) async fn give_back(shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    if shared.lock().await.config.enabled {
        return DaemonReply::err(DIVE_IS_ON);
    }
    say(shared, Some(Accessibility::GoingOff)).await;
    let ended = tokio::time::timeout(BACK_WITHIN, take_back(shared)).await.unwrap_or(Some(Accessibility::NotOff));
    let mut st = shared.lock().await;
    if st.config.enabled {
        // The user turned the Dive on meanwhile, and that one says how it stands.
        if st.status.accessibility == Some(Accessibility::GoingOff) {
            st.status.accessibility = None;
            st.broadcast_status();
        }
        return DaemonReply::err(DIVE_IS_ON);
    }
    st.status.accessibility = ended;
    st.broadcast_status();
    ended.map_or_else(|| DaemonReply::ok_status(st.status.clone()), |why| DaemonReply::err(format!("accessibility stays as it is: {why:?}")))
}

/// `None`: it is off, seen to be so.
async fn take_back(shared: &Arc<Mutex<SharedState>>) -> Option<Accessibility> {
    let (gate, note) = { let st = shared.lock().await; (Arc::clone(&st.a11y_gate), st.a11y_note()) };
    // Whoever turns the Dive on meanwhile waits here, and then turns it on again.
    let _turn = gate.lock().await;
    if shared.lock().await.config.enabled || noted(&note) != Noted::Ours {
        return None;
    }
    match reader().await {
        Some(false) => {}
        Some(true) => return Some(Accessibility::ReaderOn),
        None => return Some(Accessibility::ReaderUnknown),
    }
    if !State::now().await.is_ok_and(State::is_off) {
        let done = set(false).await;
        if State::now().await.is_ok_and(|now| now.setting == Some(true)) {
            unset().await;
        }
        let off = done.is_ok() && State::now().await.is_ok_and(State::is_off);
        trace::emit("a11y.given_back", json!({ "off": off, "error": done.err() }));
        if !off {
            return Some(Accessibility::NotOff);
        }
    }
    forget(&note);
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::State;

    thread_local! {
        /// The accessibility of the session of a test. `None`: nobody answers.
        pub(crate) static NOW: std::cell::Cell<Option<State>> = const { std::cell::Cell::new(None) };
        /// `None`: the settings do not say.
        pub(crate) static READER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(Some(false)) };
        /// Turning it off is not obeyed.
        pub(crate) static STUCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// How often it was read, and whether that never ends.
        pub(crate) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(crate) static HANGS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
}
