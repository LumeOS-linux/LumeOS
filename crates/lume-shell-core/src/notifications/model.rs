//! The history and the toasts as plain data: no D-Bus, no clock, no files.
//! The server feeds it (arrivals, closes, the frontends' commands) and runs
//! the [`Effect`]s it returns. The port of the list/popup half of the QML
//! `Notifications.qml`, with the traps it paid for:
//!
//! - a replace (Notify with a live `replaces_id`) updates IN PLACE; it moves
//!   to the top and toasts again only with a text not among the last two
//!   for that id (Chromium reuses one id per chat; some helpdesk apps re-send every
//!   minute flipping between two bodies);
//! - the history never loses an entry on its own: what the app closes, and
//!   the text a replace pushes out, stay as FROZEN copies (negative ids);
//! - the 50-entry cap runs on EVERY path that grows the list, and only a
//!   live notification is closed on the server when it falls off;
//! - one toast pill per app, at most 3: a 4th evicts the least recently
//!   active one that nobody is reading (held).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::in_use::{self, InUse, Kind, Now, Own};
use super::{Command, Id, Notification, Popup, State, Urgency, activate};

pub const HISTORY_CAP: usize = 50;
pub const MAX_POPUPS: usize = 3;
pub const POPUP_MEMBERS: usize = 20;

/// NotificationClosed reasons (the spec's).
pub const EXPIRED: u32 = 1;
pub const DISMISSED: u32 = 2;
pub const CLOSED: u32 = 3;

/// What the server must do after a change.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Emit NotificationClosed(id, reason); the id is no longer live.
    Closed { id: u32, reason: u32 },
    /// Emit ActionInvoked(id, action).
    ActionInvoked { id: u32, action: String },
    /// Emit NotificationReplied(id, text).
    NotificationReplied { id: u32, text: String },
    /// Focus and raise the app's window a beat later (the app switches its
    /// tab first), or launch the app.
    Focus(activate::Target),
    /// A screenshot result was clicked: open this image.
    ShotOpen(String),
    /// The button of one of the shell's own was pressed.
    Own(Own),
}

#[derive(Debug, Clone)]
struct PopupSlot {
    key: String,
    screen: String,
    members: Vec<Id>,
    count: u32,
    touched: i64,
}

#[derive(Debug, Default)]
pub struct Model {
    /// Every notification something refers to (history, toasts, live).
    store: HashMap<Id, Arc<Notification>>,
    /// Live on the server: id → the last two texts (newest first).
    live: BTreeMap<u32, Vec<String>>,
    next_id: u32,
    frozen_seq: Id,
    list: Vec<Id>,
    popups: Vec<PopupSlot>,
    holds: BTreeMap<String, BTreeSet<String>>,
    dnd: bool,
    shot_toasts_held: bool,
    owner: bool,
}

impl Model {
    pub fn new() -> Model {
        Model::default()
    }

    pub fn set_owner(&mut self, owner: bool) {
        self.owner = owner;
    }

    pub fn dnd(&self) -> bool {
        self.dnd
    }

    pub fn is_live(&self, id: u32) -> bool {
        self.live.contains_key(&id)
    }

    pub fn get(&self, id: Id) -> Option<&Arc<Notification>> {
        self.store.get(&id)
    }

    /// What is in use now, all of it: each has one entry, on top of the list,
    /// where the rest comes and goes under it.
    pub fn set_in_use(&mut self, used: &[InUse], now: i64, muted: &[String], screen: &str) -> Vec<Effect> {
        let mut fx = Vec::new();
        let over: Vec<Id> = self.list.iter().copied().filter(|id| self.kind_of(*id).is_some_and(|k| !used.iter().any(|u| u.kind == k))).collect();
        for id in over {
            self.take(id, &mut fx);
        }
        // On again, where it was paused: what said so has nothing to say.
        let on = |id: &String| used.iter().any(|u| u.kind == Kind::Universal && u.devices.iter().any(|x| x.id == *id));
        let said = |id: &Id| match self.store.get(id).and_then(|n| n.own.as_ref()) {
            Some(Own::Paused(d)) => on(&d.id),
            Some(Own::TurnedOff(ids)) => ids.iter().any(on),
            _ => false,
        };
        for id in self.list.iter().copied().filter(said).collect::<Vec<_>>() {
            self.take(id, &mut fx);
        }
        for u in used {
            let mut n = u.notification();
            if let Some(id) = self.list.iter().copied().find(|id| self.kind_of(*id) == Some(u.kind)) {
                n.id = id;
                n.received_at = self.store[&id].received_at;
                // Over the work only to say that its button did nothing.
                let told = u.now == Now::Stuck && n.summary != self.store[&id].summary && self.toasts(&n, muted);
                self.store.insert(id, Arc::new(n));
                if told {
                    self.push_popup(id, screen, now, &mut fx);
                }
                continue;
            }
            if u.kind == Kind::Universal {
                // On again: what said how to turn it on has nothing to say.
                let said = |id: &Id| matches!(self.store.get(id).and_then(|n| n.own.as_ref()), Some(Own::TurnedOff(_)));
                for id in self.list.iter().copied().filter(said).collect::<Vec<_>>() {
                    self.take(id, &mut fx);
                }
            }
            let id = self.alloc() as Id;
            n.id = id;
            n.received_at = now;
            self.live.insert(id as u32, vec![n.text_key()]);
            let n = Arc::new(n);
            self.store.insert(id, n.clone());
            let mut next = vec![id];
            next.extend(self.list.iter().copied());
            self.set_list(next, &mut fx);
            if !u.quiet && self.toasts(&n, muted) {
                self.push_popup(id, screen, now, &mut fx);
            }
        }
        self.gc();
        fx
    }

    fn kind_of(&self, id: Id) -> Option<Kind> {
        self.store.get(&id).and_then(|n| n.in_use())
    }

    /// A Notify call. `n.id`, `received_at` and `frozen` are set here; `n.app`
    /// must be resolved already. `muted` is the settings' `muted_apps`,
    /// `screen` the monitor focused now. Returns the id to answer with.
    pub fn notify(&mut self, mut n: Notification, replaces_id: u32, now: i64, muted: &[String], screen: &str) -> (u32, Vec<Effect>) {
        let mut fx = Vec::new();
        n.frozen = false;
        // One of a kind: what is said now is instead of what was.
        let same = |old: &Own| match (old, n.own.as_ref()) {
            (Own::Paused(a), Some(Own::Paused(b))) => a.id == b.id,
            (Own::TurnedOff(_), Some(Own::TurnedOff(_))) => true,
            _ => false,
        };
        let was = |id: &Id| self.store.get(id).and_then(|old| old.own.as_ref()).is_some_and(same);
        for id in self.list.iter().copied().filter(was).collect::<Vec<_>>() {
            self.take(id, &mut fx);
        }
        // Nor is anybody else in a group of the shell's own.
        if n.own.is_none() && in_use::is_own_key(&n.app.key) {
            n.app.key.insert_str(0, "app:");
        }
        // None but the shell writes over what is its own.
        let own = self.store.get(&(replaces_id as Id)).is_some_and(|old| old.own.is_some());
        if replaces_id != 0 && !own && self.live.contains_key(&replaces_id) {
            self.replace(n, replaces_id, now, muted, screen, &mut fx);
            self.gc();
            return (replaces_id, fx);
        }
        let id = self.alloc();
        n.id = id as Id;
        n.received_at = now;
        let transient = n.transient;
        self.live.insert(id, vec![n.text_key()]);
        let n = Arc::new(n);
        self.store.insert(id as Id, n.clone());
        if !transient {
            let mut next = vec![id as Id];
            next.extend(self.list.iter().copied().filter(|x| *x != id as Id));
            self.set_list(next, &mut fx);
        }
        if self.toasts(&n, muted) {
            self.push_popup(id as Id, screen, now, &mut fx);
        } else if transient {
            // Toast only and no toast: nothing keeps it.
            self.forget(id, EXPIRED, &mut fx);
        }
        self.gc();
        (id, fx)
    }

    /// The notification is gone from the server: the app closed it
    /// (CloseNotification, reason 3) or invoking its action did (2). The
    /// history keeps it as a frozen copy, in place, unless it is `resident`:
    /// that one is there until the app removes it, and it just did.
    pub fn close(&mut self, id: u32, reason: u32) -> Vec<Effect> {
        let mut fx = Vec::new();
        if self.store.get(&(id as Id)).is_none_or(|n| n.own.is_none()) {
            self.closed(id, reason, &mut fx);
        }
        self.gc();
        fx
    }

    pub fn command(&mut self, c: Command, now: i64) -> Vec<Effect> {
        let _ = now;
        let mut fx = Vec::new();
        match c {
            Command::Dismiss(id) => self.dismiss(id, &mut fx),
            Command::DismissGroup(key) => {
                let members: Vec<Id> = self.list.iter().copied().filter(|id| self.key_of(*id) == Some(&key) && self.kind_of(*id).is_none()).collect();
                self.list.retain(|id| !members.contains(id));
                for id in &members {
                    self.drop_from_popups(*id, &mut fx);
                }
                for id in members {
                    self.close_live(id, DISMISSED, &mut fx);
                }
            }
            Command::ClearAll => {
                let (stay, old): (Vec<Id>, Vec<Id>) = std::mem::take(&mut self.list).into_iter().partition(|id| self.kind_of(*id).is_some());
                self.list = stay;
                let popped: Vec<Id> = self.popups.drain(..).flat_map(|p| p.members).collect();
                for id in old {
                    self.close_live(id, DISMISSED, &mut fx);
                }
                // Transient toasts too (the QML left them tracked forever).
                let gone: Vec<Id> = popped.into_iter().filter(|id| !self.list.contains(id)).collect();
                for id in gone {
                    self.close_live(id, DISMISSED, &mut fx);
                }
                // Close any remaining live id so nothing stays tracked after ClearAll.
                let rest: Vec<u32> = self.live.keys().copied().filter(|id| !self.list.contains(&(*id as Id))).collect();
                for id in rest {
                    self.forget(id, DISMISSED, &mut fx);
                }
            }
            Command::Activate(id) => self.activate(id, &mut fx),
            Command::InvokeAction(id, action) => self.invoke(id, &action, &mut fx),
            Command::Reply(id, text) => self.reply(id, &text, &mut fx),
            Command::SetDnd(on) => self.dnd = on,
            Command::DismissPopup(key) => self.remove_popup(&key, &mut fx),
            Command::DropPopupMember(key, id) => {
                if let Some(i) = self.popups.iter().position(|p| p.key == key && p.members.contains(&id)) {
                    let p = &mut self.popups[i];
                    p.members.retain(|x| *x != id);
                    p.count = p.count.saturating_sub(1);
                    if p.members.is_empty() {
                        self.remove_popup(&key, &mut fx);
                    }
                    self.expire_if_transient(id, &mut fx);
                }
            }
            Command::HoldPopup { key, screen, held } => {
                let s = self.holds.entry(key.clone()).or_default();
                if held {
                    s.insert(screen);
                } else {
                    s.remove(&screen);
                }
                if s.is_empty() {
                    self.holds.remove(&key);
                }
            }
            Command::HoldShotToasts(on) => self.shot_toasts_held = on,
            Command::DismissShotsOf(path) => {
                let ids: Vec<Id> = self.list.iter().copied().filter(|id| self.store[id].shot_path() == path).collect();
                for id in ids {
                    self.dismiss(id, &mut fx);
                }
            }
        }
        self.gc();
        fx
    }

    pub fn state(&self) -> State {
        let get = |id: &Id| self.store.get(id).cloned();
        State {
            owner: self.owner,
            dnd: self.dnd,
            shot_toasts_held: self.shot_toasts_held,
            list: self.list.iter().filter_map(get).collect(),
            popups: self
                .popups
                .iter()
                .map(|p| Popup {
                    key: p.key.clone(),
                    screen: p.screen.clone(),
                    members: p.members.iter().filter_map(get).collect(),
                    count: p.count,
                    touched: p.touched,
                })
                .collect(),
            holds: self.holds.clone(),
        }
    }

    // ===== internals =====

    fn alloc(&mut self) -> u32 {
        loop {
            self.next_id = self.next_id.wrapping_add(1);
            if self.next_id != 0 && !self.live.contains_key(&self.next_id) && !self.store.contains_key(&(self.next_id as Id)) {
                return self.next_id;
            }
        }
    }

    fn key_of(&self, id: Id) -> Option<&String> {
        self.store.get(&id).map(|n| &n.app.key)
    }

    /// The toast gate. DND and muting silence the toast only (the history
    /// keeps everything). A CRITICAL alert from the shell itself (battery,
    /// disk) or a failed screenshot breaks through DND; `x-lume-pierce`
    /// does too. A held screenshot (a freeze is up) and `x-lume-quiet` never
    /// toast.
    fn toasts(&self, n: &Notification, muted: &[String]) -> bool {
        let shot = !n.shot_kind().is_empty();
        let critical = n.urgency == Urgency::Critical;
        let break_through = (n.app_name == "System" || shot) && critical;
        let held = (shot && self.shot_toasts_held) || n.hint_bool("x-lume-quiet");
        let pierce = n.hint_bool("x-lume-pierce");
        let muted = muted.iter().any(|k| *k == n.app.key);
        !held && (break_through || pierce || (!self.dnd && !muted))
    }

    fn replace(&mut self, mut n: Notification, id: u32, now: i64, muted: &[String], screen: &str, fx: &mut Vec<Effect>) {
        let old = self.store.get(&(id as Id)).cloned();
        n.id = id as Id;
        n.received_at = old.as_ref().map_or(now, |o| o.received_at);
        let txt = n.text_key();
        let seen = self.live.get(&id).cloned().unwrap_or_default();
        if seen.contains(&txt) {
            // Same text (or the one before it): updated in place, quietly.
            self.store.insert(id as Id, Arc::new(n));
            return;
        }
        self.live.insert(id, vec![txt, seen.first().cloned().unwrap_or_default()]);
        n.received_at = now;
        let n = Arc::new(n);
        self.store.insert(id as Id, n.clone());
        if self.list.contains(&(id as Id)) {
            // The text it replaced stays, with its own time: a new message in
            // the same chat must not erase the previous one.
            let mut next = vec![id as Id];
            if let Some(old) = old {
                next.push(self.freeze(&old));
            }
            next.extend(self.list.iter().copied().filter(|x| *x != id as Id));
            self.set_list(next, fx);
        }
        // The same gate as an arrival (the QML's replace path skipped the
        // DND break-through and the quiet/held hints).
        if self.toasts(&n, muted) {
            self.push_popup(id as Id, screen, now, fx);
        }
    }

    /// A frozen copy of `n` in the store; its new id.
    fn freeze(&mut self, n: &Notification) -> Id {
        self.frozen_seq -= 1;
        let copy = Notification { id: self.frozen_seq, transient: false, actions: Vec::new(), frozen: true, ..n.clone() };
        self.store.insert(copy.id, Arc::new(copy));
        self.frozen_seq
    }

    /// The history becomes `next`, capped: what falls off is closed on the
    /// server when still live (a frozen copy just goes).
    fn set_list(&mut self, mut next: Vec<Id>, fx: &mut Vec<Effect>) {
        // What is in use is first, so it never falls off.
        next.sort_by_key(|id| self.kind_of(*id).is_none());
        let cut = if next.len() > HISTORY_CAP { next.split_off(HISTORY_CAP) } else { Vec::new() };
        self.list = next;
        for id in cut {
            self.drop_from_popups(id, fx);
            self.close_live(id, DISMISSED, fx);
        }
    }

    /// Server-side close of a live id, nothing else.
    fn close_live(&mut self, id: Id, reason: u32, fx: &mut Vec<Effect>) {
        if id > 0 && self.live.contains_key(&(id as u32)) {
            self.forget(id as u32, reason, fx);
        }
    }

    fn forget(&mut self, id: u32, reason: u32, fx: &mut Vec<Effect>) {
        if self.live.remove(&id).is_some() {
            fx.push(Effect::Closed { id, reason });
        }
    }

    fn closed(&mut self, id: u32, reason: u32, fx: &mut Vec<Effect>) {
        if !self.live.contains_key(&id) {
            return;
        }
        let nid = id as Id;
        if let Some(at) = self.list.iter().position(|x| *x == nid)
            && let Some(n) = self.store.get(&nid).cloned()
        {
            if n.resident {
                self.list.remove(at);
            } else {
                self.list[at] = self.freeze(&n);
            }
        }
        self.drop_from_popups(nid, fx);
        self.forget(id, reason, fx);
    }

    /// The × of one. What is in use only leaves the toasts.
    fn dismiss(&mut self, id: Id, fx: &mut Vec<Effect>) {
        if self.kind_of(id).is_some() {
            self.drop_from_popups(id, fx);
        } else {
            self.take(id, fx);
        }
    }

    fn take(&mut self, id: Id, fx: &mut Vec<Effect>) {
        self.list.retain(|x| *x != id);
        self.drop_from_popups(id, fx);
        self.close_live(id, DISMISSED, fx);
    }

    fn activate(&mut self, id: Id, fx: &mut Vec<Effect>) {
        let Some(n) = self.store.get(&id).cloned() else { return };
        if !n.shot_kind().is_empty() {
            let path = n.shot_path();
            if !path.is_empty() {
                fx.push(Effect::ShotOpen(path.to_string()));
            }
            return;
        }
        if n.color().is_some() || n.own.is_some() {
            return; // nothing to open: the click just closes the toast
        }
        if n.is_local() {
            // The shell's own entries answer "default" themselves; no window.
            if n.actions.iter().any(|(a, _)| a == "default") {
                self.invoke(id, "default", fx);
            }
            return;
        }
        // Captured BEFORE the action, which closes a non-resident one.
        let target = activate::target(&n);
        if let Some((a, _)) = n.actions.iter().find(|(a, _)| a.eq_ignore_ascii_case("default")) {
            let a = a.clone();
            self.invoke(id, &a, fx);
        }
        fx.push(Effect::Focus(target));
    }

    /// One of its actions: only a live notification still has an app to
    /// answer. A non-resident one closes (and stays in the history frozen).
    fn invoke(&mut self, id: Id, action: &str, fx: &mut Vec<Effect>) {
        if id <= 0 || !self.live.contains_key(&(id as u32)) {
            return;
        }
        let Some(n) = self.store.get(&id).cloned() else { return };
        if !n.actions.iter().any(|(a, _)| a == action) {
            return;
        }
        if let Some(own) = &n.own {
            fx.push(Effect::Own(own.clone()));
            if n.in_use().is_none() {
                self.take(id, fx);
            }
            return;
        }
        fx.push(Effect::ActionInvoked { id: id as u32, action: action.to_string() });
        if !n.resident {
            self.closed(id as u32, DISMISSED, fx);
        }
    }

    /// Inline reply: only a live notification that advertised `inline-reply`.
    fn reply(&mut self, id: Id, text: &str, fx: &mut Vec<Effect>) {
        if id <= 0 || !self.live.contains_key(&(id as u32)) {
            return;
        }
        let Some(n) = self.store.get(&id).cloned() else { return };
        if !n.has_inline_reply() {
            return;
        }
        fx.push(Effect::NotificationReplied { id: id as u32, text: text.to_string() });
        if !n.resident {
            self.closed(id as u32, DISMISSED, fx);
        }
    }

    // ===== toasts =====

    fn push_popup(&mut self, id: Id, screen: &str, now: i64, fx: &mut Vec<Effect>) {
        let Some(key) = self.key_of(id).cloned() else { return };
        let of = |is: fn(&Notification) -> bool| self.store.values().filter(|n| is(n)).map(|n| n.id).collect::<BTreeSet<Id>>();
        let (asks, first) = (of(Notification::asks), of(Notification::asks_first));
        let asking = |p: &PopupSlot| p.members.iter().any(|x| first.contains(x));
        if let Some(p) = self.popups.iter_mut().find(|p| p.key == key) {
            let was_in = p.members.contains(&id);
            p.members.retain(|x| *x != id);
            p.members.insert(0, id);
            // What comes after a question goes behind it.
            p.members.sort_by_key(|x| !asks.contains(x));
            let cut = if p.members.len() > POPUP_MEMBERS {
                p.members.split_off(POPUP_MEMBERS)
            } else {
                Vec::new()
            };
            if !was_in {
                p.count += 1;
            }
            p.touched = now;
            p.screen = screen.to_string();
            for dropped in cut {
                self.expire_if_transient(dropped, fx);
            }
            self.popups.sort_by_key(|p| !asking(p));
            return;
        }
        self.popups.insert(0, PopupSlot { key: key.clone(), screen: screen.to_string(), members: vec![id], count: 1, touched: now });
        self.popups.sort_by_key(|p| !asking(p));
        // Over the cap: the LEAST RECENTLY ACTIVE pill goes, sparing the
        // ones being read — not whichever sits last on screen. A question he
        // asked for is the last to go: before one does, what just came does.
        while self.popups.len() > MAX_POPUPS {
            let last = |p: &&PopupSlot| (asking(p), p.key == key, self.is_held(&p.key), p.touched);
            let Some(victim) = self.popups.iter().min_by_key(last).map(|p| p.key.clone()) else { return };
            self.remove_popup(&victim, fx);
        }
    }

    fn is_held(&self, key: &str) -> bool {
        self.holds.get(key).is_some_and(|s| !s.is_empty())
    }

    fn remove_popup(&mut self, key: &str, fx: &mut Vec<Effect>) {
        let Some(i) = self.popups.iter().position(|p| p.key == key) else { return };
        let p = self.popups.remove(i);
        for id in p.members {
            self.expire_if_transient(id, fx);
        }
    }

    fn drop_from_popups(&mut self, id: Id, fx: &mut Vec<Effect>) {
        let mut emptied = Vec::new();
        for p in self.popups.iter_mut().filter(|p| p.members.contains(&id)) {
            p.members.retain(|x| *x != id);
            p.count = p.count.saturating_sub(1);
            if p.members.is_empty() {
                emptied.push(p.key.clone());
            }
        }
        for key in emptied {
            self.remove_popup(&key, fx);
        }
    }

    /// A transient notification only lives as a toast: out of the toasts it
    /// is closed on the server, or it stays tracked forever.
    fn expire_if_transient(&mut self, id: Id, fx: &mut Vec<Effect>) {
        let transient = self.store.get(&id).is_some_and(|n| n.transient);
        if transient && !self.list.contains(&id) && !self.popups.iter().any(|p| p.members.contains(&id)) {
            self.close_live(id, EXPIRED, fx);
        }
    }

    /// Forgets what nothing refers to any more.
    fn gc(&mut self) {
        let mut keep: BTreeSet<Id> = self.list.iter().copied().collect();
        keep.extend(self.popups.iter().flat_map(|p| p.members.iter().copied()));
        keep.extend(self.live.keys().map(|id| *id as Id));
        self.store.retain(|id, _| keep.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::{AppInfo, Hint};

    fn n(app: &str, summary: &str, body: &str) -> Notification {
        Notification {
            app_name: app.into(),
            summary: summary.into(),
            body: body.into(),
            actions: vec![("default".into(), "Open".into())],
            app: AppInfo { key: app.to_lowercase(), name: app.into(), icon: app.to_lowercase(), ..AppInfo::default() },
            ..Notification::default()
        }
    }

    fn post(m: &mut Model, x: Notification) -> (u32, Vec<Effect>) {
        m.notify(x, 0, 1000, &[], "DP-1")
    }

    fn keys(m: &Model) -> Vec<String> {
        m.state().popups.iter().map(|p| p.key.clone()).collect()
    }

    #[test]
    fn arrival_lands_in_history_and_toast() {
        let mut m = Model::new();
        let (id, fx) = post(&mut m, n("Teams", "Ana", "hi"));
        assert_eq!(id, 1);
        assert!(fx.is_empty());
        let s = m.state();
        assert_eq!(s.list.len(), 1);
        assert_eq!(s.list[0].received_at, 1000);
        assert_eq!(s.popups.len(), 1);
        assert_eq!(s.popups[0].screen, "DP-1");
    }

    #[test]
    fn same_app_joins_its_pill() {
        let mut m = Model::new();
        post(&mut m, n("Teams", "Ana", "1"));
        post(&mut m, n("Teams", "Bia", "2"));
        let s = m.state();
        assert_eq!(s.popups.len(), 1);
        assert_eq!(s.popups[0].count, 2);
        assert_eq!(s.popups[0].members[0].summary, "Bia");
        assert_eq!(s.groups().len(), 1);
        assert_eq!(s.groups()[0].members.len(), 2);
    }

    #[test]
    fn fourth_app_evicts_least_recently_active_not_held() {
        let mut m = Model::new();
        m.notify(n("A", "a", ""), 0, 10, &[], "");
        m.notify(n("B", "b", ""), 0, 20, &[], "");
        m.notify(n("C", "c", ""), 0, 30, &[], "");
        // A gets a new message: now B is the least recently active.
        m.notify(n("A", "a2", ""), 0, 40, &[], "");
        m.command(Command::HoldPopup { key: "b".into(), screen: "DP-1".into(), held: true }, 0);
        m.notify(n("D", "d", ""), 0, 50, &[], "");
        let k = keys(&m);
        assert_eq!(k.len(), 3);
        assert!(k.contains(&"b".to_string()), "held pill spared: {k:?}");
        assert!(!k.contains(&"c".to_string()), "C was the LRA not held: {k:?}");
        assert_eq!(k[0], "d");
    }

    #[test]
    fn replace_same_text_is_quiet_new_text_retoasts_and_freezes_old() {
        let mut m = Model::new();
        let (id, _) = m.notify(n("WhatsApp", "Ana", "one"), 0, 10, &[], "");
        m.command(Command::DismissPopup("whatsapp".into()), 0);
        // The same text again: in place, no toast.
        let (rid, _) = m.notify(n("WhatsApp", "Ana", "one"), id, 20, &[], "");
        assert_eq!(rid, id);
        assert!(m.state().popups.is_empty());
        assert_eq!(m.state().list.len(), 1);
        // New text: toast, moves on top with a new time, old text frozen below.
        m.notify(n("WhatsApp", "Ana", "two"), id, 30, &[], "");
        let s = m.state();
        assert_eq!(s.popups.len(), 1);
        assert_eq!(s.list.len(), 2);
        assert_eq!(s.list[0].id, id as Id);
        assert_eq!(s.list[0].body, "two");
        assert_eq!(s.list[0].received_at, 30);
        assert!(s.list[1].frozen && s.list[1].id < 0);
        assert_eq!(s.list[1].body, "one");
        assert_eq!(s.list[1].received_at, 10);
        assert!(s.list[1].actions.is_empty());
    }

    #[test]
    fn flipping_between_two_texts_does_not_retoast() {
        let mut m = Model::new();
        let (id, _) = m.notify(n("Helpdesk", "t", "A"), 0, 10, &[], "");
        m.notify(n("Helpdesk", "t", "B"), id, 20, &[], "");
        m.command(Command::DismissPopup("helpdesk".into()), 0);
        m.notify(n("Helpdesk", "t", "A"), id, 30, &[], "");
        m.notify(n("Helpdesk", "t", "B"), id, 40, &[], "");
        assert!(m.state().popups.is_empty());
        // A third text does.
        m.notify(n("Helpdesk", "t", "C"), id, 50, &[], "");
        assert_eq!(m.state().popups.len(), 1);
    }

    #[test]
    fn replace_of_a_dead_id_is_a_new_notification() {
        let mut m = Model::new();
        let (id, _) = post(&mut m, n("A", "a", ""));
        m.close(id, CLOSED);
        let (id2, _) = m.notify(n("A", "b", ""), id, 20, &[], "");
        assert_ne!(id2, id);
        assert_eq!(m.state().list.len(), 2);
    }

    #[test]
    fn app_close_keeps_a_frozen_copy_in_place() {
        let mut m = Model::new();
        let (a, _) = post(&mut m, n("A", "a", ""));
        post(&mut m, n("B", "b", ""));
        let fx = m.close(a, CLOSED);
        assert_eq!(fx, vec![Effect::Closed { id: a, reason: CLOSED }]);
        let s = m.state();
        assert_eq!(s.list.len(), 2);
        assert!(s.list[1].frozen);
        assert_eq!(s.list[1].summary, "a");
        assert_eq!(keys(&m), vec!["b".to_string()], "its toast went");
        assert!(!m.is_live(a));
        // Closing it again is a no-op.
        assert!(m.close(a, CLOSED).is_empty());
    }

    /// A routine's rest that is over, a question that was answered.
    #[test]
    fn a_resident_one_leaves_the_history_when_its_app_closes_it() {
        let mut m = Model::new();
        post(&mut m, n("B", "b", ""));
        let (a, _) = post(&mut m, Notification { resident: true, ..n("Routines", "rests for 4 min", "") });
        // Its toast going is not it going.
        m.command(Command::DismissPopup("routines".into()), 0);
        assert_eq!(m.state().list.len(), 2);
        assert_eq!(m.close(a, CLOSED), [Effect::Closed { id: a, reason: CLOSED }]);
        assert_eq!(m.state().list.iter().map(|n| n.summary.as_str()).collect::<Vec<_>>(), ["b"]);
        assert!(!m.is_live(a) && m.close(a, CLOSED).is_empty());
    }

    /// As a routine's «Why are you opening it?» comes.
    fn question(app: &str, summary: &str) -> Notification {
        let mut q = Notification { resident: true, expire_timeout: 60_000, ..n(app, summary, "") };
        q.actions = vec![("a0".into(), "Work".into()), ("a1".into(), "Habit".into())];
        q.hints.insert("x-lume-pierce".into(), Hint::Bool(true));
        q
    }

    #[test]
    fn what_asks_is_told_from_what_only_has_a_button() {
        assert!(question("Routines", "why").asks());
        let plain = |ms: i32| Notification { expire_timeout: ms, actions: vec![("resume".into(), "Resume Now".into())], ..n("Routines", "rests", "") };
        assert!(plain(0).asks(), "it waits for good");
        assert!(!plain(10_000).asks() && !plain(-1).asks());
        assert!(!Notification { frozen: true, ..question("Routines", "why") }.asks());
        // Only what opens it, or a line to write in: no question.
        assert!(!Notification { expire_timeout: 0, ..n("Mail", "new", "") }.asks());
        let mut chat = plain(0);
        chat.actions.push(("inline-reply".into(), "Reply".into()));
        assert!(!chat.asks());
    }

    #[test]
    fn a_question_stays_in_front_of_what_comes_after() {
        let mut m = Model::new();
        let (why, _) = post(&mut m, question("Routines", "why"));
        for i in 0..(POPUP_MEMBERS + 5) {
            post(&mut m, n("Routines", &i.to_string(), ""));
        }
        let p = m.state().popups[0].clone();
        assert_eq!((p.members.len(), p.members[0].id), (POPUP_MEMBERS, why as Id));
        assert_eq!(p.members[1].summary, (POPUP_MEMBERS + 4).to_string(), "the rest newest first");
        assert!(p.asks_besides(p.members[1].id) && !p.asks_besides(why as Id));
    }

    #[test]
    fn the_group_of_a_question_is_in_front_of_the_others() {
        let mut m = Model::new();
        let (why, _) = post(&mut m, question("Routines", "why"));
        post(&mut m, n("Routines", "rests", ""));
        post(&mut m, n("Mail", "new", ""));
        assert_eq!(keys(&m), ["routines", "mail"]);
        // Answered, the rest is as ever.
        m.close(why, CLOSED);
        post(&mut m, n("Mail", "newer", ""));
        post(&mut m, n("Chat", "hi", ""));
        assert_eq!(keys(&m)[0], "chat");
    }

    #[test]
    fn a_question_is_the_last_to_leave_the_screen() {
        let shown = |m: &Model| keys(m).into_iter().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>();
        let mut m = Model::new();
        post(&mut m, question("Q1", "why"));
        for (i, app) in ["A", "B", "C"].into_iter().enumerate() {
            m.notify(n(app, "x", ""), 0, 2000 + i as i64, &[], "DP-1");
        }
        assert_eq!(shown(&m), ["b", "c", "q1"]);
        // One being read goes before a question does.
        m.command(Command::HoldPopup { key: "c".into(), screen: "DP-1".into(), held: true }, 0);
        m.notify(question("Q2", "why"), 0, 3000, &[], "DP-1");
        m.notify(question("Q3", "why"), 0, 3001, &[], "DP-1");
        assert_eq!(shown(&m), ["q1", "q2", "q3"]);
        // All of them questions: what comes is in the history only.
        m.notify(n("D", "d", ""), 0, 4000, &[], "DP-1");
        assert_eq!(shown(&m), ["q1", "q2", "q3"]);
        assert_eq!(m.state().list[0].summary, "d");
        // One more question: the oldest makes room.
        m.notify(question("Q4", "why"), 0, 4001, &[], "DP-1");
        assert_eq!(shown(&m), ["q2", "q3", "q4"]);
    }

    /// A reminder that waits for good keeps nobody else's news from him.
    #[test]
    fn one_that_only_never_expires_is_in_front_of_its_own_app_s_alone() {
        let lasting = |app: &str| Notification { expire_timeout: 0, actions: vec![("later".into(), "Later".into())], ..n(app, "restart", "") };
        let mut m = Model::new();
        let (first, _) = m.notify(lasting("R1"), 0, 10, &[], "DP-1");
        m.notify(n("R1", "news", ""), 0, 11, &[], "DP-1");
        assert_eq!(m.state().popups[0].members[0].id, first as Id);
        m.notify(n("Mail", "new", ""), 0, 12, &[], "DP-1");
        assert_eq!(keys(&m), ["mail", "r1"]);
        m.command(Command::DismissPopup("mail".into()), 0);
        for (i, app) in ["R2", "R3"].into_iter().enumerate() {
            m.notify(lasting(app), 0, 20 + i as i64, &[], "DP-1");
        }
        m.notify(n("Mail", "newer", ""), 0, 30, &[], "DP-1");
        assert_eq!(keys(&m), ["mail", "r3", "r2"]);
    }

    #[test]
    fn cap_closes_only_live_ones_and_never_breaks() {
        let mut m = Model::new();
        let (first, _) = post(&mut m, n("A", "0", ""));
        let (second, _) = post(&mut m, n("A", "1", ""));
        m.close(second, CLOSED); // a frozen copy near the tail
        let mut closed = Vec::new();
        for i in 2..60 {
            let (_, fx) = post(&mut m, n("A", &i.to_string(), ""));
            closed.extend(fx);
        }
        let s = m.state();
        assert_eq!(s.list.len(), HISTORY_CAP);
        assert!(closed.contains(&Effect::Closed { id: first, reason: DISMISSED }));
        assert!(!closed.iter().any(|e| matches!(e, Effect::Closed { id, .. } if *id == second)));
        // Still alive after the frozen copy fell off.
        let (_, _) = post(&mut m, n("B", "after", ""));
        assert_eq!(m.state().list[0].summary, "after");
        assert_eq!(m.state().list.len(), HISTORY_CAP);
        assert!(m.store.len() <= HISTORY_CAP + 25, "store garbage collected");
    }

    #[test]
    fn replace_with_new_text_respects_the_cap() {
        let mut m = Model::new();
        let (id, _) = post(&mut m, n("A", "x", "0"));
        for i in 1..70 {
            m.notify(n("A", "x", &i.to_string()), id, i, &[], "");
        }
        let s = m.state();
        assert_eq!(s.list.len(), HISTORY_CAP);
        assert_eq!(s.list[0].id, id as Id);
        assert!(m.is_live(id));
    }

    #[test]
    fn transient_is_toast_only_and_expires_with_its_toast() {
        let mut m = Model::new();
        let mut t = n("A", "t", "");
        t.transient = true;
        let (id, _) = post(&mut m, t.clone());
        assert!(m.state().list.is_empty());
        assert_eq!(m.state().popups.len(), 1);
        let fx = m.command(Command::DismissPopup("a".into()), 0);
        assert_eq!(fx, vec![Effect::Closed { id, reason: EXPIRED }]);
        // No toast at all (DND): expired right away.
        m.command(Command::SetDnd(true), 0);
        let (id2, fx) = post(&mut m, t);
        assert_eq!(fx, vec![Effect::Closed { id: id2, reason: EXPIRED }]);
    }

    #[test]
    fn dnd_and_mute_silence_toasts_not_history_with_holes() {
        let mut m = Model::new();
        m.command(Command::SetDnd(true), 0);
        post(&mut m, n("Teams", "a", ""));
        assert!(m.state().popups.is_empty());
        assert_eq!(m.state().list.len(), 1);
        let mut sys = n("System", "Battery 5%", "");
        sys.urgency = Urgency::Critical;
        post(&mut m, sys.clone());
        assert_eq!(keys(&m), vec!["system".to_string()]);
        let mut pierce = n("Calendar", "now", "");
        pierce.hints.insert("x-lume-pierce".into(), Hint::Bool(true));
        post(&mut m, pierce);
        assert_eq!(m.state().popups.len(), 2);
        // Muted app.
        m.command(Command::SetDnd(false), 0);
        m.notify(n("Discord", "x", ""), 0, 0, &["discord".into()], "");
        assert_eq!(m.state().popups.len(), 2);
        // Quiet never toasts.
        let mut q = n("Q", "q", "");
        q.hints.insert("x-lume-quiet".into(), Hint::Bool(true));
        post(&mut m, q);
        assert_eq!(m.state().popups.len(), 2);
        assert_eq!(m.state().list.len(), 5);
    }

    #[test]
    fn dismiss_and_group_and_clear() {
        let mut m = Model::new();
        let (a, _) = post(&mut m, n("A", "a", ""));
        let (b, _) = post(&mut m, n("B", "b", ""));
        let (b2, _) = post(&mut m, n("B", "b2", ""));
        let fx = m.command(Command::Dismiss(a as Id), 0);
        assert_eq!(fx, vec![Effect::Closed { id: a, reason: DISMISSED }]);
        assert_eq!(keys(&m), vec!["b".to_string()]);
        let fx = m.command(Command::DismissGroup("b".into()), 0);
        assert_eq!(fx.len(), 2);
        assert!(fx.contains(&Effect::Closed { id: b, reason: DISMISSED }));
        assert!(fx.contains(&Effect::Closed { id: b2, reason: DISMISSED }));
        assert!(m.state().list.is_empty() && m.state().popups.is_empty());
        post(&mut m, n("C", "c", ""));
        m.command(Command::ClearAll, 0);
        assert_eq!(m.state(), State { holds: m.state().holds, ..State::default() });
    }

    #[test]
    fn what_is_in_use_stays_on_top_until_it_is_over() {
        use crate::notifications::in_use::{Device, Way};
        let used = |kind: Kind, way: Way, quiet: bool| InUse { kind, devices: vec![Device { id: "s22".into(), name: "S22".into(), way }], quiet, now: Now::On };
        let set = |m: &mut Model, used: &[InUse], now: i64| m.set_in_use(used, now, &[], "DP-1");
        let kinds = |m: &Model| m.state().in_use().collect::<Vec<_>>();
        let mut m = Model::new();
        post(&mut m, n("A", "a", ""));
        assert!(set(&mut m, &[used(Kind::Sidecar, Way::Wifi, false)], 10).is_empty());
        let s = m.state();
        assert_eq!((s.list.len(), s.count(), s.popups.len()), (2, 1, 2));
        let id = s.list[0].id;
        assert_eq!(s.list[0].in_use(), Some(Kind::Sidecar));

        // Another way to it: the same entry, no toast, nothing kept of the old text.
        m.command(Command::DismissPopup(s.list[0].app.key.clone()), 0);
        set(&mut m, &[used(Kind::Sidecar, Way::Cable, false)], 20);
        let s = m.state();
        assert_eq!((s.list[0].id, s.list[0].received_at, s.list.len(), s.popups.len()), (id, 10, 2, 1));
        assert_eq!(s.list[0].body, "S22 · Cable");

        // That its button did nothing is told, once.
        for _ in 0..2 {
            m.command(Command::DismissPopup(m.state().list[0].app.key.clone()), 0);
            set(&mut m, &[InUse { now: Now::Stuck, ..used(Kind::Sidecar, Way::Cable, false) }], 25);
        }
        assert_eq!(m.state().popups.len(), 1, "the other one's");
        set(&mut m, &[used(Kind::Sidecar, Way::Cable, false)], 26);
        set(&mut m, &[InUse { now: Now::Stuck, ..used(Kind::Sidecar, Way::Cable, false) }], 27);
        assert_eq!(m.state().popups.len(), 2);
        let usual = std::time::Duration::from_secs(5);
        let s = m.state();
        let ours = s.popups.iter().find(|p| p.members[0].own.is_some()).unwrap();
        assert_eq!(ours.life(usual), Some(usual), "its toast is not there for good");

        // What comes is under it, and none of these takes it.
        for i in 0..HISTORY_CAP {
            post(&mut m, n("B", &i.to_string(), ""));
        }
        assert_eq!((m.state().list[0].id, m.state().list.len()), (id, HISTORY_CAP));
        let key = m.state().list[0].app.key.clone();
        for c in [Command::Dismiss(id), Command::DismissGroup(key), Command::Activate(id), Command::ClearAll] {
            assert!(m.command(c.clone(), 0).iter().all(|e| !matches!(e, Effect::Closed { id: x, .. } if *x as Id == id)), "{c:?}");
            assert_eq!(kinds(&m), [Kind::Sidecar], "{c:?}");
        }
        assert_eq!((m.state().list.len(), m.state().count()), (1, 0));
        // Nor does a program, by its number.
        assert!(m.close(id as u32, CLOSED).is_empty());
        let (other, _) = m.notify(n("C", "c", ""), id as u32, 30, &[], "");
        assert_ne!(other as Id, id);

        // Nor is one that takes the name of its group in it.
        let key = m.state().list[0].app.key.clone();
        let (same, _) = post(&mut m, n(&key, "d", ""));
        assert_eq!(m.state().groups().iter().find(|g| g.members.iter().any(|x| x.id == same as Id)).unwrap().members.len(), 1);

        // Its button is not told on the bus.
        assert_eq!(m.command(Command::InvokeAction(id, "turn-off".into()), 0), [Effect::Own(Own::InUse(Kind::Sidecar))]);
        assert_eq!(kinds(&m), [Kind::Sidecar], "until it is over");
        set(&mut m, &[], 40);
        let s = m.state();
        assert_eq!((s.list.len(), s.count()), (2, 2), "and then nothing is left of it");
        assert!(!m.is_live(id as u32));

        // One that was here a moment ago is in the list only.
        m.command(Command::ClearAll, 0);
        set(&mut m, &[used(Kind::Mirror, Way::Wifi, true)], 50);
        assert!(m.state().popups.is_empty());
        assert_eq!(kinds(&m), [Kind::Mirror]);
    }

    #[test]
    fn what_was_turned_off_is_turned_on_from_the_list() {
        use crate::notifications::in_use::{Device, Ended};
        let device = Device { id: "RXCT".into(), name: "S22".into(), ..Device::default() };
        let off = Ended(Kind::Universal, vec![device.clone()]).notification().unwrap();
        let mut m = Model::new();
        let (id, _) = post(&mut m, off.clone());
        assert_eq!((m.state().count(), m.state().in_use().count()), (1, 0));
        assert_eq!(m.command(Command::InvokeAction(id as Id, "turn-on".into()), 0)[0], Effect::Own(Own::TurnedOff(vec!["RXCT".into()])));
        assert!(m.state().list.is_empty());
        // Turned on elsewhere, it goes too.
        post(&mut m, off.clone());
        m.set_in_use(&[InUse { kind: Kind::Universal, devices: vec![device], quiet: false, now: Now::On }], 0, &[], "");
        assert_eq!((m.state().list.len(), m.state().count()), (1, 0));
        // And it can be cleared.
        post(&mut m, off);
        m.command(Command::ClearAll, 0);
        assert_eq!(m.state().count(), 0);
    }

    #[test]
    fn what_was_paused_on_a_device_goes_when_that_one_is_on_again() {
        use crate::notifications::in_use::{Device, Ended};
        let device = |id: &str| Device { id: id.into(), name: id.into(), ..Device::default() };
        let on = |ids: &[&str]| [InUse { kind: Kind::Universal, devices: ids.iter().map(|id| device(id)).collect(), quiet: false, now: Now::On }];
        let mut m = Model::new();
        m.set_in_use(&on(&["tab"]), 0, &[], "");
        let own = Some(Own::Paused(device("s22")));
        let paused = Notification { summary: "paused".into(), own, app: AppInfo { key: "turned-off:universal".into(), ..AppInfo::default() }, ..Notification::default() };
        post(&mut m, paused.clone());
        post(&mut m, paused);
        m.set_in_use(&on(&["tab"]), 1, &[], "");
        assert_eq!(m.state().count(), 1, "one of it, and the other one says nothing of it");
        m.set_in_use(&on(&["tab", "s22"]), 2, &[], "");
        assert_eq!((m.state().count(), m.state().in_use().count()), (0, 1));
        // What could not be turned on is on by now, with the other one all along.
        post(&mut m, Ended(Kind::Universal, vec![device("s22")]).notification().unwrap());
        m.set_in_use(&on(&["tab"]), 3, &[], "");
        assert_eq!(m.state().count(), 1);
        m.set_in_use(&on(&["tab", "s22"]), 4, &[], "");
        assert_eq!(m.state().count(), 0);
    }

    #[test]
    fn drop_popup_member_keeps_history() {
        let mut m = Model::new();
        let (a, _) = post(&mut m, n("A", "a", ""));
        post(&mut m, n("A", "a2", ""));
        m.command(Command::DropPopupMember("a".into(), a as Id), 0);
        let s = m.state();
        assert_eq!(s.popups[0].count, 1);
        assert_eq!(s.popups[0].members.len(), 1);
        assert_eq!(s.list.len(), 2);
    }

    #[test]
    fn activate_invokes_default_then_focuses_and_freezes_non_resident() {
        let mut m = Model::new();
        let (id, _) = post(&mut m, n("Teams", "a", ""));
        let fx = m.command(Command::Activate(id as Id), 0);
        assert_eq!(fx[0], Effect::ActionInvoked { id, action: "default".into() });
        assert_eq!(fx[1], Effect::Closed { id, reason: DISMISSED });
        assert!(matches!(fx[2], Effect::Focus(_)));
        let s = m.state();
        assert!(s.list[0].frozen, "stays in history as a frozen copy");
        assert!(s.popups.is_empty());
        // A frozen copy still focuses, with no action.
        let fx = m.command(Command::Activate(s.list[0].id), 0);
        assert!(matches!(fx.as_slice(), [Effect::Focus(_)]));
    }

    #[test]
    fn resident_stays_live_after_its_action() {
        let mut m = Model::new();
        let mut r = n("A", "a", "");
        r.resident = true;
        let (id, _) = post(&mut m, r);
        let fx = m.command(Command::InvokeAction(id as Id, "default".into()), 0);
        assert_eq!(fx, vec![Effect::ActionInvoked { id, action: "default".into() }]);
        assert!(m.is_live(id));
    }

    #[test]
    fn screenshots_open_and_hold() {
        let mut m = Model::new();
        let mut s = n("Screenshot", "Saved", "");
        s.hints.insert("x-lume-shot".into(), Hint::Str("image".into()));
        s.hints.insert("image-path".into(), Hint::Str("/tmp/s.png".into()));
        m.command(Command::HoldShotToasts(true), 0);
        let (id, _) = post(&mut m, s);
        assert!(m.state().popups.is_empty());
        let fx = m.command(Command::Activate(id as Id), 0);
        assert_eq!(fx, vec![Effect::ShotOpen("/tmp/s.png".into())]);
        m.command(Command::DismissShotsOf("/tmp/s.png".into()), 0);
        assert!(m.state().list.is_empty());
    }

    #[test]
    fn trimmed_transient_popup_members_expire_and_clear_all_closes_all_live() {
        let mut m = Model::new();
        let mut ids = Vec::new();
        let mut all_fx = Vec::new();
        for i in 0..(POPUP_MEMBERS + 5) {
            let mut t = n("System", &format!("t{i}"), "");
            t.transient = true;
            let (id, fx) = m.notify(t, 0, i as i64, &[], "DP-1");
            ids.push(id);
            all_fx.extend(fx);
        }
        // The 5 oldest transient notifications pushed past POPUP_MEMBERS must have expired.
        for &id in &ids[..5] {
            assert!(!m.is_live(id), "trimmed transient id {id} must not stay live");
            assert!(all_fx.contains(&Effect::Closed { id, reason: EXPIRED }));
        }
        assert_eq!(m.live.len(), POPUP_MEMBERS);
        assert_eq!(m.store.len(), POPUP_MEMBERS);

        let fx = m.command(Command::ClearAll, 100);
        assert_eq!(fx.len(), POPUP_MEMBERS);
        assert!(m.live.is_empty());
        assert!(m.store.is_empty());

        // ClearAll also closes any stray live id not referenced by list or popups.
        m.live.insert(999, vec!["orphan".into()]);
        let fx = m.command(Command::ClearAll, 200);
        assert_eq!(fx, vec![Effect::Closed { id: 999, reason: DISMISSED }]);
        assert!(m.live.is_empty());
        assert!(m.store.is_empty());
    }
}
