//! What the table shows: tabs and their columns, and the rows of the last
//! reading, sorted, searched, opened and selected. No drawing here.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_shell_core::procmon::GroupKind;
use lume_shell_core::proctable::{Group, Guard, Id, Interface, Link, Look, Process, Sample, Usage};

use crate::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Cpu,
    Memory,
    Energy,
    Disk,
    Network,
    Gpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Cpu,
    Time,
    Threads,
    Wakeups,
    Pid,
    User,
    Memory,
    Swap,
    GpuMemory,
    Impact,
    Gpu,
    Awake,
    Written,
    Read,
    Device,
    Address,
    Status,
    Speed,
    Sent,
    Received,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    pub field: Field,
    pub title: &'static str,
    pub width: f32,
}

const fn col(field: Field, title: &'static str, width: f32) -> Column {
    Column { field, title, width }
}

const PID: Column = col(Field::Pid, "PID", 82.0);
const USER: Column = col(Field::User, "User", 104.0);

impl Field {
    /// Numbers stand at the right of their column, and sort from the highest.
    pub fn numeric(self) -> bool {
        !matches!(self, Field::Name | Field::User | Field::Awake | Field::Device | Field::Address | Field::Status)
    }

    /// What a title does not say.
    pub fn note(self) -> Option<&'static str> {
        match self {
            Field::Cpu => Some("Percent of one core"),
            Field::Wakeups => Some("Of each process's main thread"),
            Field::Impact => Some("An estimate from CPU, GPU and wake-ups"),
            Field::Memory => Some("Private memory: what quitting frees"),
            _ => None,
        }
    }
}

impl Tab {
    pub const ALL: [Tab; 6] = [Tab::Cpu, Tab::Memory, Tab::Energy, Tab::Disk, Tab::Network, Tab::Gpu];

    pub fn label(self) -> &'static str {
        ["CPU", "Memory", "Energy", "Disk", "Network", "GPU"][self as usize]
    }

    pub fn next(self, by: isize) -> Tab {
        Tab::ALL[(self as isize + by).rem_euclid(Tab::ALL.len() as isize) as usize]
    }

    /// The name's column takes the room these leave.
    pub fn columns(self) -> &'static [Column] {
        const CPU: [Column; 6] = [
            col(Field::Cpu, "% CPU", 82.0),
            col(Field::Time, "CPU Time", 100.0),
            col(Field::Threads, "Threads", 80.0),
            col(Field::Wakeups, "Wake-ups/s", 92.0),
            PID,
            USER,
        ];
        const MEMORY: [Column; 6] = [
            col(Field::Memory, "Memory", 92.0),
            col(Field::Swap, "Swap", 92.0),
            col(Field::GpuMemory, "GPU Memory", 100.0),
            col(Field::Threads, "Threads", 80.0),
            PID,
            USER,
        ];
        const ENERGY: [Column; 5] = [
            col(Field::Impact, "Est. Impact", 100.0),
            col(Field::Gpu, "% GPU", 80.0),
            col(Field::Wakeups, "Wake-ups/s", 92.0),
            col(Field::Awake, "Preventing Sleep", 122.0),
            USER,
        ];
        const DISK: [Column; 4] =
            [col(Field::Written, "Bytes Written", 108.0), col(Field::Read, "Bytes Read", 108.0), PID, USER];
        const NETWORK: [Column; 6] = [
            col(Field::Device, "Interface", 130.0),
            col(Field::Address, "Address", 126.0),
            col(Field::Status, "Status", 116.0),
            col(Field::Speed, "Link", 92.0),
            col(Field::Sent, "Sent", 92.0),
            col(Field::Received, "Received", 92.0),
        ];
        const GPU: [Column; 5] = [
            col(Field::Gpu, "% GPU", 80.0),
            col(Field::GpuMemory, "GPU Memory", 104.0),
            col(Field::Cpu, "% CPU", 80.0),
            PID,
            USER,
        ];
        match self {
            Tab::Cpu => &CPU,
            Tab::Memory => &MEMORY,
            Tab::Energy => &ENERGY,
            Tab::Disk => &DISK,
            Tab::Network => &NETWORK,
            Tab::Gpu => &GPU,
        }
    }

    fn first_order(self) -> (Field, bool) {
        (if self == Tab::Network { Field::Received } else { self.columns()[0].field }, true)
    }

    /// What it needs read.
    pub fn look(self) -> Look {
        Look {
            processes: self != Tab::Network,
            memory: matches!(self, Tab::Cpu | Tab::Memory | Tab::Energy),
            gpu: matches!(self, Tab::Memory | Tab::Energy | Tab::Gpu),
            disk: self == Tab::Disk,
            network: self == Tab::Network,
            fans: self == Tab::Energy,
        }
    }
}

/// Which processes there are, under the title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    Applications,
    All,
    Mine,
}

impl Scope {
    pub const ALL: [Scope; 3] = [Scope::Applications, Scope::All, Scope::Mine];

    pub fn label(self) -> &'static str {
        ["Applications", "All Processes", "My Processes"][self as usize]
    }
}

/// A row across readings.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    App(Arc<str>),
    Process(Id),
    Interface(Arc<str>),
}

/// What stands before a name.
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    /// A process within its app.
    None,
    /// An app's icon, or its kind's while there is none.
    App(Option<Arc<str>>, GroupKind),
    Link(Link),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: Key,
    pub name: Arc<str>,
    pub mark: Mark,
    /// How many processes an app has, from two.
    pub count: Option<String>,
    /// An app with more than one process opens.
    pub open: Option<bool>,
    /// One text for each of the tab's columns.
    pub cells: Vec<String>,
    /// It ended while the order was held.
    pub gone: bool,
}

impl Row {
    /// It stands under its app.
    pub fn child(&self) -> bool {
        self.mark == Mark::None
    }
}

/// How long after the last scroll the rows keep their places.
const HOLD: Duration = Duration::from_millis(700);
/// How much of a new impact shows at once: one reading alone jumps about.
const IMPACT_STEP: f32 = 0.4;

#[derive(Debug, Default)]
pub struct Table {
    pub tab: Tab,
    pub scope: Scope,
    pub query: String,
    pub selected: Option<Key>,
    pub rows: Vec<Row>,
    pub sample: Arc<Sample>,
    /// Each tab's column and whether from the highest.
    orders: [Option<(Field, bool)>; 6],
    opened: HashSet<Arc<str>>,
    impact: HashMap<Id, f32>,
    /// The processes that keep the machine awake.
    /// None: not told yet, or it could not be.
    awake: Option<HashSet<u32>>,
    scrolled: Option<Instant>,
}

/// One thing in the table: what its columns say.
#[derive(Clone, Copy)]
struct Entry<'a> {
    name: &'a str,
    usage: &'a Usage,
    pid: u32,
    user: &'a str,
    impact: Option<f32>,
    awake: Option<bool>,
}

enum Value<'a> {
    Number(Option<f64>),
    Text(&'a str),
}

impl Value<'_> {
    fn cmp(&self, other: &Value<'_>) -> Ordering {
        match (self, other) {
            // What is not known is below everything known.
            (Value::Number(a), Value::Number(b)) => a.unwrap_or(-1.0).total_cmp(&b.unwrap_or(-1.0)),
            (Value::Text(a), Value::Text(b)) => compare(a, b),
            _ => Ordering::Equal,
        }
    }
}

/// As a person sorts names: capitals do not matter.
fn compare(a: &str, b: &str) -> Ordering {
    a.chars().flat_map(char::to_lowercase).cmp(b.chars().flat_map(char::to_lowercase)).then_with(|| a.cmp(b))
}

impl<'a> Entry<'a> {
    fn value(&self, field: Field) -> Value<'a> {
        let u = self.usage;
        let n = |v: Option<u64>| Value::Number(v.map(|v| v as f64));
        match field {
            Field::Name => Value::Text(self.name),
            Field::User => Value::Text(self.user),
            Field::Cpu => Value::Number(u.cpu.map(f64::from)),
            Field::Time => Value::Number(Some(u.cpu_time)),
            Field::Threads => Value::Number(Some(f64::from(u.threads))),
            Field::Wakeups => Value::Number(u.wakeups.map(f64::from)),
            Field::Pid => Value::Number(Some(f64::from(self.pid))),
            Field::Memory => n(u.memory),
            Field::Swap => n(u.swap),
            Field::GpuMemory => n(u.gpu_memory),
            Field::Impact => Value::Number(self.impact.map(f64::from)),
            Field::Gpu => Value::Number(u.gpu.map(f64::from)),
            Field::Awake => Value::Number(self.awake.map(|a| f64::from(u8::from(a)))),
            Field::Written => n(u.written),
            Field::Read => n(u.read),
            _ => Value::Number(None),
        }
    }

    fn text(&self, field: Field) -> String {
        let u = self.usage;
        match field {
            Field::Name => self.name.into(),
            Field::User => self.user.into(),
            Field::Cpu => fmt::or_none(u.cpu, fmt::tenth),
            Field::Time => fmt::time(u.cpu_time),
            Field::Threads => fmt::count(u.threads.into()),
            Field::Wakeups => fmt::or_none(u.wakeups, |v| fmt::count(v.round() as u64)),
            Field::Pid => {
                if self.pid == 0 {
                    fmt::NONE.into()
                } else {
                    self.pid.to_string()
                }
            }
            Field::Memory => fmt::or_none(u.memory, fmt::bytes),
            Field::Swap => fmt::or_none(u.swap, fmt::bytes),
            Field::GpuMemory => fmt::or_none(u.gpu_memory, fmt::bytes),
            Field::Impact => fmt::or_none(self.impact, fmt::tenth),
            Field::Gpu => fmt::or_none(u.gpu, fmt::tenth),
            Field::Awake => fmt::or_none(self.awake, |a| if a { "Yes" } else { "No" }.into()),
            Field::Written => fmt::or_none(u.written, fmt::bytes),
            Field::Read => fmt::or_none(u.read, fmt::bytes),
            _ => fmt::NONE.into(),
        }
    }

    fn cells(&self, tab: Tab) -> Vec<String> {
        tab.columns().iter().map(|c| self.text(c.field)).collect()
    }
}

fn link_value(i: &Interface, field: Field) -> Value<'_> {
    match field {
        Field::Name => Value::Text(i.link.label()),
        Field::Device => Value::Text(&i.device),
        Field::Address => Value::Text(i.address.as_deref().unwrap_or("")),
        Field::Status => Value::Text(link_status(i)),
        Field::Speed => Value::Number(i.speed.map(f64::from)),
        Field::Sent => Value::Number(Some(i.traffic.sent as f64)),
        Field::Received => Value::Number(Some(i.traffic.received as f64)),
        _ => Value::Number(None),
    }
}

fn link_status(i: &Interface) -> &'static str {
    if i.connected { "Connected" } else { "Not connected" }
}

fn link_cells(i: &Interface) -> Vec<String> {
    vec![
        i.device.clone(),
        i.address.clone().unwrap_or_else(|| fmt::NONE.into()),
        link_status(i).into(),
        fmt::or_none(i.speed, |s| format!("{s} Mb/s")),
        fmt::bytes(i.traffic.sent),
        fmt::bytes(i.traffic.received),
    ]
}

impl Table {
    pub fn order(&self) -> (Field, bool) {
        self.orders[self.tab as usize].unwrap_or_else(|| self.tab.first_order())
    }

    /// A title clicked: by it, and the other way around the second time.
    pub fn order_by(&mut self, field: Field) {
        let (now, down) = self.order();
        let down = if now == field { !down } else { field.numeric() };
        self.orders[self.tab as usize] = Some((field, down));
        self.rebuild();
    }

    pub fn set_tab(&mut self, tab: Tab) {
        if (tab == Tab::Network) != (self.tab == Tab::Network) {
            self.selected = None;
        }
        self.tab = tab;
        self.scrolled = None;
        self.rebuild();
    }

    pub fn set_scope(&mut self, scope: Scope) {
        self.scope = scope;
        self.selected = None;
        self.scrolled = None;
        self.rebuild();
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.rebuild();
    }

    /// Opens or closes an app.
    pub fn toggle(&mut self, key: &Key) {
        let Key::App(name) = key else { return };
        if !self.opened.remove(name) {
            self.opened.insert(name.clone());
        }
        self.rebuild();
    }

    pub fn set_awake(&mut self, awake: Option<HashSet<u32>>) {
        if awake != self.awake {
            self.awake = awake;
            if self.tab == Tab::Energy {
                self.refresh();
            }
        }
    }

    /// Nobody looks for a while: what comes after it starts anew.
    pub fn forget_impact(&mut self) {
        self.impact.clear();
    }

    /// The numbers go; the tab, the scope, the orders and what is open stay.
    pub fn clear(&mut self) {
        self.sample = Arc::default();
        self.rows = Vec::new();
        self.impact = HashMap::new();
        self.awake = None;
        self.scrolled = None;
    }

    pub fn scrolled(&mut self, now: Instant) {
        self.scrolled = Some(now);
    }

    /// A new reading. The rows keep their places when `hold` or while they
    /// move: their numbers change, and what ended fades.
    pub fn take(&mut self, sample: Arc<Sample>, hold: bool, now: Instant) {
        self.sample = sample;
        if self.sample.look.processes {
            let before = std::mem::take(&mut self.impact);
            self.impact = self
                .sample
                .processes
                .iter()
                .filter_map(|p| {
                    let new = p.usage.impact()?;
                    Some((p.id, before.get(&p.id).map_or(new, |old| old + (new - old) * IMPACT_STEP)))
                })
                .collect();
        } else {
            self.forget_impact();
        }
        if hold || self.scrolled.is_some_and(|at| now.saturating_duration_since(at) < HOLD) {
            self.refresh();
        } else {
            self.rebuild();
        }
    }

    fn entry_of<'a>(&self, p: &'a Process) -> Entry<'a> {
        Entry {
            name: &p.name,
            usage: &p.usage,
            pid: p.id.pid,
            user: &p.user,
            impact: self.impact.get(&p.id).copied(),
            awake: self.awake.as_ref().map(|a| a.contains(&p.id.pid)),
        }
    }

    fn entry_of_app<'a>(&self, sample: &'a Sample, group: usize) -> Entry<'a> {
        let g = &sample.groups[group];
        let members = || g.members.iter().map(|i| &sample.processes[*i]);
        Entry {
            name: &g.name,
            usage: &g.usage,
            pid: if g.guard == Guard::Kernel { 0 } else { g.main.pid },
            user: &g.user,
            impact: members().filter_map(|p| self.impact.get(&p.id).copied()).reduce(|a, b| a + b),
            awake: self.awake.as_ref().map(|a| !a.is_empty() && members().any(|p| a.contains(&p.id.pid))),
        }
    }

    /// Whether the tab's rows were in the last reading: right after a tab
    /// changes they are of what the one before needed.
    pub fn is_ready(&self) -> bool {
        let look = self.sample.look;
        if self.tab == Tab::Network { look.network } else { look.processes }
    }

    pub fn rebuild(&mut self) {
        let sample = self.sample.clone();
        let query = self.query.trim().to_lowercase();
        let (field, down) = self.order();
        let turn = |o: Ordering| if down { o.reverse() } else { o };
        let tab = self.tab;
        let mut rows = Vec::new();
        if tab == Tab::Network {
            let mut list: Vec<&Interface> = sample
                .system
                .interfaces
                .iter()
                .filter(|i| query.is_empty() || has(i.link.label(), &query) || has(&i.device, &query))
                .collect();
            list.sort_by(|a, b| {
                turn(link_value(a, field).cmp(&link_value(b, field))).then_with(|| a.device.cmp(&b.device))
            });
            rows.extend(list.into_iter().map(|i| Row {
                key: Key::Interface(i.device.as_str().into()),
                name: i.link.label().into(),
                mark: Mark::Link(i.link),
                count: None,
                open: None,
                cells: link_cells(i),
                gone: false,
            }));
            self.rows = rows;
            return;
        }
        let by = |a: &Entry<'_>, b: &Entry<'_>| {
            turn(a.value(field).cmp(&b.value(field))).then_with(|| compare(a.name, b.name)).then_with(|| a.pid.cmp(&b.pid))
        };
        if self.scope == Scope::Applications {
            let mut list: Vec<(usize, Entry<'_>)> = (0..sample.groups.len())
                .filter(|g| {
                    let g = &sample.groups[*g];
                    query.is_empty()
                        || has(&g.name, &query)
                        || g.members.iter().any(|i| {
                            let p = &sample.processes[*i];
                            has(&p.name, &query) || p.id.pid.to_string() == query
                        })
                })
                .map(|g| (g, self.entry_of_app(&sample, g)))
                .collect();
            list.sort_by(|a, b| by(&a.1, &b.1));
            for (at, entry) in list {
                let g = &sample.groups[at];
                let many = g.members.len() > 1;
                let open = many.then(|| self.opened.contains(&g.name));
                rows.push(Row {
                    key: Key::App(g.name.clone()),
                    name: g.name.clone(),
                    mark: Mark::App(g.icon.clone(), g.kind),
                    count: many.then(|| fmt::count(g.members.len() as u64)),
                    open,
                    cells: entry.cells(tab),
                    gone: false,
                });
                if open == Some(true) {
                    let mut members: Vec<(&Process, Entry<'_>)> =
                        g.members.iter().map(|i| &sample.processes[*i]).map(|p| (p, self.entry_of(p))).collect();
                    members.sort_by(|a, b| by(&a.1, &b.1));
                    rows.extend(members.into_iter().map(|(p, e)| self.row_of(p, &e, Mark::None)));
                }
            }
        } else {
            let mut list: Vec<(&Process, Entry<'_>)> = sample
                .processes
                .iter()
                .filter(|p| self.scope == Scope::All || p.mine)
                .filter(|p| query.is_empty() || has(&p.name, &query) || p.id.pid.to_string() == query)
                .map(|p| (p, self.entry_of(p)))
                .collect();
            list.sort_by(|a, b| by(&a.1, &b.1));
            for (p, e) in list {
                let g = &sample.groups[p.group];
                rows.push(self.row_of(p, &e, Mark::App(g.icon.clone(), g.kind)));
            }
        }
        self.rows = rows;
    }

    fn row_of(&self, p: &Process, entry: &Entry<'_>, mark: Mark) -> Row {
        Row {
            key: Key::Process(p.id),
            name: p.name.clone(),
            mark,
            count: None,
            open: None,
            cells: entry.cells(self.tab),
            gone: false,
        }
    }

    /// The rows where they are, with the numbers of now.
    fn refresh(&mut self) {
        let sample = self.sample.clone();
        let tab = self.tab;
        if !self.is_ready() {
            return;
        }
        let processes: HashMap<Id, &Process> = sample.processes.iter().map(|p| (p.id, p)).collect();
        let groups: HashMap<&str, usize> = sample.groups.iter().enumerate().map(|(i, g)| (&*g.name, i)).collect();
        let mut rows = std::mem::take(&mut self.rows);
        for row in &mut rows {
            let cells = match &row.key {
                Key::App(name) => groups.get(&**name).map(|g| {
                    let n = sample.groups[*g].members.len();
                    row.count = (n > 1).then(|| fmt::count(n as u64));
                    self.entry_of_app(&sample, *g).cells(tab)
                }),
                Key::Process(id) => processes.get(id).map(|p| self.entry_of(p).cells(tab)),
                Key::Interface(device) => {
                    sample.system.interfaces.iter().find(|i| i.device == **device).map(link_cells)
                }
            };
            row.gone = cells.is_none();
            if let Some(cells) = cells {
                row.cells = cells;
            }
        }
        self.rows = rows;
    }

    pub fn selected_row(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        self.rows.iter().position(|r| r.key == *key)
    }

    /// The arrows: the next row, or the first there is.
    pub fn step(&mut self, by: isize) -> Option<usize> {
        let last = self.rows.len().checked_sub(1)?;
        let to = match self.selected_row() {
            Some(at) => at.saturating_add_signed(by).min(last),
            None if by < 0 => last,
            None => 0,
        };
        self.selected = Some(self.rows[to].key.clone());
        Some(to)
    }

    /// The selected process or app, with what a dialog needs of it. None when
    /// a search or a closed app hides it: nothing is done to what is not seen.
    pub fn target(&self) -> Option<Target> {
        let sample = &self.sample;
        match &self.rows[self.selected_row()?].key {
            Key::App(name) => {
                let at = sample.groups.iter().position(|g| g.name == *name)?;
                let g = &sample.groups[at];
                let e = self.entry_of_app(sample, at);
                let free: Vec<&Process> =
                    g.members.iter().map(|i| &sample.processes[*i]).filter(|p| p.guard.is_free()).collect();
                Some(Target {
                    key: Key::App(name.clone()),
                    name: name.clone(),
                    mark: Mark::App(g.icon.clone(), g.kind),
                    guard: g.guard.clone(),
                    ids: free.iter().map(|p| p.id).collect(),
                    others: others(g, sample),
                    roots: g.roots.iter().filter(|(_, guard)| guard.is_free()).map(|(id, _)| *id).collect(),
                    pid: e.pid,
                    user: g.user.clone(),
                    usage: g.usage,
                })
            }
            Key::Process(id) => {
                let p = sample.processes.iter().find(|p| p.id == *id)?;
                let g = &sample.groups[p.group];
                Some(Target {
                    key: Key::Process(*id),
                    name: p.name.clone(),
                    mark: Mark::App(g.icon.clone(), g.kind),
                    guard: p.guard.clone(),
                    ids: vec![*id],
                    others: Vec::new(),
                    roots: vec![*id],
                    pid: id.pid,
                    user: p.user.clone(),
                    usage: p.usage,
                })
            }
            Key::Interface(_) => None,
        }
    }
}

/// What a dialog is about, as it was when it opened.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub key: Key,
    pub name: Arc<str>,
    pub mark: Mark,
    pub guard: Guard,
    /// The processes of it that may quit.
    pub ids: Vec<Id>,
    /// The other programs that may end with it.
    pub others: Vec<Arc<str>>,
    /// Where they start: an app's trees, or the process itself.
    pub roots: Vec<Id>,
    /// 0: of many, or the kernel's.
    pub pid: u32,
    pub user: Arc<str>,
    pub usage: Usage,
}

/// The programs of an app that are not itself: what runs in it, in its trees
/// or as its jobs.
fn others(g: &Group, sample: &Sample) -> Vec<Arc<str>> {
    let members = || g.members.iter().map(|i| &sample.processes[*i]);
    let own = members().find(|p| p.id == g.main).and_then(|p| p.program.clone());
    let mut out: Vec<Arc<str>> = Vec::new();
    for name in members().filter_map(|p| p.program.as_ref()).chain(&g.jobs) {
        if Some(name) != own.as_ref() && *name != g.name && !out.contains(name) {
            out.push(name.clone());
        }
    }
    out
}

fn has(text: &str, query: &str) -> bool {
    text.to_lowercase().contains(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(pid: u32) -> Id {
        Id { pid, start: 7 }
    }

    /// Apps of `(name, [(pid, cpu)])`.
    fn sample(apps: &[(&str, &[(u32, f32)])]) -> Arc<Sample> {
        let mut out = Sample { look: Tab::Cpu.look(), ..Default::default() };
        for (name, processes) in apps {
            let mut g = Group {
                name: (*name).into(),
                icon: None,
                kind: GroupKind::App,
                main: id(processes[0].0),
                user: "me".into(),
                usage: Usage::default(),
                guard: Guard::Free,
                roots: vec![(id(processes[0].0), Guard::Free)],
                members: Vec::new(),
                jobs: Vec::new(),
            };
            for (pid, cpu) in *processes {
                let usage = Usage { cpu: Some(*cpu), ..Default::default() };
                g.usage += usage;
                g.members.push(out.processes.len());
                out.processes.push(Process {
                    id: id(*pid),
                    name: format!("{name}-{pid}").into(),
                    program: Some((*name).into()),
                    user: if *pid < 10 { "root" } else { "me" }.into(),
                    mine: *pid >= 10,
                    usage,
                    guard: Guard::Free,
                    group: out.groups.len(),
                });
            }
            out.groups.push(g);
        }
        Arc::new(out)
    }

    fn names(t: &Table) -> Vec<&str> {
        t.rows.iter().map(|r| &*r.name).collect()
    }

    fn table(apps: &[(&str, &[(u32, f32)])]) -> Table {
        let mut t = Table::default();
        t.take(sample(apps), false, Instant::now());
        t
    }

    #[test]
    fn apps_open_into_their_processes_in_the_same_order() {
        let mut t = table(&[("b", &[(10, 1.0), (11, 5.0)]), ("a", &[(12, 9.0)])]);
        assert_eq!(names(&t), ["a", "b"]);
        assert_eq!((t.rows[0].open, t.rows[1].open), (None, Some(false)));
        t.toggle(&Key::App("b".into()));
        assert_eq!(names(&t), ["a", "b", "b-11", "b-10"]);
        assert!(t.rows[2].child() && t.rows[1].count.as_deref() == Some("2"));
        t.order_by(Field::Cpu);
        assert_eq!(names(&t), ["b", "b-10", "b-11", "a"]);
        // A name starts from its first letter, a number from its highest.
        t.order_by(Field::Name);
        assert_eq!(names(&t), ["a", "b", "b-10", "b-11"]);
    }

    #[test]
    fn a_reading_moves_the_rows_and_the_selection_goes_with_its_own() {
        let mut t = table(&[("a", &[(10, 1.0)]), ("b", &[(11, 5.0)])]);
        t.selected = Some(Key::App("a".into()));
        assert_eq!(t.selected_row(), Some(1));
        t.take(sample(&[("a", &[(10, 9.0)]), ("b", &[(11, 5.0)])]), false, Instant::now());
        assert_eq!((names(&t), t.selected_row()), (vec!["a", "b"], Some(0)));
    }

    #[test]
    fn a_pid_given_again_is_another_process() {
        let mut t = table(&[("a", &[(10, 1.0)])]);
        t.set_scope(Scope::All);
        t.selected = Some(Key::Process(id(10)));
        assert!(t.target().is_some());
        let mut s = (*sample(&[("z", &[(10, 1.0)])])).clone();
        s.processes[0].id.start = 8;
        t.take(Arc::new(s), false, Instant::now());
        assert_eq!((t.selected_row(), t.target()), (None, None));
    }

    #[test]
    fn while_it_scrolls_the_rows_stay_and_what_ended_fades() {
        let mut t = table(&[("a", &[(10, 5.0)]), ("b", &[(11, 1.0)])]);
        let now = Instant::now();
        t.scrolled(now);
        let next = sample(&[("b", &[(11, 9.0)]), ("c", &[(12, 3.0)])]);
        t.take(next.clone(), false, now + Duration::from_millis(100));
        assert_eq!(names(&t), ["a", "b"]);
        assert!(t.rows[0].gone && !t.rows[1].gone);
        assert_eq!(t.rows[1].cells[0], "9.0");
        t.take(next, false, now + Duration::from_secs(2));
        assert_eq!(names(&t), ["b", "c"]);
    }

    #[test]
    fn a_search_finds_an_app_by_what_runs_in_it() {
        let mut t = table(&[("chrome", &[(10, 5.0), (11, 1.0)]), ("b", &[(12, 1.0)])]);
        t.set_query(" CHROME-11 ".into());
        assert_eq!(names(&t), ["chrome"]);
        t.set_query("12".into());
        assert_eq!(names(&t), ["b"]);
        t.set_query("zz".into());
        assert!(t.rows.is_empty());
        assert_eq!(t.step(1), None);
    }

    #[test]
    fn nothing_is_asked_of_a_row_that_is_not_seen() {
        let mut t = table(&[("editor", &[(10, 5.0), (11, 1.0)]), ("firefox", &[(12, 1.0)])]);
        t.selected = Some(Key::App("editor".into()));
        assert_eq!(t.target().unwrap().ids, [id(10), id(11)]);
        t.set_query("fire".into());
        assert_eq!(t.target(), None);
        t.set_query(String::new());
        assert!(t.target().is_some(), "it is seen again");
        t.toggle(&Key::App("editor".into()));
        t.selected = Some(Key::Process(id(11)));
        assert!(t.target().is_some());
        t.toggle(&Key::App("editor".into()));
        assert_eq!(t.target(), None);
    }

    #[test]
    fn a_closed_window_leaves_no_numbers() {
        let mut t = table(&[("a", &[(10, 5.0)])]);
        t.order_by(Field::Name);
        let order = t.order();
        t.clear();
        assert!(t.rows.is_empty() && t.sample.processes.is_empty() && t.impact.is_empty() && !t.is_ready());
        assert_eq!(t.order(), order);
    }

    #[test]
    fn a_rate_with_one_reading_is_a_dash() {
        let mut s = (*sample(&[("a", &[(10, 0.0)])])).clone();
        s.processes[0].usage.cpu = None;
        s.groups[0].usage.cpu = None;
        let mut t = Table::default();
        t.take(Arc::new(s), false, Instant::now());
        assert_eq!(t.rows[0].cells[0], "—");
        t.set_tab(Tab::Energy);
        assert_eq!(t.rows[0].cells[0], "—");
    }

    #[test]
    fn an_impact_of_before_is_in_none_of_after() {
        let mut t = table(&[("a", &[(10, 100.0)])]);
        assert!(!t.impact.is_empty());
        t.take(Arc::new(Sample { look: Tab::Network.look(), ..Default::default() }), false, Instant::now());
        assert!(t.impact.is_empty());
        t.take(sample(&[("a", &[(10, 10.0)])]), false, Instant::now());
        assert_eq!(t.impact[&id(10)], 9.0);
    }

    #[test]
    fn who_keeps_it_awake_is_a_dash_until_it_is_told() {
        let mut t = table(&[("a", &[(10, 1.0)])]);
        t.set_tab(Tab::Energy);
        let at = Tab::Energy.columns().iter().position(|c| c.field == Field::Awake).unwrap();
        assert_eq!(t.rows[0].cells[at], "—");
        t.set_awake(Some(HashSet::from([10])));
        assert_eq!(t.rows[0].cells[at], "Yes");
        t.set_awake(Some(HashSet::new()));
        assert_eq!(t.rows[0].cells[at], "No");
        t.set_awake(None);
        assert_eq!(t.rows[0].cells[at], "—");
    }

    #[test]
    fn what_may_end_with_an_app_is_told() {
        let mut s = (*sample(&[("Terminal", &[(10, 1.0), (11, 0.0), (12, 0.0), (13, 0.0)])])).clone();
        s.processes[1].program = None;
        s.processes[2].program = Some("Editor".into());
        s.processes[3].program = Some("Editor".into());
        s.groups[0].jobs = vec!["claude".into()];
        let mut t = Table::default();
        t.take(Arc::new(s), false, Instant::now());
        t.selected = Some(Key::App("Terminal".into()));
        assert_eq!(t.target().unwrap().others, ["Editor".into(), "claude".into()]);
    }

    #[test]
    fn the_scopes_are_apps_everyone_s_and_mine() {
        let mut t = table(&[("a", &[(3, 5.0), (10, 1.0)])]);
        t.set_scope(Scope::All);
        assert_eq!(names(&t), ["a-3", "a-10"]);
        t.set_scope(Scope::Mine);
        assert_eq!(names(&t), ["a-10"]);
    }

    #[test]
    fn the_arrows_stop_at_the_ends() {
        let mut t = table(&[("a", &[(10, 5.0)]), ("b", &[(11, 1.0)])]);
        assert_eq!([1, 1, 1, -1, -1].map(|d| t.step(d)), [Some(0), Some(1), Some(1), Some(0), Some(0)]);
    }

    #[test]
    fn what_cannot_be_read_is_a_dash_and_the_lowest() {
        let mut s = (*sample(&[("a", &[(10, 0.0)]), ("b", &[(11, 0.0)])])).clone();
        s.look = Tab::Disk.look();
        s.groups[1].usage.written = Some(0);
        let mut t = Table::default();
        t.set_tab(Tab::Disk);
        t.take(Arc::new(s), false, Instant::now());
        assert_eq!(names(&t), ["b", "a"]);
        assert_eq!((t.rows[0].cells[0].as_str(), t.rows[1].cells[0].as_str()), ("0 KB", "—"));
    }

    #[test]
    fn every_tab_fills_its_columns() {
        for tab in Tab::ALL {
            let mut s = (*sample(&[("a", &[(10, 0.0)])])).clone();
            s.look = tab.look();
            s.system.interfaces = vec![Interface { device: "wlan0".into(), ..Default::default() }];
            let mut t = Table::default();
            t.set_tab(tab);
            t.take(Arc::new(s), false, Instant::now());
            assert_eq!(t.rows.len(), 1, "{tab:?}");
            assert_eq!(t.rows[0].cells.len(), tab.columns().len(), "{tab:?}");
        }
        assert_eq!((Tab::Cpu.next(-1), Tab::Gpu.next(1)), (Tab::Gpu, Tab::Cpu));
    }
}
