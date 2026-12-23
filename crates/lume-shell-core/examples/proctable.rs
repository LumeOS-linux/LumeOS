//! Reads the process table of this machine and says what it cost: `proctable
//! [cpu|memory|energy|disk|network|gpu|all] [readings]`, or `proctable json`
//! for one table to compare with scripts/procmon.py. Only reads.

use std::time::{Duration, Instant};

use lume_shell_core::proctable::{Look, Sampler};

fn cpu_ms() -> f64 {
    let mut u = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage fills the whole of it.
    let u = unsafe {
        libc::getrusage(libc::RUSAGE_SELF, u.as_mut_ptr());
        u.assume_init()
    };
    let ms = |t: libc::timeval| t.tv_sec as f64 * 1e3 + t.tv_usec as f64 / 1e3;
    ms(u.ru_utime) + ms(u.ru_stime)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let what = args.next().unwrap_or_else(|| "all".into());
    let count: u32 = args.next().and_then(|n| n.parse().ok()).unwrap_or(20);
    let on = |names: &[&str]| what == "all" || what == "json" || names.contains(&what.as_str());
    let look = Look {
        processes: what != "network",
        memory: on(&["cpu", "memory", "energy"]),
        gpu: on(&["memory", "energy", "gpu"]),
        disk: on(&["disk"]),
        network: on(&["network"]),
        fans: on(&["energy"]),
    };
    let mut s = Sampler::new();
    s.sample(look);
    std::thread::sleep(Duration::from_millis(400));
    if what == "json" {
        let out = s.sample(look);
        for g in &out.groups {
            let pids: Vec<u32> = g.members.iter().map(|i| out.processes[*i].id.pid).collect();
            let roots: Vec<String> = g.roots.iter().map(|(id, guard)| format!("{}={}", id.key(), guard.is_free())).collect();
            println!(
                "{:?}\t{}\t{}\t{}\t{:?}\t{:?}",
                g.name,
                g.kind.as_str(),
                g.icon.as_deref().unwrap_or("-"),
                g.usage.memory.unwrap_or(0),
                roots,
                pids
            );
        }
        return;
    }
    let (before, wall) = (cpu_ms(), Instant::now());
    let mut busy = Duration::ZERO;
    let mut last = s.sample(look);
    for _ in 0..count {
        std::thread::sleep(Duration::from_millis(50));
        let t = Instant::now();
        last = s.sample(look);
        busy += t.elapsed();
    }
    let n = f64::from(count);
    println!(
        "{what}: {} processes, {} apps; {:.1} ms of processor a reading, {:.1} ms long (in {:.1} s)",
        last.processes.len(),
        last.groups.len(),
        (cpu_ms() - before) / (n + 1.0),
        busy.as_secs_f64() * 1e3 / n,
        wall.elapsed().as_secs_f64()
    );
}
