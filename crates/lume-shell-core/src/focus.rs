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

/// Normalizes a window address: preserves `lume-comp` IDs (like `"win-2"`) as-is,
/// adds `"0x"` to bare Hyprland hexadecimal addresses, and returns `""` for none.
pub fn norm(address: &str) -> String {
    let a = address.trim();
    if a.is_empty() || a == "0x0" || a == "," {
        return String::new();
    }
    if let Some(stripped) = a.strip_prefix("0x") {
        if stripped.starts_with("win-") {
            return stripped.to_string();
        }
        return a.to_string();
    }
    if a.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("0x{a}")
    } else {
        a.to_string()
    }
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
    if hypr::is_lume_comp() {
        let (tx, rx) = watch::channel(State::default());
        let mut wm_rx = lume_wm::lume_comp::subscribe();
        tokio::spawn(async move {
            let mut state = State::default();
            let settle = tokio::time::sleep(Duration::from_secs(3600));
            tokio::pin!(settle);
            let mut waiting = false;

            let apply_wm = |wm: &lume_wm::WmState, state: &mut State, settle: &mut std::pin::Pin<&mut tokio::time::Sleep>, waiting: &mut bool| {
                // Prune closed windows from MRU.
                state.mru.retain(|id| wm.windows.iter().any(|w| w.id == *id));
                let next_focused = wm
                    .focused_window
                    .as_deref()
                    .or_else(|| wm.windows.iter().find(|w| w.focused).map(|w| w.id.as_str()))
                    .map(norm)
                    .unwrap_or_default();
                if next_focused != state.focused {
                    state.focused = next_focused;
                    if !state.focused.is_empty() {
                        settle.as_mut().reset(tokio::time::Instant::now() + SETTLE);
                        *waiting = true;
                    } else {
                        *waiting = false;
                    }
                }
                // Seed MRU with any newly opened windows at the tail so Alt+Tab sees them immediately.
                for w in &wm.windows {
                    let id = norm(&w.id);
                    if !id.is_empty() && !state.mru.contains(&id) {
                        state.mru.push(id);
                    }
                }
                state.mru.truncate(KEEP);
                if state.mru.is_empty() && !state.focused.is_empty() {
                    let f = state.focused.clone();
                    state.note(&f);
                }
            };

            {
                let initial = wm_rx.borrow().clone();
                if !initial.compositor.is_empty() || !initial.windows.is_empty() {
                    apply_wm(&initial, &mut state, &mut settle, &mut waiting);
                    let f = state.focused.clone();
                    state.note(&f);
                    hypr::publish(&tx, state.clone());
                }
            }

            loop {
                tokio::select! {
                    () = tx.closed() => return,
                    res = wm_rx.changed() => {
                        if res.is_err() {
                            return;
                        }
                        let wm = wm_rx.borrow_and_update().clone();
                        apply_wm(&wm, &mut state, &mut settle, &mut waiting);
                        hypr::publish(&tx, state.clone());
                    }
                    () = &mut settle, if waiting => {
                        waiting = false;
                        let focused = state.focused.clone();
                        state.note(&focused);
                        hypr::publish(&tx, state.clone());
                    }
                }
            }
        });
        return rx;
    }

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
        assert_eq!(norm("win-2"), "win-2");
        assert_eq!(norm("0xwin-2"), "win-2");
        assert_eq!(norm(","), "");
        assert_eq!(norm(""), "");
    }
}
