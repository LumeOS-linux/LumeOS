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
pub(crate) const READER_IS_ON: &str = "The screen reader is on and needs accessibility, so it stays on.";
pub(crate) const NOT_BACK: &str = "Accessibility could not be turned off. It is still on.";

/// No answer of the bus or of the settings is waited for longer.
const WITHIN: Duration = Duration::from_secs(2);

/// What accessibility is like. `None`: the settings of the desktop do not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct State {
    /// `IsEnabled` of the running session.
    pub enabled: bool,
    /// `toolkit-accessibility`, which stays on the disk.
    pub setting: Option<bool>,
}

impl State {
    /// Whoever turned it on may need it: only what was all off is the Dive's to turn off again.
    fn is_off(self) -> bool {
        !self.enabled && self.setting != Some(true)
    }

    async fn now() -> Result<Self, String> {
        #[cfg(test)]
        if let Some(fake) = tests::NOW.get() {
            return Ok(fake);
        }
        // The apps that open with the session wait for nobody: both at once.
        let (enabled, setting) = tokio::join!(
            tokio::time::timeout(WITHIN, SceneClient::session_accessibility()),
            setting("org.gnome.desktop.interface", "toolkit-accessibility"),
        );
        Ok(Self { enabled: enabled.map_err(|_| "the session bus does not answer")??, setting })
    }
}

/// Whether the screen reader is on: then somebody needs it.
async fn reader() -> bool {
    #[cfg(test)]
    if tests::READER.get() {
        return true;
    }
    setting("org.gnome.desktop.a11y.applications", "screen-reader-enabled").await == Some(true)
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

/// A note that cannot be read stays where it is: what is on now may be the Dive's own.
fn is_noted(note: &Path) -> bool {
    note.try_exists().unwrap_or(true)
}

/// For an app to say where its buttons are. What it was like is on the disk before anything changes, if the disk takes it, and
/// a note that is there stays: after a crash, what is on now is the Dive's own.
pub(crate) async fn light_up(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    let (gate, note) = { let st = shared.lock().await; (Arc::clone(&st.a11y_gate), st.a11y_note()) };
    let _turn = gate.lock().await;
    // A bus that does not say what it was like is not likely to take the change; if it does, the Dive works.
    let mut noted = Ok(());
    if !is_noted(&note) && let Ok(was) = State::now().await && was.is_off() {
        noted = write_down(&note, was);
        trace::emit("a11y.noted", json!({ "setting": was.setting, "error": noted.as_ref().err().map(ToString::to_string) }));
    }
    // The user read what it means and clicked: without a note it is turned on too, and they are told what is lost.
    set(true).await?;
    say(shared, noted.is_err().then_some(Accessibility::NoWayBack)).await;
    Ok(())
}

async fn say(shared: &Arc<Mutex<SharedState>>, what: Option<Accessibility>) {
    let mut st = shared.lock().await;
    if st.status.accessibility != what {
        st.status.accessibility = what;
        st.broadcast_status();
    }
}

/// With the Dive off: whether to ask the user if it goes off as well.
pub(crate) async fn offer(shared: &Arc<Mutex<SharedState>>) {
    let (gate, note) = { let st = shared.lock().await; (Arc::clone(&st.a11y_gate), st.a11y_note()) };
    let _turn = gate.lock().await;
    let ours = is_noted(&note) && State::now().await.is_ok_and(|now| !now.is_off()) && !reader().await;
    let mut st = shared.lock().await;
    if st.config.enabled || st.held.is_some() {
        return;
    }
    let what = ours.then_some(Accessibility::StillOn);
    if st.status.accessibility != what {
        st.status.accessibility = what;
        st.broadcast_status();
    }
}

/// The user said yes to that.
pub(crate) async fn give_back(shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    let (gate, note) = { let st = shared.lock().await; (Arc::clone(&st.a11y_gate), st.a11y_note()) };
    // Whoever turns the Dive on meanwhile waits here, and then turns it on again.
    let _turn = gate.lock().await;
    let on = { let st = shared.lock().await; st.config.enabled || st.held.is_some() };
    if on {
        return DaemonReply::err(DIVE_IS_ON);
    }
    if is_noted(&note) {
        if reader().await {
            say(shared, None).await;
            return DaemonReply::err(READER_IS_ON);
        }
        match State::now().await {
            Ok(now) if now.is_off() => {}
            _ => {
                let done = set(false).await;
                if State::now().await.is_ok_and(|now| now.setting == Some(true)) {
                    unset().await;
                }
                let off = done.is_ok() && State::now().await.is_ok_and(State::is_off);
                trace::emit("a11y.given_back", json!({ "off": off, "error": done.err() }));
                if !off {
                    return DaemonReply::err(NOT_BACK);
                }
            }
        }
        // One that stays is no harm: with all of it off nothing is offered.
        if let Err(err) = fs::remove_file(&note) {
            log::warn!("lume-dived: cannot remove {}: {err}", note.display());
        }
    }
    say(shared, None).await;
    DaemonReply::ok_status(shared.lock().await.status.clone())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::State;

    thread_local! {
        /// The accessibility of the session of a test. `None`: nobody answers.
        pub(crate) static NOW: std::cell::Cell<Option<State>> = const { std::cell::Cell::new(None) };
        pub(crate) static READER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Turning it off is not obeyed.
        pub(crate) static STUCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
}
