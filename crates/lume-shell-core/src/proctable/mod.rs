//! Every process of the machine, in apps, with the numbers a table shows: what
//! the Monitor's window reads. The bar's island keeps its own sampler
//! ([`crate::procmon`], scripts/procmon.py), which is also the one that ends
//! processes; this one only reads.
//!
//! - It reads what is looked at: a column nobody sees costs nothing
//!   ([`Look`]). The machine's own numbers, a handful of small files, are read
//!   each time: their graphs go on under every tab.
//! - Paused it sleeps on its channel: no reading and no timer.
//! - What the kernel does not let this user read is `None`, never 0.

mod group;
mod machine;
mod names;
mod quit;
mod read;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

pub use machine::{Battery, Gpu, Interface, Link, System, sleep_blockers};
pub use quit::{What, quit};
pub use read::{Disk, Traffic};

use crate::procmon::GroupKind;
use group::Node;
use read::Reader;

/// Between two readings.
pub const INTERVAL: Duration = Duration::from_secs(2);
/// Between the first two: a rate needs a pair.
const FIRST: Duration = Duration::from_millis(400);
/// Kernel threads are read this many readings apart: a third of the
/// processes, and most of them asleep.
const KERNEL_EVERY: u64 = 4;
/// The processes are searched for open graphics cards in turns, this many
/// readings to go round. A new one is searched at once.
const CARD_TURNS: u32 = 10;
/// How long a process may still move to a unit of its own.
const SETTLING: f64 = 10.0;

/// One process, for good: a pid is given again, with another start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Id {
    pub pid: u32,
    /// Clock ticks after the boot.
    pub start: u64,
}

impl Id {
    /// As scripts/procmon.py names the group that starts at it.
    pub fn key(self) -> String {
        format!("{}:{}", self.pid, self.start)
    }

    /// Whether the pid is still this process, read now.
    pub fn is_running(self) -> bool {
        let mut reader = Reader::default();
        reader.of(self.pid, "stat").ok().and_then(read::stat).is_some_and(|s| s.start == self.start && !s.dead())
    }
}

/// What the window shows, and so what is worth reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    pub processes: bool,
    /// Private memory, swap and wake-ups.
    pub memory: bool,
    pub gpu: bool,
    pub disk: bool,
    pub network: bool,
    pub fans: bool,
}

/// The numbers of a process, or of an app: the sum of what is known.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// Percent of one core. None until there are two readings.
    pub cpu: Option<f32>,
    /// Seconds it has run, in all.
    pub cpu_time: f64,
    pub threads: u32,
    /// A second, of its first thread only.
    pub wakeups: Option<f32>,
    /// Private memory, what the graphics card has of the system's included.
    pub memory: Option<u64>,
    pub swap: Option<u64>,
    /// Percent of the busiest engine.
    pub gpu: Option<f32>,
    /// On the card and in the system's memory.
    pub gpu_memory: Option<u64>,
    /// Bytes from and to disks since it started.
    pub read: Option<u64>,
    pub written: Option<u64>,
}

fn sum<T: std::ops::Add<Output = T>>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, o: Self) {
        self.cpu = sum(self.cpu, o.cpu);
        self.cpu_time += o.cpu_time;
        self.threads += o.threads;
        self.wakeups = sum(self.wakeups, o.wakeups);
        self.memory = sum(self.memory, o.memory);
        self.swap = sum(self.swap, o.swap);
        self.gpu = sum(self.gpu, o.gpu).map(|g| g.min(100.0));
        self.gpu_memory = sum(self.gpu_memory, o.gpu_memory);
        self.read = sum(self.read, o.read);
        self.written = sum(self.written, o.written);
    }
}

impl Usage {
    /// How much of the battery it takes, next to the others. An estimate of
    /// ours: nothing in the machine measures a process's energy.
    pub fn impact(&self) -> Option<f32> {
        Some(self.cpu? * 0.9 + self.gpu.unwrap_or(0.0) * 1.2 + self.wakeups.unwrap_or(0.0).min(2000.0) / 90.0)
    }
}

/// Whether it may be asked to quit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Guard {
    #[default]
    Free,
    /// The session ends with it.
    Session,
    Kernel,
    /// Another user's.
    Foreign(Arc<str>),
}

impl Guard {
    pub fn is_free(&self) -> bool {
        *self == Guard::Free
    }

    /// Why not, in words.
    pub fn reason(&self) -> Option<String> {
        match self {
            Guard::Free => None,
            Guard::Session => Some("Keeps your session running".into()),
            Guard::Kernel => Some("Part of the kernel".into()),
            Guard::Foreign(user) => Some(format!("Owned by {user}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Process {
    pub id: Id,
    pub name: Arc<str>,
    /// Which program it is. None: it only serves another.
    pub program: Option<Arc<str>>,
    pub user: Arc<str>,
    pub mine: bool,
    pub usage: Usage,
    pub guard: Guard,
    /// Its app's place in [`Sample::groups`].
    pub group: usize,
}

/// One app: every process of it, under one name.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// What it is across readings.
    pub name: Arc<str>,
    /// Whose icon it has: an app id. None: its kind's.
    pub icon: Option<Arc<str>>,
    pub kind: GroupKind,
    /// The main one, for the columns that tell of one process.
    pub main: Id,
    pub user: Arc<str>,
    pub usage: Usage,
    /// Free when a part of it may quit.
    pub guard: Guard,
    /// Where each of its trees starts and whether that one may quit.
    pub roots: Vec<(Id, Guard)>,
    /// Places in [`Sample::processes`].
    pub members: Vec<usize>,
    /// The apps started from it that live as long as it does: a terminal's
    /// jobs.
    pub jobs: Vec<Arc<str>>,
}

/// One reading.
#[derive(Debug, Clone, Default)]
pub struct Sample {
    pub look: Look,
    pub processes: Vec<Process>,
    pub groups: Vec<Group>,
    pub system: System,
}

enum Ask {
    Look(Look),
    Paused(bool),
    Now,
}

/// A sampler that runs until this is dropped.
#[derive(Debug)]
pub struct Handle(Sender<Ask>);

impl Handle {
    /// What is looked at from now on. New columns have their numbers at once,
    /// the rates among them after a moment.
    pub fn look(&self, look: Look) {
        let _ = self.0.send(Ask::Look(look));
    }

    pub fn pause(&self, paused: bool) {
        let _ = self.0.send(Ask::Paused(paused));
    }

    /// Something has just changed: a process was ended.
    pub fn now(&self) {
        let _ = self.0.send(Ask::Now);
    }
}

/// Reads on a thread of its own and hands each reading to `out`, which says
/// whether anyone still listens.
pub fn start(look: Look, paused: bool, out: impl FnMut(Arc<Sample>) -> bool + Send + 'static) -> std::io::Result<Handle> {
    let (tx, rx) = channel();
    std::thread::Builder::new().name("proctable".into()).spawn(move || run(rx, look, paused, out))?;
    Ok(Handle(tx))
}

fn run(rx: Receiver<Ask>, mut look: Look, mut paused: bool, mut out: impl FnMut(Arc<Sample>) -> bool) {
    let mut sampler = Sampler::new();
    if !paused {
        sampler.sample(look);
    }
    let mut next = Instant::now() + FIRST;
    loop {
        let ask = if paused {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            rx.recv_timeout(next.saturating_duration_since(Instant::now()))
        };
        match ask {
            Ok(Ask::Look(new)) => {
                if look == new {
                    continue;
                }
                look = new;
                if paused {
                    continue;
                }
                if !out(Arc::new(sampler.sample(look))) {
                    return;
                }
                next = Instant::now() + FIRST;
            }
            Ok(Ask::Paused(to)) => {
                if std::mem::replace(&mut paused, to) && !to {
                    // The time away is no part of the next reading.
                    sampler.forget_rates();
                    sampler.sample(look);
                    next = Instant::now() + FIRST;
                }
            }
            Ok(Ask::Now) => next = Instant::now(),
            Err(RecvTimeoutError::Timeout) => {
                if !out(Arc::new(sampler.sample(look))) {
                    return;
                }
                next = Instant::now() + INTERVAL;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// What is kept of a process between two readings.
struct Known {
    comm: String,
    name: Arc<str>,
    /// Its executable's app, when the name says one.
    icon: Option<Arc<str>>,
    wrapper: bool,
    shell: bool,
    /// One of the session's.
    piece: bool,
    program: Option<Arc<str>>,
    /// The app its unit was made for, when it is that app: what an app left
    /// behind keeps its unit.
    app: Option<Arc<str>>,
    unit: Unit,
    uid: Option<u32>,
    kernel: bool,
    /// Its first half of a rate, and when.
    ticks: Option<(u64, f64)>,
    switches: Option<(u64, f64)>,
    /// Descriptors open on a graphics card. None: not looked for yet.
    cards: Option<Vec<u32>>,
    usage: Usage,
    /// What the graphics card has of the system's memory for it.
    gpu_shared: Option<u64>,
    /// Private memory when it was last read, whatever is looked at: the
    /// heaviest process names an app, and the same one under every tab.
    weight: u64,
    ppid: u32,
    seen: u64,
}

impl Known {
    /// Nothing is known of what it does on the graphics card.
    fn no_cards(&mut self) {
        (self.usage.gpu, self.usage.gpu_memory, self.gpu_shared) = (None, None, None);
    }
}

/// The systemd unit it runs in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Unit {
    name: String,
    /// Of the machine, not of a login.
    system: bool,
}

/// The two readings a rate is made of are kept here.
pub struct Sampler {
    reader: Reader,
    known: HashMap<Id, Known>,
    users: HashMap<u32, Arc<str>>,
    /// Nanoseconds by client and engine, and when.
    engines: HashMap<(u32, u64, String), (u64, f64)>,
    machine: machine::Machine,
    count: u64,
    me: u32,
    tick: f64,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        // SAFETY: plain questions to the C library.
        let (me, tick) = unsafe { (libc::getuid(), libc::sysconf(libc::_SC_CLK_TCK)) };
        Self {
            reader: Reader::default(),
            known: HashMap::new(),
            users: HashMap::new(),
            engines: HashMap::new(),
            machine: machine::Machine::new(),
            count: 0,
            me,
            tick: tick.max(1) as f64,
        }
    }

    /// What was read so far is half of no rate: nobody looked meanwhile.
    fn forget_rates(&mut self) {
        for k in self.known.values_mut() {
            (k.ticks, k.switches, k.usage.cpu) = (None, None, None);
        }
        self.engines.clear();
    }

    pub fn sample(&mut self, look: Look) -> Sample {
        self.count += 1;
        let now = uptime();
        let mut out = Sample { look, ..Default::default() };
        let mut threads = 0;
        if look.processes {
            let ids = self.read_processes(look, now);
            threads = ids.iter().map(|id| self.known[id].usage.threads).sum();
            (out.processes, out.groups) = self.gather(ids);
        } else {
            self.forget_rates();
        }
        out.system = self.machine.read(now, look);
        out.system.processes = out.processes.len() as u32;
        out.system.threads = threads;
        out
    }

    fn read_processes(&mut self, look: Look, now: f64) -> Vec<Id> {
        let Ok(dir) = std::fs::read_dir("/proc") else { return Vec::new() };
        let mut pids: Vec<u32> = dir.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect();
        pids.sort_unstable();
        // Each in its turn, and all while one has no rate yet.
        let kernel_turn = self.count % KERNEL_EVERY == 1 || self.known.values().any(|k| k.kernel && k.usage.cpu.is_none());
        // The kernel's threads left for another turn, as they were. A pid of
        // one that ended and was given again since goes by the thread's name
        // until that turn, protected: looking would be the reading saved.
        let mut ids: Vec<Id> = Vec::with_capacity(pids.len());
        let resting: HashMap<u32, Id> = if kernel_turn {
            HashMap::new()
        } else {
            self.known.iter().filter(|(_, k)| k.kernel).map(|(id, _)| (id.pid, *id)).collect()
        };
        for pid in pids {
            if let Some(id) = resting.get(&pid) {
                ids.push(*id);
                continue;
            }
            if let Some(id) = self.read_process(pid, look, now) {
                ids.push(id);
            }
        }
        if look.gpu {
            self.read_cards(&ids, now);
        } else {
            self.engines.clear();
        }
        for id in &ids {
            if let Some(k) = self.known.get_mut(id) {
                k.seen = self.count;
            }
        }
        let count = self.count;
        self.known.retain(|_, k| k.seen == count);
        ids
    }

    fn read_process(&mut self, pid: u32, look: Look, now: f64) -> Option<Id> {
        let raw = self.reader.of(pid, "stat").ok()?;
        let s = read::stat(raw)?;
        if s.dead() {
            return None;
        }
        let id = Id { pid, start: s.start };
        let comm = String::from_utf8_lossy(s.comm);
        let started = s.start as f64 / self.tick;
        // A process that becomes another program keeps its id.
        let same = self.known.get(&id).is_some_and(|k| k.comm == comm);
        let settled = now - started > SETTLING;
        let (comm, ticks, threads, ppid, kernel) = (comm.into_owned(), s.ticks, s.threads, s.ppid, s.kernel);
        if !same || !settled {
            self.meet(id, comm, kernel, now, started);
        }
        let tick = self.tick;
        let k = self.known.get_mut(&id)?;
        k.ppid = ppid;
        k.usage.cpu = k
            .ticks
            .filter(|(_, at)| now > *at)
            .map(|(before, at)| (ticks.saturating_sub(before) as f64 / tick / (now - at) * 100.0) as f32);
        k.ticks = Some((ticks, now));
        k.usage.cpu_time = ticks as f64 / tick;
        k.usage.threads = threads;
        if kernel {
            return Some(id);
        }
        if look.memory || k.uid.is_none() {
            let st = self.reader.of(pid, "status").ok().map(read::status);
            if let Some(st) = &st {
                k.uid = st.uid.or(k.uid);
                k.weight = st.anon;
            }
            let st = st.filter(|_| look.memory);
            k.usage.wakeups = st
                .as_ref()
                .zip(k.switches.filter(|(_, at)| now > *at))
                .map(|(st, (before, at))| (st.switches.saturating_sub(before) as f64 / (now - at)) as f32);
            k.switches = st.as_ref().map(|st| (st.switches, now));
            (k.usage.memory, k.usage.swap) = (st.as_ref().map(|st| st.anon), st.as_ref().map(|st| st.swap));
        } else {
            k.switches = None;
            (k.usage.wakeups, k.usage.memory, k.usage.swap) = (None, None, None);
        }
        let io = if look.disk { self.reader.of(pid, "io").ok().and_then(read::io) } else { None };
        (k.usage.read, k.usage.written) = (io.map(|v| v.0), io.map(|v| v.1));
        if !look.gpu {
            k.no_cards();
        }
        Some(id)
    }

    /// Who a process is: read once, and again while it may still change.
    fn meet(&mut self, id: Id, comm: String, kernel: bool, now: f64, started: f64) {
        let argv = if kernel { Vec::new() } else { self.reader.of(id.pid, "cmdline").map(names::words).unwrap_or_default() };
        let unit = if kernel {
            Unit::default()
        } else {
            self.reader.of(id.pid, "cgroup").ok().and_then(|raw| std::str::from_utf8(raw).ok()).map(unit).unwrap_or_default()
        };
        let exe = argv.first().map_or("", |a| names::base(a));
        let icon = if names::is_guest(exe) {
            Some("virt-manager".into())
        } else {
            names::known(exe).map(|(_, icon)| icon).filter(|i| !i.is_empty()).map(Arc::from)
        };
        let name: Arc<str> = names::pretty(&comm, &argv).into();
        let (wrapper, shell) = (names::is_wrapper(&comm, &argv), names::is_shell(&comm, &argv));
        let piece = names::is_piece(&comm, &argv);
        let program = names::program(&comm, &argv).map(Arc::from);
        let app = app_of(id.pid, &unit.name, &comm, &argv);
        if let Some(k) = self.known.get_mut(&id) {
            (k.comm, k.name, k.icon, k.wrapper, k.shell, k.unit) = (comm, name, icon, wrapper, shell, unit);
            (k.piece, k.program, k.app) = (piece, program, app);
            // Another program may be another user's.
            k.uid = None;
            return;
        }
        // Since the last reading all of its time is new. The kernel tells the
        // start in whole ticks, up to one early.
        let new = self.machine.last().is_some_and(|last| started + 2.0 / self.tick >= last);
        let ticks = new.then_some((0, started.min(now - 0.01)));
        self.known.insert(
            id,
            Known {
                comm,
                name,
                icon,
                wrapper,
                shell,
                piece,
                program,
                app,
                unit,
                uid: None,
                kernel,
                ticks,
                switches: None,
                cards: None,
                usage: Usage::default(),
                gpu_shared: None,
                weight: 0,
                ppid: 0,
                seen: 0,
            },
        );
    }

    /// The graphics card's share of each process of this user: of the others
    /// nothing can be read.
    fn read_cards(&mut self, ids: &[Id], now: f64) {
        let turn = self.count as u32 % CARD_TURNS;
        // By client, whether its engines had a reading before this one.
        let mut clients: HashMap<u64, bool> = HashMap::new();
        for id in ids {
            let Some(k) = self.known.get_mut(id) else { continue };
            if k.kernel || k.uid != Some(self.me) {
                k.no_cards();
                continue;
            }
            if k.cards.is_none() || id.pid % CARD_TURNS == turn {
                k.cards = cards(id.pid);
            }
            // Its own, and still not readable: it may not be dumped.
            let Some(cards) = &k.cards else {
                k.no_cards();
                continue;
            };
            let (mut busy, mut shared, mut memory, mut paired) = (0.0f64, 0, 0, cards.is_empty());
            for fd in cards {
                let Some(d) = self.reader.of(id.pid, &format!("fdinfo/{fd}")).ok().and_then(read::drm) else { continue };
                // One client may be open in many descriptors, and in many processes.
                if let Some(known) = clients.get(&d.client) {
                    paired |= known;
                    continue;
                }
                shared += d.shared;
                memory += d.shared + d.video;
                let (mut most, mut pair) = (0.0f64, false);
                for (engine, ns) in d.engines {
                    let before = self.engines.insert((id.pid, d.client, engine), (ns, now));
                    if let Some((was, at)) = before
                        && now > at
                    {
                        pair = true;
                        most = most.max(ns.saturating_sub(was) as f64 / ((now - at) * 1e9));
                    }
                }
                busy += most;
                paired |= pair;
                clients.insert(d.client, pair);
            }
            k.usage.gpu = paired.then_some((busy * 100.0).min(100.0) as f32);
            (k.usage.gpu_memory, k.gpu_shared) = (Some(memory), Some(shared));
        }
        self.engines.retain(|_, (_, at)| *at == now);
    }

    fn user(&mut self, uid: Option<u32>) -> Arc<str> {
        let Some(uid) = uid else { return "—".into() };
        self.users.entry(uid).or_insert_with(|| user_name(uid).map_or_else(|| uid.to_string().into(), Into::into)).clone()
    }

    fn gather(&mut self, ids: Vec<Id>) -> (Vec<Process>, Vec<Group>) {
        let nodes: Vec<Node<'_>> = ids
            .iter()
            .map(|id| {
                let k = &self.known[id];
                Node {
                    id: *id,
                    ppid: k.ppid,
                    comm: &k.comm,
                    kernel: k.kernel,
                    mine: k.uid == Some(self.me),
                    piece: k.piece,
                    unit: &k.unit.name,
                }
            })
            .collect();
        let forest = group::plant(&nodes, std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some_and(|v| !v.is_empty()));
        let at: HashMap<u32, usize> = nodes.iter().enumerate().map(|(i, n)| (n.id.pid, i)).collect();
        let job: Vec<bool> = nodes
            .iter()
            .map(|n| {
                let parent = at.get(&n.ppid).map(|i| &nodes[*i]);
                group::is_job(parent, parent.and_then(|p| at.get(&p.ppid)).map(|i| &nodes[*i]))
            })
            .collect();
        drop(nodes);

        // The trees, each with its processes.
        let mut trees: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        for (i, id) in ids.iter().enumerate() {
            let root = forest.root.get(&id.pid).and_then(|r| at.get(r)).copied();
            trees.entry(root).or_default().push(i);
        }
        let mut order: Vec<(Option<usize>, Vec<usize>)> = trees.into_iter().collect();
        order.sort_unstable_by_key(|(root, _)| *root);

        let mut processes: Vec<Option<Process>> = vec![None; ids.len()];
        let mut groups: Vec<Group> = Vec::new();
        let mut by_name: HashMap<Arc<str>, usize> = HashMap::new();
        // Each job's name, and the shell it was started from.
        let mut jobs: Vec<(Arc<str>, usize)> = Vec::new();
        for (root, members) in order {
            let main = root.unwrap_or(members[0]);
            let (name, icon, kind) = match root {
                None => ("Kernel".into(), None, GroupKind::Kernel),
                Some(root) => self.describe(&ids, root, &members, &forest, job[root]),
            };
            let guard = match root {
                None => Guard::Kernel,
                // A shell that keeps a piece of the session running is a part
                // of it.
                Some(root) if !job[root] && self.known[&ids[root]].wrapper && {
                    let pid = ids[root].pid;
                    members.iter().map(|i| &self.known[&ids[*i]]).any(|k| k.ppid == pid && k.piece)
                } =>
                {
                    Guard::Session
                }
                Some(root) => self.guard(ids[root], &forest),
            };
            if let Some(shell) = root.filter(|r| job[*r]).and_then(|r| at.get(&self.known[&ids[r]].ppid)) {
                jobs.push((name.clone(), *shell));
            }
            let place = *by_name.entry(name.clone()).or_insert_with(|| {
                groups.push(Group {
                    name,
                    icon: None,
                    kind,
                    main: ids[main],
                    user: "".into(),
                    usage: Usage::default(),
                    guard: guard.clone(),
                    roots: Vec::new(),
                    members: Vec::new(),
                    jobs: Vec::new(),
                });
                groups.len() - 1
            });
            for i in members {
                let k = &self.known[&ids[i]];
                let (uid, name, mut usage, kernel) = (k.uid, k.name.clone(), k.usage, k.kernel);
                let program = k.program.clone();
                // A card's own memory is none of the system's.
                usage.memory = usage.memory.map(|m| m + k.gpu_shared.unwrap_or(0));
                let own = if kernel { Guard::Kernel } else { self.guard(ids[i], &forest) };
                // The app decides for all of it.
                let own = if own.is_free() && !guard.is_free() { guard.clone() } else { own };
                let user = if kernel { self.user(Some(0)) } else { self.user(uid) };
                processes[i] =
                    Some(Process { id: ids[i], name, program, user, mine: uid == Some(self.me), usage, guard: own, group: place });
                groups[place].members.push(i);
                groups[place].usage += usage;
            }
            let g = &mut groups[place];
            g.icon = g.icon.take().or(icon);
            // The part that may quit speaks for the app.
            if guard.is_free() && !g.guard.is_free() {
                (g.guard, g.main, g.kind) = (Guard::Free, ids[main], kind);
            }
            if root.is_some() {
                g.roots.push((ids[main], guard));
            }
            let main = at[&g.main.pid];
            g.user = processes[main].as_ref().map_or_else(|| "—".into(), |p| p.user.clone());
        }
        for (name, shell) in jobs {
            let Some(host) = processes[shell].as_ref().map(|p| p.group) else { continue };
            let g = &mut groups[host];
            if g.name != name && !g.jobs.contains(&name) {
                g.jobs.push(name);
            }
        }
        (processes.into_iter().flatten().collect(), groups)
    }

    /// An app's name, its icon and what kind of thing it is.
    fn describe(
        &self,
        ids: &[Id],
        root: usize,
        members: &[usize],
        forest: &group::Forest,
        job: bool,
    ) -> (Arc<str>, Option<Arc<str>>, GroupKind) {
        let r = &self.known[&ids[root]];
        let pid = ids[root].pid;
        let app_unit = r.unit.name.starts_with("app-");
        let kind = if forest.launchers.contains(&pid) {
            GroupKind::Session
        } else if job {
            GroupKind::Job
        } else if names::TERMINALS.contains(&r.comm.as_str()) {
            GroupKind::Terminal
        } else if r.unit.system
            || (r.unit.name.ends_with(".service") && !app_unit && !r.unit.name.starts_with("wayland-wm"))
        {
            GroupKind::Service
        } else {
            GroupKind::App
        };
        // The app it was opened as knows its name best.
        if matches!(kind, GroupKind::App | GroupKind::Terminal)
            && let Some(app) = &r.app
            && names::known(app).is_none()
            && let Some(name) = crate::icons::app_name(app)
        {
            return (name.into(), Some(app.clone()), kind);
        }
        if r.comm == "systemd" {
            return (if pid == 1 { "systemd" } else { "User Services" }.into(), None, kind);
        }
        if forest.compositor != Some(pid) && matches!(r.comm.as_str(), "lume-comp" | "Hyprland") {
            return (format!("{} (nested)", r.name).into(), None, kind);
        }
        // A service that is a script goes by its unit, not by what it waits on.
        if kind == GroupKind::Service && r.shell {
            let unit = r.unit.name.rsplit_once('.').map_or(r.unit.name.as_str(), |(n, _)| n);
            return (unit.split('@').next().unwrap_or(unit).into(), r.icon.clone(), kind);
        }
        let heavy = if r.wrapper {
            let weight = |k: &Known| (k.weight, k.usage.cpu_time as u64);
            members.iter().map(|i| &self.known[&ids[*i]]).filter(|k| !k.wrapper).max_by_key(|k| weight(k))
        } else {
            None
        };
        let named = heavy.unwrap_or(r);
        (names::plain(&named.name).into(), named.icon.clone(), kind)
    }

    fn guard(&self, id: Id, forest: &group::Forest) -> Guard {
        let k = &self.known[&id];
        if k.kernel {
            return Guard::Kernel;
        }
        if forest.launchers.contains(&id.pid) || k.piece || names::is_session_unit(&k.unit.name) {
            return Guard::Session;
        }
        match k.uid {
            Some(uid) if uid == self.me => Guard::Free,
            Some(uid) => Guard::Foreign(self.users.get(&uid).cloned().unwrap_or_else(|| {
                user_name(uid).map_or_else(|| "another user".into(), Into::into)
            })),
            None => Guard::Foreign("another user".into()),
        }
    }
}

/// The app `unit` was made for, when this process is that app and not one it
/// left behind: an editor opened from a terminal and let go keeps the
/// terminal's unit.
fn app_of(pid: u32, unit: &str, comm: &str, argv: &[String]) -> Option<Arc<str>> {
    let app = names::app_of_unit(unit)?;
    if names::pid_of_unit(unit) != Some(pid) && !crate::icons::is_program_of(&app, &names::called(comm, argv)) {
        return None;
    }
    Some(app.into())
}

fn unit(cgroup: &str) -> Unit {
    let path = cgroup.lines().last().and_then(|l| l.split_once("::")).map_or("", |(_, p)| p);
    Unit { name: path.rsplit('/').next().unwrap_or("").to_string(), system: path.starts_with("/system.slice/") }
}

/// The descriptors of `pid` open on a graphics card.
fn cards(pid: u32) -> Option<Vec<u32>> {
    let dir = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    let card = |e: &std::fs::DirEntry| std::fs::read_link(e.path()).is_ok_and(|to| to.starts_with("/dev/dri"));
    Some(dir.flatten().filter(card).filter_map(|e| e.file_name().to_str()?.parse().ok()).collect())
}

fn uptime() -> f64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

fn user_name(uid: u32) -> Option<String> {
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buf = [0 as libc::c_char; 4096];
    let mut found = std::ptr::null_mut();
    // SAFETY: the entry's strings live in `buf`, read before it goes.
    unsafe {
        if libc::getpwuid_r(uid, entry.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut found) != 0 || found.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*found).pw_name).to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Look = Look { processes: true, memory: true, gpu: true, disk: true, network: true, fans: true };

    #[test]
    fn what_is_not_known_stays_unknown_in_a_sum() {
        let mut all = Usage { cpu: Some(1.0), memory: Some(5), ..Default::default() };
        all += Usage { cpu: Some(2.0), memory: None, gpu: Some(70.0), ..Default::default() };
        all += Usage { gpu: Some(60.0), ..Default::default() };
        assert_eq!((all.cpu, all.memory, all.gpu, all.read), (Some(3.0), Some(5), Some(100.0), None));
    }

    #[test]
    fn a_unit_is_the_last_part_of_the_path() {
        assert_eq!(unit("0::/system.slice/docker.service\n"), Unit { name: "docker.service".into(), system: true });
        assert_eq!(unit("0::/user.slice/x/app.slice/app-a-1.scope\n").name, "app-a-1.scope");
        assert_eq!(unit(""), Unit::default());
    }

    #[test]
    fn this_machine_s_processes_add_up() {
        let mut s = Sampler::new();
        s.sample(ALL);
        // Work for this process to be seen at.
        let until = Instant::now() + Duration::from_millis(120);
        let mut n = 0u64;
        while Instant::now() < until {
            n = std::hint::black_box(n + 1);
        }
        let out = s.sample(ALL);
        let pid = std::process::id();
        let me = out.processes.iter().find(|p| p.id.pid == pid).expect("this process");
        assert!(me.mine && me.usage.cpu > Some(20.0), "{:?}", me.usage);
        assert!(me.usage.memory.unwrap() > 0 && me.usage.threads > 0);
        assert!(me.usage.written.is_some() && me.usage.wakeups.is_some());
        let g = &out.groups[me.group];
        assert!(g.members.iter().any(|i| out.processes[*i].id == me.id));
        // Every process is in one app, and every app has a root or is the kernel.
        assert_eq!(out.groups.iter().map(|g| g.members.len()).sum::<usize>(), out.processes.len());
        assert!(out.groups.iter().all(|g| !g.roots.is_empty() || g.guard == Guard::Kernel));
        let names: HashSet<_> = out.groups.iter().map(|g| &g.name).collect();
        assert_eq!(names.len(), out.groups.len(), "a name is one row");
        assert!(out.system.memory.total > 0 && !out.system.cores.is_empty());
    }

    #[test]
    fn a_column_nobody_sees_is_not_read() {
        let mut s = Sampler::new();
        s.sample(Look { processes: true, ..Default::default() });
        let out = s.sample(Look { processes: true, ..Default::default() });
        assert!(out.processes.iter().all(|p| p.usage.wakeups.is_none() && p.usage.read.is_none() && p.usage.gpu.is_none()));
        let out = s.sample(Look { network: true, ..Default::default() });
        assert!(out.processes.is_empty() && out.groups.is_empty());
    }

    #[test]
    fn a_unit_s_app_is_the_one_it_was_made_for() {
        let argv = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let of = |pid, unit: &str, comm: &str, line: &str| app_of(pid, unit, comm, &argv(line));
        assert_eq!(of(812, "app-org.x.Term-812.scope", "xterm", "xterm").as_deref(), Some("org.x.Term"));
        // Let go by it, still in its unit.
        assert_eq!(of(900, "app-org.x.Term-812.scope", "code", "/opt/code/code"), None);
        assert_eq!(of(900, "app-org.x.Term-812.scope", "bash", "bash /x/run"), None);
        // Started through a launcher, whose the number is.
        assert_eq!(of(900, "app-org.x.Term-812.scope", "term", "/usr/bin/term").as_deref(), Some("org.x.Term"));
        // A script goes by its name; a file opened does not lend its own.
        assert_eq!(of(900, "app-org.x.Term-812.scope", "python3", "python3 /usr/bin/term").as_deref(), Some("org.x.Term"));
        assert_eq!(of(900, "app-org.x.Term-812.scope", "lume-edit", "lume-edit /home/g/term"), None);
        assert_eq!(of(900, "app-Hyprland-kitty@a1b2c3d4.service", "kitty", "kitty").as_deref(), Some("kitty"));
        assert_eq!(of(900, "session-2.scope", "code", "code"), None);
    }

    #[test]
    fn the_time_nobody_looked_is_in_no_rate() {
        let mut s = Sampler::new();
        let first = s.sample(ALL);
        assert!(first.processes.iter().all(|p| p.usage.cpu.is_none()), "one reading is no rate");
        let pid = std::process::id();
        let me = |s: &Sample| s.processes.iter().find(|p| p.id.pid == pid).unwrap().usage;
        let wait = || std::thread::sleep(Duration::from_millis(30));
        wait();
        let second = s.sample(ALL);
        assert!(me(&second).cpu.is_some() && me(&second).wakeups.is_some());
        // The kernel's threads too, whoever's turn it is.
        assert!(second.processes.iter().all(|p| p.usage.cpu.is_some()));
        // Another tab, and back.
        wait();
        s.sample(Look { network: true, ..Default::default() });
        wait();
        let back = s.sample(ALL);
        assert!(back.processes.iter().filter(|p| first.processes.iter().any(|q| q.id == p.id)).all(|p| p.usage.cpu.is_none()));
        assert!(me(&back).wakeups.is_none() && me(&back).memory.is_some());
        wait();
        assert!(s.sample(ALL).processes.iter().all(|p| p.usage.cpu.is_some()));
        // And a pause.
        s.forget_rates();
        assert!(me(&s.sample(ALL)).cpu.is_none());
        assert!(s.engines.values().all(|(_, at)| Some(*at) == s.machine.last()));
        s.sample(Look { processes: true, ..Default::default() });
        assert!(s.engines.is_empty());
    }

    #[test]
    fn a_column_left_keeps_no_old_number() {
        let mut s = Sampler::new();
        s.sample(ALL);
        let out = s.sample(Look { processes: true, ..Default::default() });
        assert!(out.processes.iter().all(|p| {
            let u = p.usage;
            (u.memory, u.swap, u.read, u.written, u.gpu_memory) == (None, None, None, None, None) && u.wakeups.is_none()
        }));
        // The graphics card's part alone is not its memory.
        let out = s.sample(Look { processes: true, gpu: true, ..Default::default() });
        assert!(out.processes.iter().all(|p| p.usage.memory.is_none()) && out.groups.iter().all(|g| g.usage.memory.is_none()));
        let me = &s.known[&out.processes.iter().find(|p| p.id.pid == std::process::id()).unwrap().id];
        assert!(me.weight > 0, "what names an app does not go with the tab");
    }

    #[test]
    fn a_pid_given_again_is_not_running() {
        let pid = std::process::id();
        let start = read::stat(Reader::default().of(pid, "stat").unwrap()).unwrap().start;
        assert!(Id { pid, start }.is_running());
        assert!(!Id { pid, start: start + 1 }.is_running());
        assert!(!Id { pid: u32::MAX, start }.is_running());
    }

    #[test]
    fn paused_it_reads_nothing_and_it_ends_with_its_handle() {
        let (tx, rx) = channel();
        let handle = start(Look::default(), true, move |s| tx.send(s).is_ok()).unwrap();
        handle.now();
        assert!(rx.recv_timeout(Duration::from_millis(700)).is_err());
        handle.pause(false);
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        drop(handle);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).err(), Some(RecvTimeoutError::Disconnected));
    }
}
