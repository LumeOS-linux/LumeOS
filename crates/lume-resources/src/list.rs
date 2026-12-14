//! Pure list logic: EMA smoothing, search matching, tab ranking, hold-order
//! reconciliation, expanded process ordering, and row/button formatting
//! (port of `ResourcesView.qml`, `AppRow.qml`, `ProcRow.qml`, `EndButton.qml`).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use lume_shell_core::procmon::{
    self, EndingSig, Group, GroupKind, Proc, Snapshot, Step, Window, display_name, windows_of,
};

use crate::fmt::{self, MIB};

/// One of the four header tiles / ranking modes (`GlobalStates.resourcesTab`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Cpu,
    Memory,
    Heat,
    Gpu,
}

impl Tab {
    /// Section heading printed above the list (`ResourcesView.qml` line 581).
    pub fn list_heading(self) -> &'static str {
        match self {
            Self::Cpu => "Using the most CPU",
            Self::Memory => "Using the most memory",
            Self::Heat => "Heating it up (CPU and GPU)",
            Self::Gpu => "Using the most GPU",
        }
    }

    /// Steps forward (`+1`) or backward (`-1`) through the visible tabs.
    pub fn cycle(self, delta: i32, has_gpu: bool) -> Self {
        let tabs: &[Self] = if has_gpu {
            &[Self::Cpu, Self::Memory, Self::Heat, Self::Gpu]
        } else {
            &[Self::Cpu, Self::Memory, Self::Heat]
        };
        let pos = tabs.iter().position(|&t| t == self).unwrap_or(0) as i32;
        let len = tabs.len() as i32;
        let next = ((pos + delta) % len + len) % len;
        tabs[next as usize]
    }
}

/// One row in the app list (either live, or an ended leftover kept while held).
#[derive(Debug, Clone, PartialEq)]
pub struct RowEntry {
    pub group: Group,
    pub gone: bool,
}

/// One process row inside an expanded app drawer.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcEntry {
    pub proc: Proc,
    pub gone: bool,
}

/// Exponential moving average (`0.45 * cur + 0.55 * prev`) for per-group CPU
/// and GPU shares so rows swap for sustained changes, not one-sample spikes
/// (`ResourcesView.qml::smooth`).
#[derive(Debug, Clone, Default)]
pub struct Smoother {
    cpu: HashMap<String, f64>,
    gpu: HashMap<String, f64>,
}

impl Smoother {
    pub fn clear(&mut self) {
        self.cpu.clear();
        self.gpu.clear();
    }

    pub fn update(&mut self, groups: &[Group]) {
        let mut next_cpu = HashMap::with_capacity(groups.len());
        let mut next_gpu = HashMap::with_capacity(groups.len());
        for g in groups {
            let cur_cpu = finite(g.cpu);
            let cur_gpu = finite(g.gpu);
            let sc = match self.cpu.get(&g.key) {
                Some(&prev) => 0.45 * cur_cpu + 0.55 * prev,
                None => cur_cpu,
            };
            let sg = match self.gpu.get(&g.key) {
                Some(&prev) => 0.45 * cur_gpu + 0.55 * prev,
                None => cur_gpu,
            };
            next_cpu.insert(g.key.clone(), sc);
            next_gpu.insert(g.key.clone(), sg);
        }
        self.cpu = next_cpu;
        self.gpu = next_gpu;
    }

    pub fn cpu_of(&self, entry: &RowEntry) -> f64 {
        if entry.gone {
            finite(entry.group.cpu)
        } else {
            self.cpu.get(&entry.group.key).copied().unwrap_or_else(|| finite(entry.group.cpu))
        }
    }

    pub fn gpu_of(&self, entry: &RowEntry) -> f64 {
        if entry.gone {
            finite(entry.group.gpu)
        } else {
            self.gpu.get(&entry.group.key).copied().unwrap_or_else(|| finite(entry.group.gpu))
        }
    }
}

/// Tab ranking score (`ResourcesView.qml::score`).
pub fn score(entry: &RowEntry, tab: Tab, smoother: &Smoother) -> f64 {
    match tab {
        Tab::Memory => entry.group.mem as f64,
        Tab::Heat => smoother.cpu_of(entry) + 0.6 * smoother.gpu_of(entry),
        Tab::Gpu => smoother.gpu_of(entry),
        Tab::Cpu => smoother.cpu_of(entry),
    }
}

/// Comparator for app rows: score desc, memory desc, key asc (`ResourcesView.qml` line 180).
pub fn cmp_rows(a: &RowEntry, b: &RowEntry, tab: Tab, smoother: &Smoother) -> Ordering {
    let sa = finite(score(a, tab, smoother));
    let sb = finite(score(b, tab, smoother));
    sb.total_cmp(&sa)
        .then_with(|| b.group.mem.cmp(&a.group.mem))
        .then_with(|| a.group.key.cmp(&b.group.key))
}

/// Matches a group against a trimmed, lowercased search query (`ResourcesView.qml::matches`):
/// group name, desktop display name, app id, root launcher name, omitted process names,
/// window titles, child process names/comms, and PID prefixes. Deliberately ignores `unit`
/// (cgroup name), so searching `"kitty"` does not match every terminal job.
pub fn matches_query(group: &Group, query_lower: &str, windows: &[Window]) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let disp = display_name(group, windows);
    matches_query_with(group, query_lower, windows, &disp)
}

/// Pure testable core of [`matches_query`] taking an explicit desktop `disp_name`.
pub fn matches_query_with(group: &Group, query_lower: &str, windows: &[Window], disp_name: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    // Single combined string matches QML's space-joined haystack so multi-word
    // queries spanning name + appId/names also match.
    let hay = format!(
        "{} {} {} {} {}",
        group.name, disp_name, group.app_id, group.root_name, group.names
    )
    .to_lowercase();
    if hay.contains(query_lower) {
        return true;
    }
    // Window titles of this group (including a terminal job's host window title).
    for w in windows_of(group, windows) {
        if w.title.to_lowercase().contains(query_lower) {
            return true;
        }
    }
    // Listed child process names and comms.
    for p in &group.procs {
        let phay = format!("{} {}", p.name, p.comm).to_lowercase();
        if phay.contains(query_lower) {
            return true;
        }
    }
    // Numeric query matches any PID prefix in the group.
    if query_lower.bytes().all(|b| b.is_ascii_digit()) {
        if group.root_pid > 0 && group.root_pid.to_string().starts_with(query_lower) {
            return true;
        }
        if group.pids.iter().any(|pid| pid.to_string().starts_with(query_lower)) {
            return true;
        }
        if group.procs.iter().any(|p| p.pid.to_string().starts_with(query_lower)) {
            return true;
        }
    }
    false
}

/// Rebuilds the displayed app row list from `snap` while respecting hold-order
/// semantics (`ResourcesView.qml::rebuild`):
/// - When `resort || !holding || prev.is_empty()`: filters by `query_lower` and sorts fresh.
/// - While held: keeps existing rows in place with updated values, retains `gone` leftovers,
///   keeps still-running rows that stopped matching the search until release, marks vanished
///   rows `gone` ONLY when `snap.full` is true, and appends newly matching rows sorted at the end.
#[allow(clippy::too_many_arguments)]
pub fn rebuild_entries(
    prev: &[RowEntry],
    snap: &Snapshot,
    windows: &[Window],
    query_lower: &str,
    tab: Tab,
    smoother: &Smoother,
    holding: bool,
    resort: bool,
) -> Vec<RowEntry> {
    rebuild_entries_with(prev, snap, windows, query_lower, tab, smoother, holding, resort, |g, q, w| {
        matches_query(g, q, w)
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rebuild_entries_with<F>(
    prev: &[RowEntry],
    snap: &Snapshot,
    windows: &[Window],
    query_lower: &str,
    tab: Tab,
    smoother: &Smoother,
    holding: bool,
    resort: bool,
    matcher: F,
) -> Vec<RowEntry>
where
    F: Fn(&Group, &str, &[Window]) -> bool,
{
    let mut matched: Vec<RowEntry> = snap
        .groups
        .iter()
        .filter(|g| matcher(g, query_lower, windows))
        .map(|g| RowEntry { group: g.clone(), gone: false })
        .collect();

    if resort || !holding || prev.is_empty() {
        matched.sort_by(|a, b| cmp_rows(a, b, tab, smoother));
        return matched;
    }

    let all: HashMap<&str, &Group> = snap.groups.iter().map(|g| (g.key.as_str(), g)).collect();
    let mut by_key: HashMap<String, RowEntry> =
        matched.into_iter().map(|e| (e.group.key.clone(), e)).collect();

    let mut out = Vec::with_capacity(prev.len() + by_key.len());
    for e in prev {
        if let Some(fresh) = by_key.remove(&e.group.key) {
            out.push(fresh);
        } else if e.gone {
            out.push(e.clone());
        } else if let Some(&running) = all.get(e.group.key.as_str()) {
            // Still running, stopped matching search: stays in place until release.
            out.push(RowEntry { group: running.clone(), gone: false });
        } else if !snap.full {
            // Not in this top-N sample: keep as drawn without falsely declaring it ended.
            out.push(e.clone());
        } else {
            out.push(RowEntry { group: e.group.clone(), gone: true });
        }
    }

    let mut newcomers: Vec<RowEntry> = by_key.into_values().collect();
    newcomers.sort_by(|a, b| cmp_rows(a, b, tab, smoother));
    out.extend(newcomers);
    out
}

/// Comparator for expanded process rows: memory in rounded 8 MiB steps desc, then PID asc
/// (`AppRow.qml::procOrder`).
pub fn cmp_procs(a: &Proc, b: &Proc) -> Ordering {
    const STEP: f64 = 8_388_608.0; // 8 MiB
    let ba = (a.mem as f64 / STEP).round() as i64;
    let bb = (b.mem as f64 / STEP).round() as i64;
    bb.cmp(&ba).then_with(|| a.pid.cmp(&b.pid))
}

/// Reconciles the process list inside an expanded app row (`AppRow.qml::syncProcs`).
/// While `proc_hold` is true, existing rows stay in place (updating values or marking
/// exited user processes as `gone`) and newly appearing processes wait for release.
pub fn sync_proc_rows(
    prev: &[ProcEntry],
    entry: Option<&RowEntry>,
    proc_hold: bool,
    resort: bool,
) -> Vec<ProcEntry> {
    let Some(entry) = entry else {
        return Vec::new();
    };
    let fresh = &entry.group.procs;
    if resort || !proc_hold || prev.is_empty() {
        let mut sorted: Vec<ProcEntry> = fresh.iter().cloned().map(|p| ProcEntry { proc: p, gone: false }).collect();
        sorted.sort_by(|a, b| cmp_procs(&a.proc, &b.proc));
        return sorted;
    }

    let by_pid: HashMap<u32, &Proc> = fresh.iter().map(|p| (p.pid, p)).collect();
    let running: HashSet<u32> = entry.group.pids.iter().copied().collect();
    let mut out = Vec::with_capacity(prev.len());
    for p in prev {
        if let Some(&updated) = by_pid.get(&p.proc.pid) {
            out.push(ProcEntry { proc: updated.clone(), gone: false });
        } else if p.gone || entry.gone || !p.proc.mine || running.contains(&p.proc.pid) {
            // Already gone, group gone, foreign process, or still running outside top-N: keep as drawn.
            out.push(p.clone());
        } else {
            out.push(ProcEntry { proc: p.proc.clone(), gone: true });
        }
    }
    out
}

/// Denominator for row share bars (`ResourcesView.qml::scaleMax`).
pub fn scale_max(entries: &[RowEntry], tab: Tab, smoother: &Smoother) -> f64 {
    let mut max_val = 0.0_f64;
    for e in entries {
        if !e.gone {
            max_val = max_val.max(score(e, tab, smoother));
        }
    }
    let floor = if tab == Tab::Memory { 512.0 * MIB as f64 } else { 0.10 };
    max_val.max(floor)
}

/// Relative bar fill `0..=1` for `entry` against `scale_max` (`ResourcesView.qml::shareOf`).
pub fn share_of(entry: &RowEntry, tab: Tab, smoother: &Smoother, max_val: f64) -> f64 {
    if max_val <= 0.0 {
        return 0.0;
    }
    (score(entry, tab, smoother) / max_val).clamp(0.0, 1.0)
}

/// Row bar severity level `0..=3` (`ResourcesView.qml::levelOf`).
pub fn level_of(entry: &RowEntry, tab: Tab, smoother: &Smoother, mem_total: u64) -> u8 {
    if entry.gone {
        return 0;
    }
    if tab == Tab::Memory {
        let total = mem_total.max(1) as f64;
        fmt::level(entry.group.mem as f64 / total * 100.0, [6.0, 15.0, 30.0])
    } else {
        fmt::level(score(entry, tab, smoother) * 100.0, [5.0, 20.0, 40.0])
    }
}

/// Right-hand primary metric printed on an app row (`ResourcesView.qml::valueText`).
pub fn value_text(entry: &RowEntry, tab: Tab, smoother: &Smoother) -> String {
    match tab {
        Tab::Memory => fmt::bytes(entry.group.mem),
        Tab::Gpu => fmt::pct(smoother.gpu_of(entry)),
        Tab::Cpu | Tab::Heat => fmt::pct(smoother.cpu_of(entry)),
    }
}

/// Secondary line printed beneath an app row's name (`AppRow.qml::subtitle`).
pub fn row_subtitle(
    entry: &RowEntry,
    snap: &Snapshot,
    windows: &[Window],
    tab: Tab,
    smoother: &Smoother,
) -> String {
    if entry.gone {
        return "Ended".to_string();
    }
    if let Some(ending) = snap.ending.get(&entry.group.key) {
        return if ending.stuck {
            if ending.sig == EndingSig::Close {
                "Still running after closing its windows"
            } else {
                "Still running"
            }
        } else {
            match ending.sig {
                EndingSig::Close => "Closing its windows…",
                EndingSig::Kill => "Force quitting…",
                EndingSig::Term => "Quitting…",
            }
        }
        .to_string();
    }
    let g = &entry.group;
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if !g.killable {
        if !g.reason.is_empty() {
            parts.push(g.reason.clone());
        }
    } else {
        let wins = windows_of(g, windows);
        let job_title = if g.kind == GroupKind::Job {
            wins.first().map(|w| w.title.as_str()).filter(|t| !t.is_empty())
        } else {
            None
        };
        if let Some(title) = job_title {
            parts.push(title.to_string());
        } else if g.kind == GroupKind::Service {
            parts.push("Service".to_string());
        }
        if g.count > 1 {
            parts.push(fmt::plural(u64::from(g.count), "process", "processes"));
        }
    }
    match tab {
        Tab::Memory => parts.push(format!("{} CPU", fmt::pct(smoother.cpu_of(entry)))),
        Tab::Heat if smoother.gpu_of(entry) >= 0.01 => {
            parts.push(format!("GPU {}", fmt::pct(smoother.gpu_of(entry))))
        }
        _ => parts.push(fmt::bytes(g.mem)),
    }
    parts.join(" · ")
}

/// Label for `EndButton` when expanded into a confirmation or escalation pill
/// (`EndButton.qml::label`).
pub fn end_button_label(step: Option<Step>, armed: bool) -> &'static str {
    match (armed, step) {
        (true, Some(Step::Close)) => "Close app?",
        (true, Some(Step::Term)) => "Quit?",
        (true, Some(Step::Kill)) => "Force quit?",
        (false, Some(Step::Kill)) => "Force quit",
        _ => "Quit",
    }
}

/// Checks if a single process inside an expanded app row can be ended (`ProcRow.qml::canEnd`).
pub fn can_end_proc(proc: &Proc, proc_gone: bool, group: &Group, group_gone: bool) -> bool {
    proc.mine && !proc.protected && !group_gone && !proc_gone && group.killable
}

/// Resolves the ending key of `group` or a process within `entries` to verify whether
/// an armed key is still endable (`AppRow.qml::endable` / `ProcRow.qml::canEnd`).
pub fn is_target_endable(target: &str, entries: &[RowEntry], proc_rows: &[ProcEntry], expanded_key: Option<&str>) -> bool {
    if target.starts_with("p:") {
        let Some(exp_key) = expanded_key else { return false };
        let Some(entry) = entries.iter().find(|e| e.group.key == exp_key) else { return false };
        proc_rows
            .iter()
            .find(|p| procmon::proc_key(&p.proc) == target)
            .is_some_and(|p| can_end_proc(&p.proc, p.gone, &entry.group, entry.gone))
    } else {
        entries
            .iter()
            .find(|e| e.group.key == target)
            .is_some_and(|e| !e.gone && e.group.killable)
    }
}

fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use lume_shell_core::procmon::EndingEntry;

    use super::*;

    fn group(key: &str, name: &str, cpu: f64, mem: u64) -> Group {
        Group {
            key: key.into(),
            name: name.into(),
            kind: GroupKind::App,
            cpu,
            mem,
            ram: mem,
            killable: true,
            count: 1,
            threads: 2,
            ..Default::default()
        }
    }

    #[test]
    fn smoother_applies_ema_and_drops_vanished_keys() {
        let mut s = Smoother::default();
        let g1 = group("1:1", "A", 0.40, 100);
        let g2 = group("2:1", "B", 0.20, 100);
        s.update(&[g1.clone(), g2]);
        assert!((s.cpu_of(&RowEntry { group: g1.clone(), gone: false }) - 0.40).abs() < 1e-9);

        let g1_next = group("1:1", "A", 0.80, 100);
        s.update(&[g1_next.clone()]);
        // 0.45 * 0.80 + 0.55 * 0.40 = 0.36 + 0.22 = 0.58
        assert!((s.cpu_of(&RowEntry { group: g1_next.clone(), gone: false }) - 0.58).abs() < 1e-9);
        // Gone entry returns its own frozen cpu field.
        assert!((s.cpu_of(&RowEntry { group: g1, gone: true }) - 0.40).abs() < 1e-9);
    }

    #[test]
    fn search_matches_names_titles_procs_and_pids_but_not_unit() {
        let mut g = group("5100:1", "claude", 0.1, 200 * MIB);
        g.kind = GroupKind::Job;
        g.host = 5000;
        g.unit = "app-kitty-5000.scope".into();
        g.root_pid = 5100;
        g.root_name = "node".into();
        g.pids = vec![5100, 5105];
        g.names = "helper_worker".into();
        g.procs = vec![Proc { pid: 5105, start: 2, name: "Worker".into(), comm: "uv".into(), ..Default::default() }];

        let wins = vec![Window { address: "0x1".into(), pid: 5000, class: "kitty".into(), title: "Fix build".into() }];

        assert!(matches_query_with(&g, "", &wins, "claude"));
        assert!(matches_query_with(&g, "claud", &wins, "claude"));
        assert!(matches_query_with(&g, "node", &wins, "claude"));
        assert!(matches_query_with(&g, "helper_work", &wins, "claude"));
        assert!(matches_query_with(&g, "fix build", &wins, "claude"));
        assert!(matches_query_with(&g, "worker", &wins, "claude"));
        assert!(matches_query_with(&g, "uv", &wins, "claude"));
        assert!(matches_query_with(&g, "510", &wins, "claude"));
        assert!(matches_query_with(&g, "5105", &wins, "claude"));
        // Cgroup unit must NOT match (searching "kitty" must not match terminal jobs).
        assert!(!matches_query_with(&g, "kitty", &wins, "claude"));
        assert!(!matches_query_with(&g, "9999", &wins, "claude"));
    }

    #[test]
    fn tab_sorting_and_tiebreakers() {
        let mut a = group("a:1", "A", 0.20, 200 * MIB);
        a.gpu = 0.05;
        let mut b = group("b:1", "B", 0.10, 800 * MIB);
        b.gpu = 0.50;
        let mut c = group("c:1", "C", 0.10, 400 * MIB);
        c.gpu = 0.0;

        let snap = Snapshot { ready: true, full: true, groups: vec![a, b, c], ..Default::default() };
        let mut s = Smoother::default();
        s.update(&snap.groups);

        // CPU: A (0.20) > B (0.10, 800 MiB) > C (0.10, 400 MiB)
        let cpu = rebuild_entries_with(&[], &snap, &[], "", Tab::Cpu, &s, false, true, |_, _, _| true);
        let keys: Vec<&str> = cpu.iter().map(|e| e.group.key.as_str()).collect();
        assert_eq!(keys, vec!["a:1", "b:1", "c:1"]);

        // Memory: B (800) > C (400) > A (200)
        let mem = rebuild_entries_with(&[], &snap, &[], "", Tab::Memory, &s, false, true, |_, _, _| true);
        let keys: Vec<&str> = mem.iter().map(|e| e.group.key.as_str()).collect();
        assert_eq!(keys, vec!["b:1", "c:1", "a:1"]);

        // GPU: B (0.50) > A (0.05) > C (0.0)
        let gpu = rebuild_entries_with(&[], &snap, &[], "", Tab::Gpu, &s, false, true, |_, _, _| true);
        let keys: Vec<&str> = gpu.iter().map(|e| e.group.key.as_str()).collect();
        assert_eq!(keys, vec!["b:1", "a:1", "c:1"]);

        // Heat (cpu + 0.6 * gpu): B (0.10 + 0.30 = 0.40) > A (0.20 + 0.03 = 0.23) > C (0.10)
        let heat = rebuild_entries_with(&[], &snap, &[], "", Tab::Heat, &s, false, true, |_, _, _| true);
        let keys: Vec<&str> = heat.iter().map(|e| e.group.key.as_str()).collect();
        assert_eq!(keys, vec!["b:1", "a:1", "c:1"]);
    }

    #[test]
    fn hold_order_keeps_positions_marks_gone_and_resorts_on_release() {
        let mut s = Smoother::default();
        let snap1 = Snapshot {
            ready: true,
            full: true,
            groups: vec![group("1:1", "Alpha", 0.50, 100 * MIB), group("2:1", "Beta", 0.10, 100 * MIB)],
            ..Default::default()
        };
        s.update(&snap1.groups);
        let rows1 = rebuild_entries_with(&[], &snap1, &[], "", Tab::Cpu, &s, false, true, |_, _, _| true);
        assert_eq!(rows1[0].group.key, "1:1");
        assert_eq!(rows1[1].group.key, "2:1");

        // While held: Beta spikes above Alpha, Alpha exits (full=true), Gamma arrives.
        let snap2 = Snapshot {
            ready: true,
            full: true,
            groups: vec![group("2:1", "Beta", 0.90, 100 * MIB), group("3:1", "Gamma", 0.80, 100 * MIB)],
            ..Default::default()
        };
        s.update(&snap2.groups);
        let held = rebuild_entries_with(&rows1, &snap2, &[], "", Tab::Cpu, &s, true, false, |_, _, _| true);
        assert_eq!(held.len(), 3);
        assert_eq!(held[0].group.key, "1:1");
        assert!(held[0].gone); // stayed in place, marked gone
        assert_eq!(held[1].group.key, "2:1");
        assert!(!held[1].gone);
        assert_eq!(held[2].group.key, "3:1"); // newcomer appended at bottom

        // When NOT full, a missing group is kept as-drawn (not marked gone).
        let snap_partial = Snapshot {
            ready: true,
            full: false,
            groups: vec![group("2:1", "Beta", 0.90, 100 * MIB)],
            ..Default::default()
        };
        let held_partial = rebuild_entries_with(&rows1, &snap_partial, &[], "", Tab::Cpu, &s, true, false, |_, _, _| true);
        assert_eq!(held_partial[0].group.key, "1:1");
        assert!(!held_partial[0].gone);

        // Release: drops gone Alpha, sorts Beta > Gamma.
        let released = rebuild_entries_with(&held, &snap2, &[], "", Tab::Cpu, &s, false, true, |_, _, _| true);
        let keys: Vec<&str> = released.iter().map(|e| e.group.key.as_str()).collect();
        assert_eq!(keys, vec!["3:1", "2:1"]); // Gamma smoothed 0.80 vs Beta smoothed 0.45*0.9+0.55*0.1=0.46
    }

    #[test]
    fn proc_rows_bucket_by_8_mib_and_hold_order() {
        let p1 = Proc { pid: 100, start: 1, name: "Main".into(), mem: 16 * MIB, mine: true, ..Default::default() };
        let p2 = Proc { pid: 50, start: 1, name: "Helper".into(), mem: 17 * MIB, mine: true, ..Default::default() };
        let p3 = Proc { pid: 200, start: 1, name: "Heavy".into(), mem: 40 * MIB, mine: true, ..Default::default() };
        let mut g = group("100:1", "App", 0.1, 73 * MIB);
        g.pids = vec![50, 100, 200];
        g.procs = vec![p1.clone(), p2.clone(), p3.clone()];

        let entry = RowEntry { group: g.clone(), gone: false };
        let rows = sync_proc_rows(&[], Some(&entry), false, true);
        // Heavy (40 MiB = bucket 5), then Helper (17 MiB = bucket 2, pid 50) before Main (16 MiB = bucket 2, pid 100).
        let pids: Vec<u32> = rows.iter().map(|r| r.proc.pid).collect();
        assert_eq!(pids, vec![200, 50, 100]);

        // Held: Heavy exits (removed from procs and pids), Main grows to 80 MiB, new PID 300 arrives.
        let mut g2 = g;
        g2.pids = vec![50, 100, 300];
        g2.procs = vec![
            Proc { pid: 100, mem: 80 * MIB, ..p1 },
            p2,
            Proc { pid: 300, start: 1, name: "New".into(), mem: 100 * MIB, mine: true, ..Default::default() },
        ];
        let entry2 = RowEntry { group: g2, gone: false };
        let held = sync_proc_rows(&rows, Some(&entry2), true, false);
        assert_eq!(held.len(), 3); // new proc waits for release
        assert_eq!(held[0].proc.pid, 200);
        assert!(held[0].gone);
        assert_eq!(held[1].proc.pid, 50);
        assert_eq!(held[2].proc.pid, 100);
        assert_eq!(held[2].proc.mem, 80 * MIB);

        // Release: drops gone 200, inserts 300 sorted to top.
        let released = sync_proc_rows(&held, Some(&entry2), false, true);
        let pids: Vec<u32> = released.iter().map(|r| r.proc.pid).collect();
        assert_eq!(pids, vec![300, 100, 50]);
    }

    #[test]
    fn subtitle_and_end_button_escalation_labels() {
        assert_eq!(end_button_label(Some(Step::Close), true), "Close app?");
        assert_eq!(end_button_label(Some(Step::Term), true), "Quit?");
        assert_eq!(end_button_label(Some(Step::Kill), true), "Force quit?");
        assert_eq!(end_button_label(Some(Step::Term), false), "Quit");
        assert_eq!(end_button_label(Some(Step::Kill), false), "Force quit");

        let g = group("1:1", "Demo", 0.1, 100 * MIB);
        let entry = RowEntry { group: g.clone(), gone: false };
        let s = Smoother::default();
        let mut snap = Snapshot::default();
        snap.ending.insert(
            "1:1".into(),
            EndingEntry { sig: EndingSig::Close, at: 0, name: "Demo".into(), stuck: false, v: 1 },
        );
        assert_eq!(row_subtitle(&entry, &snap, &[], Tab::Cpu, &s), "Closing its windows…");

        snap.ending.get_mut("1:1").unwrap().stuck = true;
        assert_eq!(
            row_subtitle(&entry, &snap, &[], Tab::Cpu, &s),
            "Still running after closing its windows"
        );

        let gone_entry = RowEntry { group: g, gone: true };
        assert_eq!(row_subtitle(&gone_entry, &snap, &[], Tab::Cpu, &s), "Ended");
    }

    #[test]
    fn tab_cycle_respects_has_gpu() {
        assert_eq!(Tab::Cpu.cycle(1, true), Tab::Memory);
        assert_eq!(Tab::Heat.cycle(1, true), Tab::Gpu);
        assert_eq!(Tab::Gpu.cycle(1, true), Tab::Cpu);
        assert_eq!(Tab::Cpu.cycle(-1, true), Tab::Gpu);

        assert_eq!(Tab::Heat.cycle(1, false), Tab::Cpu);
        assert_eq!(Tab::Cpu.cycle(-1, false), Tab::Heat);
    }
}
