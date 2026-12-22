//! Ending escalation state machine (port of `common/ProcMon.qml` lines 60-80, 193-309).
//!
//! Pure and clock-injected (`now_ms`) so every escalation step, watch-version
//! barrier, pending-request guard, and `stuck` transition is unit-tested
//! deterministically without sleeping or spawning processes.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::json;

use super::model::{
    EndingEntry, EndingSig, Event, Group, Proc, SignalReply, Step, Window, own_windows, parse_target, proc_key,
    target_of,
};

/// Milliseconds a target may stay alive after a close/signal before being
/// marked `stuck` and offered the next escalation step (`ProcMon.qml`: 4000 ms).
pub const STUCK_AFTER_MS: u64 = 4_000;

/// One JSON command written on a line to `scripts/procmon.py`'s stdin.
#[derive(Debug, Clone, PartialEq)]
pub enum StdinOp {
    Sample,
    Interval(f64),
    Pause(bool),
    Full(bool),
    Watch {
        v: u64,
        targets: Vec<(u32, u64)>,
    },
    SignalGroup {
        id: u64,
        sig: &'static str,
        group: String,
    },
    SignalTargets {
        id: u64,
        sig: &'static str,
        targets: Vec<(u32, u64)>,
    },
}

impl StdinOp {
    /// Serializes this op as one newline-terminated JSON line.
    pub fn to_json_line(&self) -> String {
        let value = match self {
            Self::Sample => json!({ "op": "sample" }),
            Self::Interval(secs) => json!({ "op": "interval", "value": secs }),
            Self::Pause(on) => json!({ "op": "pause", "value": on }),
            Self::Full(on) => json!({ "op": "full", "value": on }),
            Self::Watch { v, targets } => {
                let list: Vec<[u64; 2]> = targets.iter().map(|&(pid, start)| [u64::from(pid), start]).collect();
                json!({ "op": "watch", "v": v, "targets": list })
            }
            Self::SignalGroup { id, sig, group } => {
                json!({ "op": "signal", "id": id, "sig": sig, "group": group })
            }
            Self::SignalTargets { id, sig, targets } => {
                let list: Vec<[u64; 2]> = targets.iter().map(|&(pid, start)| [u64::from(pid), start]).collect();
                json!({ "op": "signal", "id": id, "sig": sig, "targets": list })
            }
        };
        let mut s = value.to_string();
        s.push('\n');
        s
    }
}

/// Side effects produced by a single [`EndingTracker`] transition.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackerOut {
    /// Stdin ops to send to `procmon.py`, in order.
    pub ops: Vec<StdinOp>,
    /// `Ended` / `Refused` events to emit.
    pub events: Vec<Event>,
    /// True when the 700 ms `recheck` sample timer should be restarted.
    pub restart_recheck: bool,
    /// True when the `ending` map changed and `Snapshot` must be republished.
    pub ending_changed: bool,
}

/// Next escalation step for a group (`ProcMon.qml::nextStep`):
/// - Not currently ending: `Close` if the group has own windows, else `Term`.
/// - Currently ending and not yet `stuck`: `None` (in flight: wait).
/// - `stuck` after `Close`: `Term`.
/// - `stuck` after `Term` or `Kill`: `Kill`.
pub fn next_step(ending: &BTreeMap<String, EndingEntry>, group: &Group, windows: &[Window]) -> Option<Step> {
    let Some(entry) = ending.get(&group.key) else {
        return Some(if own_windows(group, windows).is_empty() { Step::Term } else { Step::Close });
    };
    if !entry.stuck {
        return None;
    }
    Some(if entry.sig == EndingSig::Close { Step::Term } else { Step::Kill })
}

/// Next escalation step for an individual process inside an expanded group row
/// (`ProcRow.qml`): `Term`, then `None` while in flight, then `Kill` once `stuck`.
pub fn next_process_step(ending: &BTreeMap<String, EndingEntry>, proc: &Proc) -> Option<Step> {
    let Some(entry) = ending.get(&proc_key(proc)) else {
        return Some(Step::Term);
    };
    if entry.stuck { Some(Step::Kill) } else { None }
}

/// Tracks in-flight ends, request ids, watch versions, and reconciliation
/// against incoming samples (`ProcMon.qml` ending state).
#[derive(Debug, Clone, Default)]
pub struct EndingTracker {
    ending: BTreeMap<String, EndingEntry>,
    req_id: u64,
    pending: HashMap<u64, String>,
    watch_v: u64,
    seen_v: u64,
    alive: Vec<String>,
}

impl EndingTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ending(&self) -> &BTreeMap<String, EndingEntry> {
        &self.ending
    }

    pub fn watch_v(&self) -> u64 {
        self.watch_v
    }

    pub fn seen_v(&self) -> u64 {
        self.seen_v
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Clears transient in-flight state when the sampler stops or crashes
    /// (`ProcMon.qml` lines 114-116).
    pub fn reset(&mut self) {
        self.ending.clear();
        self.pending.clear();
        self.alive.clear();
    }

    /// Marks a group as being closed politely via Hyprland windows
    /// (`ProcMon.qml::endGroup` `"close"` branch).
    pub fn mark_close(&mut self, key: String, name: String, now_ms: u64) -> TrackerOut {
        let mut out = TrackerOut { restart_recheck: true, ending_changed: true, ..Default::default() };
        let watch = self.mark(key, name, EndingSig::Close, now_ms);
        out.ops.push(watch);
        out
    }

    /// Initiates a `TERM` or `KILL` signal request for a whole group
    /// (`ProcMon.qml::request` for `endGroup`).
    pub fn request_group(&mut self, key: String, name: String, force: bool, now_ms: u64) -> TrackerOut {
        let id = self.alloc_pending(&key);
        let sig_enum = if force { EndingSig::Kill } else { EndingSig::Term };
        let watch = self.mark(key.clone(), name, sig_enum, now_ms);
        TrackerOut {
            ops: vec![watch, StdinOp::SignalGroup { id, sig: sig_enum.as_str(), group: key }],
            events: Vec::new(),
            restart_recheck: true,
            ending_changed: true,
        }
    }

    /// Initiates a `TERM` or `KILL` signal request for a single process
    /// (`ProcMon.qml::request` for `endProcess`).
    pub fn request_process(&mut self, proc: &Proc, force: bool, now_ms: u64) -> TrackerOut {
        let key = proc_key(proc);
        let id = self.alloc_pending(&key);
        let sig_enum = if force { EndingSig::Kill } else { EndingSig::Term };
        let watch = self.mark(key, proc.name.clone(), sig_enum, now_ms);
        TrackerOut {
            ops: vec![watch, StdinOp::SignalTargets { id, sig: sig_enum.as_str(), targets: vec![(proc.pid, proc.start)] }],
            events: Vec::new(),
            restart_recheck: true,
            ending_changed: true,
        }
    }

    /// Processes a `{"ev": "signal", ...}` reply (`ProcMon.qml::answered`).
    pub fn answered(&mut self, reply: &SignalReply) -> TrackerOut {
        let mut out = TrackerOut::default();
        let Some(key) = self.pending.remove(&reply.id) else {
            return out;
        };
        if !reply.sent.is_empty() {
            return out;
        }
        // Nothing was signalled: already gone, or refused/failed.
        let name = self.ending.remove(&key).map(|e| e.name).unwrap_or_default();
        out.ending_changed = true;
        out.ops.push(self.bump_watch());
        if !reply.gone.is_empty() && reply.denied.is_empty() && reply.protected.is_empty() {
            out.events.push(Event::Ended { key, name });
        } else {
            let why = if !reply.protected.is_empty() {
                "It keeps your session running".to_string()
            } else if !reply.denied.is_empty() {
                "It belongs to another user".to_string()
            } else {
                reply
                    .failed
                    .first()
                    .map(|f| f.error.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("It could not be signalled")
                    .to_string()
            };
            out.events.push(Event::Refused { key, name, why });
        }
        out
    }

    /// Reconciles `ending` against a fresh sample's `alive` list and `watchV`
    /// (`ProcMon.qml::reconcile`).
    ///
    /// Entries whose watch version `v` exceeds `watch_v` were added after this
    /// sample was taken and are skipped. Targets not in `alive` (and with no
    /// signal request still in flight) are removed and emit [`Event::Ended`];
    /// targets still alive more than [`STUCK_AFTER_MS`] after their last step
    /// are marked `stuck`.
    pub fn reconcile(&mut self, alive: Vec<String>, watch_v: u64, now_ms: u64) -> TrackerOut {
        self.alive = alive;
        self.seen_v = watch_v;
        let mut out = TrackerOut::default();
        if self.ending.is_empty() {
            return out;
        }
        let live: HashSet<&str> = self.alive.iter().map(String::as_str).collect();
        let keys: Vec<String> = self.ending.keys().cloned().collect();
        let mut changed = false;
        for k in keys {
            let Some(entry) = self.ending.get(&k) else {
                continue;
            };
            if self.seen_v < entry.v {
                // Sample was taken before procmon.py processed the watch containing this key.
                continue;
            }
            let target = target_of(&k);
            let is_pending = self.pending.values().any(|v| v == &k);
            if !live.contains(target) && !is_pending {
                if let Some(removed) = self.ending.remove(&k) {
                    changed = true;
                    out.events.push(Event::Ended { key: k, name: removed.name });
                }
            } else if !entry.stuck
                && now_ms.saturating_sub(entry.at) > STUCK_AFTER_MS
                && let Some(e) = self.ending.get_mut(&k)
            {
                e.stuck = true;
                changed = true;
            }
        }
        if changed {
            out.ending_changed = true;
            out.ops.push(self.bump_watch());
        }
        out
    }

    fn alloc_pending(&mut self, key: &str) -> u64 {
        self.req_id += 1;
        let id = self.req_id;
        self.pending.insert(id, key.to_string());
        id
    }

    fn mark(&mut self, key: String, name: String, sig: EndingSig, now_ms: u64) -> StdinOp {
        // `v` is the watch version that will include this entry once `bump_watch` runs immediately below.
        let v = self.watch_v + 1;
        self.ending.insert(key, EndingEntry { sig, at: now_ms, name, stuck: false, v });
        self.bump_watch()
    }

    fn bump_watch(&mut self) -> StdinOp {
        self.watch_v += 1;
        let targets: Vec<(u32, u64)> = self.ending.keys().filter_map(|k| parse_target(k)).collect();
        StdinOp::Watch { v: self.watch_v, targets }
    }
}
