//! What the kernel says of one process, and of the machine: the parsers, over
//! the files' bytes, and the reads that feed them.

use std::fs::File;
use std::io::{self, Read};
use std::str::FromStr;

/// `/proc/<pid>/stat`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Stat<'a> {
    pub comm: &'a [u8],
    pub state: u8,
    pub ppid: u32,
    pub kernel: bool,
    /// User and system time, in clock ticks.
    pub ticks: u64,
    pub threads: u32,
    /// Clock ticks after the boot.
    pub start: u64,
}

const PF_KTHREAD: u64 = 0x0020_0000;

pub(super) fn stat(raw: &[u8]) -> Option<Stat<'_>> {
    // A name may have spaces and parentheses: it ends at the last one.
    let open = raw.iter().position(|b| *b == b'(')?;
    let close = raw.iter().rposition(|b| *b == b')')?;
    let comm = raw.get(open + 1..close)?;
    let mut fields = std::str::from_utf8(raw.get(close + 2..)?).ok()?.split_ascii_whitespace();
    let state = *fields.next()?.as_bytes().first()?;
    let ppid = fields.next()?.parse().ok()?;
    // pgrp, session, tty, tpgid.
    let flags: u64 = fields.nth(4)?.parse().ok()?;
    // minflt, cminflt, majflt, cmajflt.
    let user: u64 = fields.nth(4)?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    // cutime, cstime, priority, nice.
    let threads = fields.nth(4)?.parse().ok()?;
    let start = fields.nth(1)?.parse().ok()?;
    Some(Stat { comm, state, ppid, kernel: flags & PF_KTHREAD != 0, ticks: user + system, threads, start })
}

impl Stat<'_> {
    /// It has exited and only waits for its parent: no process to show. With
    /// more than one thread only its first one has ended.
    pub fn dead(&self) -> bool {
        matches!(self.state, b'Z' | b'X') && self.threads <= 1
    }
}

/// `/proc/<pid>/status`: sizes in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Status {
    /// The effective one.
    pub uid: Option<u32>,
    pub anon: u64,
    pub swap: u64,
    /// Of its first thread only: the kernel counts no more here.
    pub switches: u64,
}

pub(super) fn status(raw: &[u8]) -> Status {
    let mut out = Status::default();
    for line in raw.split(|b| *b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else { continue };
        let Some((key, value)) = line.split_once(':') else { continue };
        let first = || value.split_ascii_whitespace().next();
        match key {
            "Uid" => out.uid = value.split_ascii_whitespace().nth(1).and_then(|v| v.parse().ok()),
            "RssAnon" => out.anon = number(first()) * 1024,
            "VmSwap" => out.swap = number(first()) * 1024,
            "voluntary_ctxt_switches" | "nonvoluntary_ctxt_switches" => out.switches += number(first()),
            _ => {}
        }
    }
    out
}

fn number(field: Option<&str>) -> u64 {
    field.and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// `/proc/<pid>/io`: bytes the process had read from and written to disks.
pub(super) fn io(raw: &[u8]) -> Option<(u64, u64)> {
    let text = std::str::from_utf8(raw).ok()?;
    let of = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)?.trim().parse().ok());
    Some((of("read_bytes:")?, of("write_bytes:")?))
}

/// One client of a graphics card, from `/proc/<pid>/fdinfo/<fd>`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Drm {
    pub client: u64,
    /// Private to it, in the system's memory.
    pub shared: u64,
    /// Private to it, on the card.
    pub video: u64,
    /// Nanoseconds each engine has worked for it.
    pub engines: Vec<(String, u64)>,
}

pub(super) fn drm(raw: &[u8]) -> Option<Drm> {
    let text = std::str::from_utf8(raw).ok()?;
    let mut out = Drm::default();
    let mut client = None;
    // In the system's memory and on the card: all, open to others too, and as
    // an older kernel tells it.
    let (mut total, mut open, mut plain, mut has_total) = ([0; 2], [0; 2], [0; 2], false);
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key {
            "drm-client-id" => client = value.parse().ok(),
            "drm-total-gtt" | "drm-total-system0" => (has_total, total[0]) = (true, total[0] + size(value)),
            "drm-total-vram" | "drm-total-local0" => (has_total, total[1]) = (true, total[1] + size(value)),
            "drm-shared-gtt" | "drm-shared-system0" => open[0] += size(value),
            "drm-shared-vram" | "drm-shared-local0" => open[1] += size(value),
            "drm-memory-gtt" => plain[0] += size(value),
            "drm-memory-vram" => plain[1] += size(value),
            _ => {
                if let Some(engine) = key.strip_prefix("drm-engine-")
                    && !engine.starts_with("capacity")
                {
                    out.engines.push((engine.to_string(), number(value.split(' ').next())));
                }
            }
        }
    }
    out.client = client?;
    let own = |i: usize| if has_total { total[i].saturating_sub(open[i]) } else { plain[i] };
    (out.shared, out.video) = (own(0), own(1));
    Some(out)
}

/// `12 KiB`, `2 MiB` or plain bytes.
fn size(text: &str) -> u64 {
    let mut parts = text.split_ascii_whitespace();
    let value = number(parts.next());
    value
        * match parts.next() {
            Some("KiB" | "kB") => 1 << 10,
            Some("MiB") => 1 << 20,
            Some("GiB") => 1 << 30,
            _ => 1,
        }
}

/// One line of `/proc/stat`, in clock ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Times {
    pub user: u64,
    pub system: u64,
    pub idle: u64,
}

/// The whole machine's first, then each core's.
pub(super) fn cpu_times(text: &str) -> Vec<Times> {
    text.lines()
        .take_while(|l| l.starts_with("cpu"))
        .map(|l| {
            let f: Vec<u64> = l.split_ascii_whitespace().skip(1).map(|v| v.parse().unwrap_or(0)).collect();
            let at = |i: usize| f.get(i).copied().unwrap_or(0);
            // user nice system idle iowait irq softirq steal
            Times { user: at(0) + at(1), system: at(2) + at(5) + at(6) + at(7), idle: at(3) + at(4) }
        })
        .collect()
}

/// The shares of user and system time between two readings, 0 to 100.
pub(super) fn load(before: Times, now: Times) -> (f32, f32) {
    let user = now.user.saturating_sub(before.user);
    let system = now.system.saturating_sub(before.system);
    let all = user + system + now.idle.saturating_sub(before.idle);
    if all == 0 {
        return (0.0, 0.0);
    }
    let share = |v: u64| (v as f64 / all as f64 * 100.0) as f32;
    (share(user), share(system))
}

/// Since the boot, of every disk: operations and bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Disk {
    pub reads: u64,
    pub read: u64,
    pub writes: u64,
    pub written: u64,
}

/// Whole disks only: a partition, a mapped volume or the compressed swap would
/// count the same bytes again.
pub(super) fn diskstats(text: &str, mut whole: impl FnMut(&str) -> bool) -> Disk {
    let mut out = Disk::default();
    for line in text.lines() {
        let f: Vec<&str> = line.split_ascii_whitespace().collect();
        if f.len() < 10 || !whole(f[2]) {
            continue;
        }
        let at = |i: usize| number(f.get(i).copied());
        out.reads += at(3);
        out.read += at(5) * 512;
        out.writes += at(7);
        out.written += at(9) * 512;
    }
    out
}

/// Bytes and packets through an interface, since it exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    pub received: u64,
    pub packets_in: u64,
    pub sent: u64,
    pub packets_out: u64,
}

impl std::ops::AddAssign for Traffic {
    fn add_assign(&mut self, o: Self) {
        self.received += o.received;
        self.packets_in += o.packets_in;
        self.sent += o.sent;
        self.packets_out += o.packets_out;
    }
}

pub(super) fn net_dev(text: &str) -> Vec<(&str, Traffic)> {
    text.lines()
        .skip(2)
        .filter_map(|line| {
            let (name, rest) = line.split_once(':')?;
            let f: Vec<u64> = rest.split_ascii_whitespace().map(|v| v.parse().unwrap_or(0)).collect();
            let at = |i: usize| f.get(i).copied().unwrap_or(0);
            Some((name.trim(), Traffic { received: at(0), packets_in: at(1), sent: at(8), packets_out: at(9) }))
        })
        .collect()
}

/// `some avg10` of `/proc/pressure/<what>`: the share of the last ten seconds
/// in which something waited for it.
pub(super) fn pressure(text: &str) -> Option<f32> {
    let some = text.lines().find(|l| l.starts_with("some "))?;
    some.split_ascii_whitespace().find_map(|f| f.strip_prefix("avg10=")?.parse().ok())
}

/// Reads whole small files into one buffer.
#[derive(Default)]
pub(super) struct Reader {
    buf: Vec<u8>,
    path: String,
}

impl Reader {
    /// `/proc/<pid>/<what>`.
    pub fn of(&mut self, pid: u32, what: &str) -> io::Result<&[u8]> {
        use std::fmt::Write;
        self.path.clear();
        let _ = write!(self.path, "/proc/{pid}/{what}");
        self.buf.clear();
        File::open(&self.path)?.read_to_end(&mut self.buf)?;
        Ok(&self.buf)
    }
}

pub(super) fn text(path: impl AsRef<std::path::Path>) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

pub(super) fn value<T: FromStr>(path: impl AsRef<std::path::Path>) -> Option<T> {
    text(path)?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stat_line_with_parentheses_in_its_name() {
        let raw = b"812 (a) b (c) S 4 812 812 0 -1 4194560 1 2 3 4 250 50 7 8 20 0 9 0 7777 1000 2000 18446744073709551615 0\n";
        let s = stat(raw).unwrap();
        assert_eq!(s.comm, b"a) b (c");
        assert_eq!((s.state, s.ppid, s.kernel), (b'S', 4, false));
        assert_eq!((s.ticks, s.threads, s.start), (300, 9, 7777));
        assert!(!s.dead());
        let kernel = b"9 (kworker/0:1) I 2 0 0 0 -1 69238880 0 0 0 0 0 5 0 0 20 0 1 0 12 0 0\n";
        assert!(stat(kernel).unwrap().kernel);
        assert_eq!(stat(b"12 (half"), None);
        assert_eq!(stat(b"12 (half) S 1"), None);
    }

    #[test]
    fn a_status_gives_the_private_memory_and_the_effective_user() {
        let raw = b"Name:\tx\nUid:\t1000\t0\t1000\t1000\nRssAnon:\t   2048 kB\nVmSwap:\t  10 kB\nvoluntary_ctxt_switches:\t7\nnonvoluntary_ctxt_switches:\t3\n";
        assert_eq!(status(raw), Status { uid: Some(0), anon: 2 << 20, swap: 10240, switches: 10 });
        assert_eq!(status(b""), Status::default());
    }

    #[test]
    fn io_is_what_reached_the_disks() {
        let raw = b"rchar: 9\nwchar: 9\nsyscr: 1\nsyscw: 1\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n";
        assert_eq!(io(raw), Some((4096, 8192)));
        assert_eq!(io(b""), None);
    }

    #[test]
    fn a_card_s_client_counts_only_what_is_its_own() {
        let raw = b"pos:\t0\ndrm-driver:\tamdgpu\ndrm-client-id:\t42\ndrm-total-vram:\t10 MiB\ndrm-shared-vram:\t2 MiB\ndrm-total-gtt:\t1024 KiB\ndrm-memory-vram:\t10240 KiB\ndrm-engine-gfx:\t500 ns\ndrm-engine-capacity-gfx:\t1\n";
        let d = drm(raw).unwrap();
        assert_eq!((d.client, d.shared, d.video), (42, 1 << 20, 8 << 20));
        assert_eq!(d.engines, [("gfx".to_string(), 500)]);
        assert_eq!(drm(b"pos:\t0\n"), None);
    }

    #[test]
    fn the_load_is_of_the_time_between_two_readings() {
        let a = cpu_times("cpu  100 0 50 850 0 0 0 0 0 0\ncpu0 1 0 0 9 0 0 0 0\nintr 5\n");
        assert_eq!(a.len(), 2);
        let b = cpu_times("cpu  130 0 60 910 0 0 0 0 0 0\n");
        assert_eq!(load(a[0], b[0]), (30.0, 10.0));
        assert_eq!(load(a[0], a[0]), (0.0, 0.0));
    }

    #[test]
    fn disks_count_once() {
        let text = " 259 0 nvme0n1 10 0 8 0 20 0 16 0 0 0 0\n 259 1 nvme0n1p1 10 0 8 0 20 0 16 0 0 0 0\n 253 0 zram0 1 0 8 0 1 0 8 0 0 0 0\n";
        let d = diskstats(text, |n| n == "nvme0n1");
        assert_eq!(d, Disk { reads: 10, read: 4096, writes: 20, written: 8192 });
    }

    #[test]
    fn an_interface_stuck_to_its_numbers() {
        let text = "a\nb\n wlan0:1000 2 0 0 0 0 0 0 3000 4 0 0 0 0 0 0\n";
        let t = Traffic { received: 1000, packets_in: 2, sent: 3000, packets_out: 4 };
        assert_eq!(net_dev(text), [("wlan0", t)]);
    }

    #[test]
    fn pressure_is_the_last_ten_seconds() {
        assert_eq!(pressure("some avg10=1.25 avg60=0 avg300=0 total=1\nfull avg10=0.5\n"), Some(1.25));
        assert_eq!(pressure(""), None);
    }
}
