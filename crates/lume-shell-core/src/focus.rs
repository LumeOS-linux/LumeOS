//! The windows' most-recently-used order, for the window switcher
//! (WindowSwitcher.qml `mru`): kept from Hyprland's focus events on socket2,
//! not from `focusHistoryID`, which the bar's state only reads again on the
//! events that change what it shows (focus changes are not among them).
//!
//! A focus only counts once it has HELD for a moment: with follow_mouse,
//! sweeping the pointer from A across C to B focuses C on the way, and the
//! "previous window" of a quick Alt+Tab from B would be C, a window never
//! really used. `focused` is the live focus, at once.
//!
//! Zero forks, nothing at rest but the socket read.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

use crate::hypr;

/// How long a focus must hold before it enters the order.
const SETTLE: Duration = Duration::from_millis(250);
/// The order keeps this many windows.
const KEEP: usize = 64;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// The focused window ("0x…"), "" when focus is on nothing.
    pub focused: String,
    /// Addresses ("0x…"), most recently used first.
    pub mru: Vec<String>,
}

impl State {
    /// `address` moved to the front.
    fn note(&mut self, address: &str) {
        if address.is_empty() || self.mru.first().is_some_and(|a| a == address) {
            return;
        }
        self.mru.retain(|a| a != address);
        self.mru.insert(0, address.to_string());
        self.mru.truncate(KEEP);
    }
}

/// Hyprland's address as the requests write it: "0x" first; "" for none.
pub fn norm(address: &str) -> String {
    let a = address.trim();
    if a.is_empty() || a == "0x0" || a == "," {
        return String::new();
    }
    if a.starts_with("0x") { a.to_string() } else { format!("0x{a}") }
}

/// The order Hyprland has now (its focus history), to start from.
async fn seed() -> State {
    let mut state = State::default();
    if let Ok(out) = hypr::request("j/clients").await
        && let Ok(all) = serde_json::from_str::<Vec<serde_json::Value>>(&out)
    {
        let mut clients: Vec<(i64, String)> = all
            .iter()
            .filter_map(|c| {
                let h = c.get("focusHistoryID")?.as_i64()?;
                Some((h, norm(c.get("address")?.as_str()?)))
            })
            .filter(|(h, a)| *h >= 0 && !a.is_empty())
            .collect();
        clients.sort();
        state.mru = clients.into_iter().map(|(_, a)| a).take(KEEP).collect();
    }
    if let Ok(out) = hypr::request("j/activewindow").await
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&out)
    {
        state.focused = v.get("address").and_then(|a| a.as_str()).map(norm).unwrap_or_default();
    }
    state
}

/// The reconnection's wait, doubled up to this while Hyprland is away (a
/// preview outside it must not retry every second for ever).
const RETRY_MAX: Duration = Duration::from_secs(30);

pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        let mut retry = Duration::from_secs(1);
        loop {
            if tx.is_closed() {
                return;
            }
            let mut state = seed().await;
            let focused = state.focused.clone();
            state.note(&focused);
            hypr::publish(&tx, state.clone());
            let Ok(stream) = UnixStream::connect(format!("{}/.socket2.sock", hypr::socket_dir())).await else {
                tokio::select! {
                    () = tokio::time::sleep(retry) => {}
                    () = tx.closed() => return,
                }
                retry = (retry * 2).min(RETRY_MAX);
                continue;
            };
            retry = Duration::from_secs(1);
            let mut lines = BufReader::new(stream).lines();
            // The focus waiting to count (it must hold for SETTLE).
            let settle = tokio::time::sleep(Duration::from_secs(3600));
            tokio::pin!(settle);
            let mut waiting = false;
            loop {
                tokio::select! {
                    () = tx.closed() => return,
                    line = lines.next_line() => {
                        let Ok(Some(line)) = line else { break };
                        let (name, data) = line.split_once(">>").unwrap_or((&line, ""));
                        match name {
                            "activewindowv2" => {
                                state.focused = norm(data);
                                if !state.focused.is_empty() {
                                    settle.as_mut().reset(tokio::time::Instant::now() + SETTLE);
                                    waiting = true;
                                }
                                hypr::publish(&tx, state.clone());
                            }
                            "closewindow" => {
                                let gone = norm(data);
                                state.mru.retain(|a| *a != gone);
                                hypr::publish(&tx, state.clone());
                            }
                            _ => {}
                        }
                    }
                    () = &mut settle, if waiting => {
                        waiting = false;
                        let focused = state.focused.clone();
                        state.note(&focused);
                        hypr::publish(&tx, state.clone());
                    }
                }
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
                () = tx.closed() => return,
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_moves_to_front_once() {
        let mut s = State { focused: String::new(), mru: vec!["0x1".into(), "0x2".into(), "0x3".into()] };
        s.note("0x3");
        assert_eq!(s.mru, ["0x3", "0x1", "0x2"]);
        s.note("0x3");
        assert_eq!(s.mru, ["0x3", "0x1", "0x2"]);
        s.note("");
        assert_eq!(s.mru.len(), 3);
    }

    #[test]
    fn norm_adds_the_prefix() {
        assert_eq!(norm("55d0c1b2a3b0"), "0x55d0c1b2a3b0");
        assert_eq!(norm("0x55"), "0x55");
        assert_eq!(norm(","), "");
        assert_eq!(norm(""), "");
    }
}
