// SPDX-License-Identifier: GPL-3.0-or-later
//! What `lume-comp` says, for a daemon that may be busy for a while. A window that is dragged sends a state at
//! each frame, and only the last of them matters; a stop, a lease or a lost connection matter each, in their order.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

use crate::lume_comp::DiveStreamEvent;
use crate::protocol::WmState;

/// More than this waits only if something is wrong with the daemon or with `lume-comp`.
const MOST: usize = 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    Event(DiveStreamEvent),
    /// States were dropped: a window may have come or gone in them. Never a stop.
    Missed,
}

#[derive(Default)]
struct Waiting {
    events: VecDeque<DiveStreamEvent>,
    missed: bool,
    over: bool,
}

#[derive(Default)]
struct Feed {
    waiting: Mutex<Waiting>,
    more: Notify,
    /// The other side is gone.
    left: Notify,
}

impl Feed {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end(&self) {
        self.waiting().over = true;
        self.more.notify_one();
        self.left.notify_one();
    }
}

pub struct DiveTeller(Arc<Feed>);
pub struct DiveHearer(Arc<Feed>);

pub fn dive_feed() -> (DiveTeller, DiveHearer) {
    let feed = Arc::new(Feed::default());
    (DiveTeller(Arc::clone(&feed)), DiveHearer(feed))
}

/// Whether the same windows are open. One that came up between two states and is gone makes a picture old, so
/// a state goes only for one that has them all, and no more. The one in front is the same too: a user who went to
/// another window and came back left the request all the same.
fn same_windows(a: &WmState, b: &WmState) -> bool {
    a.focused_window == b.focused_window && a.windows.len() == b.windows.len() && a.windows.iter().all(|w| b.windows.iter().any(|other| other.id == w.id))
}

impl DiveTeller {
    pub fn tell(&self, event: DiveStreamEvent) {
        let mut waiting = self.0.waiting();
        // Only the one right before: a state never goes past a stop.
        if let (DiveStreamEvent::State(new), Some(DiveStreamEvent::State(last))) = (&event, waiting.events.back_mut())
            && same_windows(new, last)
        {
            last.clone_from(new);
            return;
        }
        if waiting.events.len() >= MOST
            && let Some(at) = waiting.events.iter().position(|event| matches!(event, DiveStreamEvent::State(_)))
        {
            waiting.events.remove(at);
            waiting.missed = true;
        }
        waiting.events.push_back(event);
        drop(waiting);
        self.0.more.notify_one();
    }

    pub fn is_over(&self) -> bool {
        self.0.waiting().over
    }

    /// Returns once nobody listens any more.
    pub async fn over(&self) {
        while !self.is_over() {
            self.0.left.notified().await;
        }
    }
}

impl DiveHearer {
    /// The next one, `None` when no other comes.
    pub async fn hear(&mut self) -> Option<Heard> {
        loop {
            {
                let mut waiting = self.0.waiting();
                if let Some(event) = waiting.events.pop_front() {
                    return Some(Heard::Event(event));
                }
                // After what was left to hear: the reason for a stop may be in it.
                if std::mem::take(&mut waiting.missed) {
                    return Some(Heard::Missed);
                }
                if waiting.over {
                    return None;
                }
            }
            self.0.more.notified().await;
        }
    }
}

impl Drop for DiveTeller {
    fn drop(&mut self) {
        self.0.end();
    }
}

impl Drop for DiveHearer {
    fn drop(&mut self) {
        self.0.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{DiveAbortReason, WmWindow};

    fn state(ids: &[&str], x: i32) -> DiveStreamEvent {
        let windows = ids.iter().map(|id| WmWindow { id: (*id).into(), x, ..WmWindow::default() }).collect();
        DiveStreamEvent::State(WmState { windows, ..WmState::default() })
    }

    fn stop(lease_id: u64) -> DiveStreamEvent {
        DiveStreamEvent::Aborted { lease_id, reason: DiveAbortReason::DoubleEscape, turn: None }
    }

    async fn all(teller: DiveTeller, mut hearer: DiveHearer) -> Vec<Heard> {
        drop(teller);
        let mut out = Vec::new();
        while let Some(heard) = hearer.hear().await {
            out.push(heard);
        }
        out
    }

    #[tokio::test]
    async fn a_long_drag_is_its_last_state() {
        let (teller, hearer) = dive_feed();
        for x in 0..100_000 {
            teller.tell(state(&["1", "2"], x));
        }
        assert_eq!(all(teller, hearer).await, [Heard::Event(state(&["1", "2"], 99_999))]);
    }

    #[tokio::test]
    async fn no_state_goes_past_a_stop() {
        let (teller, hearer) = dive_feed();
        for event in [state(&["1"], 1), state(&["1"], 2), stop(7), state(&["1"], 3), state(&["1"], 4), DiveStreamEvent::Disconnected, state(&["1"], 5)] {
            teller.tell(event);
        }
        let expected = [state(&["1"], 2), stop(7), state(&["1"], 4), DiveStreamEvent::Disconnected, state(&["1"], 5)];
        assert_eq!(all(teller, hearer).await, expected.map(Heard::Event));
    }

    #[tokio::test]
    async fn a_window_that_was_in_front_for_a_moment_is_heard_of() {
        let front = |id: &str, x| match state(&["1", "2"], x) {
            DiveStreamEvent::State(wm) => DiveStreamEvent::State(WmState { focused_window: Some(id.into()), ..wm }),
            event => event,
        };
        let (teller, hearer) = dive_feed();
        for event in [front("1", 1), front("1", 2), front("2", 2), front("2", 3), front("1", 3)] {
            teller.tell(event);
        }
        assert_eq!(all(teller, hearer).await, [front("1", 2), front("2", 3), front("1", 3)].map(Heard::Event));
    }

    #[tokio::test]
    async fn a_window_that_came_and_went_is_heard_of() {
        let (teller, hearer) = dive_feed();
        let told = [state(&["1"], 0), state(&["1", "2"], 0), state(&["1"], 0), state(&["3"], 0)];
        told.iter().for_each(|event| teller.tell(event.clone()));
        assert_eq!(all(teller, hearer).await, told.map(Heard::Event));
    }

    #[tokio::test]
    async fn what_does_not_fit_is_said_and_is_never_a_stop() {
        let (teller, hearer) = dive_feed();
        teller.tell(stop(1));
        for at in 0..2 * MOST {
            teller.tell(state(&[if at % 2 == 0 { "1" } else { "2" }], 0));
            if at % 100 == 0 {
                teller.tell(stop(at as u64));
            }
        }
        let heard = all(teller, hearer).await;
        let stops = heard.iter().filter(|h| matches!(h, Heard::Event(DiveStreamEvent::Aborted { .. }))).count();
        assert_eq!((stops, heard.last()), (1 + 2 * MOST / 100 + 1, Some(&Heard::Missed)));
        assert!(heard.len() <= MOST + 1, "{}", heard.len());
        assert_eq!(heard[0], Heard::Event(stop(1)));
    }

    #[tokio::test]
    async fn each_side_knows_when_the_other_one_is_gone() {
        let (teller, hearer) = dive_feed();
        let waits = tokio::spawn(async move { teller.over().await });
        tokio::task::yield_now().await;
        drop(hearer);
        tokio::time::timeout(std::time::Duration::from_secs(5), waits).await.expect("it knows").unwrap();
        let (teller, mut hearer) = dive_feed();
        let waits = tokio::spawn(async move { hearer.hear().await });
        tokio::task::yield_now().await;
        drop(teller);
        assert_eq!(tokio::time::timeout(std::time::Duration::from_secs(5), waits).await.expect("it knows").unwrap(), None);
    }
}
