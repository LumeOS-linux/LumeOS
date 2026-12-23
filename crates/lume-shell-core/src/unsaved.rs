// SPDX-License-Identifier: GPL-3.0-or-later
//! Who would lose something if the session ended now. Such a program keeps a delay lock of logind
//! on the shutdown, whose reason starts with [`UNSAVED`] and goes on with what the user is told.
//! logind keeps the name and the reason, so a program that hangs is read as well, and it forgets
//! them with the program. lume-comp reads the same for Super+Shift+E (`lume/leaving.rs`).

use std::time::Duration;

use tokio::sync::OnceCell;

/// How the reason of such a lock starts: others are there all the time (a browser's).
const UNSAVED: &str = "Unsaved: ";
/// Nobody waits longer for logind to leave.
const ANSWER_MAX: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsaved {
    /// "Text Editor".
    pub app: String,
    /// "“notes.txt” couldn’t be saved."
    pub what: String,
}

/// A lock, as `ListInhibitors` has it: what, who, why, mode, uid, pid.
type Inhibitor = (String, String, String, String, u32, u32);

/// In one line, and read in its own order: a file's name may have a line break, which would push the
/// rest off the card, or a mark that turns the text around.
fn line(s: &str) -> String {
    let turns = |c| matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let s: String = s.chars().filter(|&c| !turns(c)).collect();
    s.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn of_user(inhibitors: Vec<Inhibitor>, uid: u32) -> Vec<Unsaved> {
    inhibitors
        .into_iter()
        .filter(|(what, _, _, mode, of, _)| *of == uid && mode == "delay" && what.split(':').any(|w| w == "shutdown"))
        .filter_map(|(_, app, why, ..)| Some(Unsaved { app: line(&app), what: line(why.strip_prefix(UNSAVED)?) }))
        .collect()
}

async fn ask() -> zbus::Result<Vec<Inhibitor>> {
    static SYSTEM: OnceCell<zbus::Connection> = OnceCell::const_new();
    let conn = SYSTEM.get_or_try_init(zbus::Connection::system).await?;
    let path = "/org/freedesktop/login1";
    let iface = Some("org.freedesktop.login1.Manager");
    conn.call_method(Some("org.freedesktop.login1"), path, iface, "ListInhibitors", &()).await?.body().deserialize()
}

/// The error says why logind could not be read, for the log: nobody is kept in the session by it.
pub async fn list() -> Result<Vec<Unsaved>, String> {
    match tokio::time::timeout(ANSWER_MAX, ask()).await {
        // SAFETY: getuid(2) cannot fail.
        Ok(Ok(all)) => Ok(of_user(all, unsafe { libc::getuid() })),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err(format!("no answer in {ANSWER_MAX:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_this_user_would_lose_counts() {
        let lock = |what: &str, why: &str, mode: &str, uid| {
            (what.to_string(), "Text Editor".to_string(), why.to_string(), mode.to_string(), uid, 7)
        };
        let why = "Unsaved: “notes.txt” couldn’t be saved.";
        let told = Unsaved { app: "Text Editor".into(), what: "“notes.txt” couldn’t be saved.".into() };
        assert_eq!(of_user(vec![lock("shutdown", why, "delay", 1000)], 1000), [told.clone()]);
        assert_eq!(of_user(vec![lock("shutdown:sleep", why, "delay", 1000)], 1000), [told]);
        let broken = lock("shutdown", "Unsaved: “a\n\tb\u{2028}\u{7}.\u{202E}txt” couldn’t be saved.\n", "delay", 1000);
        assert_eq!(of_user(vec![broken], 1000)[0].what, "“a b .txt” couldn’t be saved.");
        let others = vec![
            lock("shutdown", "Saving browser state", "delay", 1000),
            lock("sleep", why, "delay", 1000),
            lock("shutdown", why, "block", 1000),
            lock("shutdown", why, "delay", 1001),
        ];
        assert_eq!(of_user(others, 1000), []);
    }
}
