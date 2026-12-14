//! Rolling metric histories for the tile sparklines (port of `common/SysStats.qml`
//! history buffers, driven by incoming `procmon::Snapshot`s instead of a timer).

use lume_shell_core::procmon::Snapshot;

use crate::fmt::GIB;

/// Default time window for sparklines (`Config.qml`: `resources.historySeconds = 120`).
pub const DEFAULT_HISTORY_SECONDS: u64 = 120;

/// Extra retention margin beyond the displayed span (`SysStats.qml`: `+ 10` s).
const RETENTION_MARGIN_SECS: u64 = 10;

/// Fallback interval in milliseconds when a synthetic snapshot carries no timestamp.
const SYNTHETIC_STEP_MS: f64 = 2_000.0;

/// One timestamped telemetry point kept for the tile sparklines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SamplePoint {
    pub t_ms: f64,
    pub cpu: f32,
    pub mem: f32,
    pub temp_c: f32,
    pub gpu: f32,
}

/// Time-windowed history ring for CPU, memory, CPU temperature, and GPU load.
#[derive(Debug, Clone)]
pub struct History {
    points: Vec<SamplePoint>,
    span_secs: u64,
}

impl Default for History {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_SECONDS)
    }
}

impl History {
    pub fn new(history_seconds: u64) -> Self {
        Self { points: Vec::new(), span_secs: history_seconds.max(10) }
    }

    pub fn clear(&mut self) {
        self.points.clear();
    }

    pub fn span_ms(&self) -> f64 {
        (self.span_secs * 1000) as f64
    }

    pub fn points(&self) -> &[SamplePoint] {
        &self.points
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Appends one point derived from `snap` and prunes samples older than
    /// `historySeconds + 10` seconds. Ignored if `!snap.ready`.
    pub fn push_snapshot(&mut self, snap: &Snapshot) {
        if !snap.ready {
            return;
        }
        let t_ms = if snap.sampled_at > 0 {
            snap.sampled_at as f64
        } else if snap.t.is_finite() && snap.t > 0.0 {
            snap.t * 1000.0
        } else {
            self.points.last().map_or(0.0, |p| p.t_ms + SYNTHETIC_STEP_MS)
        };
        let cpu = clamp01(snap.cpu);
        let mem = mem_ratio(snap);
        let temp_c = cpu_temp(snap);
        let gpu = clamp01(snap.gpu.busy.unwrap_or(0.0));
        self.push_raw(t_ms, cpu, mem, temp_c, gpu);
    }

    /// Appends an explicit point (clamping ratios to `0..=1`) and prunes old entries.
    pub fn push_raw(&mut self, t_ms: f64, cpu: f64, mem: f64, temp_c: f64, gpu: f64) {
        if !t_ms.is_finite() {
            return;
        }
        // Clock jumped backwards (or new synthetic sequence): drop stale history so
        // the sparkline never plots backwards in time.
        if let Some(last) = self.points.last()
            && t_ms < last.t_ms
        {
            self.points.clear();
        }
        let keep_after = t_ms - ((self.span_secs + RETENTION_MARGIN_SECS) * 1000) as f64;
        if let Some(first_keep) = self.points.iter().position(|p| p.t_ms >= keep_after) {
            if first_keep > 0 {
                self.points.drain(..first_keep);
            }
        } else {
            self.points.clear();
        }
        self.points.push(SamplePoint {
            t_ms,
            cpu: clamp01(cpu) as f32,
            mem: clamp01(mem) as f32,
            temp_c: if temp_c.is_finite() { temp_c.max(0.0) as f32 } else { 0.0 },
            gpu: clamp01(gpu) as f32,
        });
    }
}

/// Whole-machine memory usage ratio `0..=1` (`SysStats.qml`: `1 - avail / total`).
pub fn mem_ratio(snap: &Snapshot) -> f64 {
    if snap.mem.total == 0 {
        return 0.0;
    }
    let avail = snap.mem.available.min(snap.mem.total);
    clamp01(1.0 - avail as f64 / snap.mem.total as f64)
}

/// `(used_gib, total_gib)` matching `SysStats.qml`'s `memUsedGiB` / `memTotalGiB`.
pub fn mem_gib(snap: &Snapshot) -> (f64, f64) {
    let total = snap.mem.total as f64 / GIB as f64;
    let used = snap.mem.total.saturating_sub(snap.mem.available) as f64 / GIB as f64;
    (used, total)
}

/// Primary CPU temperature in °C (`snap.temps` entry with `id == "cpu"`, else `0.0`).
pub fn cpu_temp(snap: &Snapshot) -> f64 {
    snap.temps
        .iter()
        .find(|t| t.id == "cpu")
        .map(|t| if t.temp.is_finite() { t.temp.max(0.0) } else { 0.0 })
        .unwrap_or(0.0)
}

/// Normalizes CPU temperature onto the Heat tile sparkline range (`35..100 °C` -> `0..1`,
/// matching `ResourcesView.qml` line 464).
pub fn temp_norm(temp_c: f32) -> f32 {
    ((temp_c - 35.0) / 65.0).clamp(0.0, 1.0)
}

fn clamp01(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use lume_shell_core::procmon::{Gpu, Mem, Temp};

    use super::*;

    #[test]
    fn prunes_samples_older_than_span_plus_margin() {
        let mut h = History::new(60); // retention = 70 s = 70_000 ms
        h.push_raw(0.0, 0.1, 0.2, 45.0, 0.0);
        h.push_raw(30_000.0, 0.2, 0.3, 50.0, 0.1);
        h.push_raw(70_000.0, 0.3, 0.4, 55.0, 0.2);
        assert_eq!(h.len(), 3); // t = 0 is exactly at keep_after (0)

        h.push_raw(71_000.0, 0.4, 0.5, 60.0, 0.3);
        assert_eq!(h.len(), 3); // t = 0 pruned (0 < 1_000)
        assert_eq!(h.points()[0].t_ms, 30_000.0);
    }

    #[test]
    fn extracts_metrics_from_snapshot_and_handles_clock_jump() {
        let mut h = History::new(120);
        let unready = Snapshot::default();
        h.push_snapshot(&unready);
        assert!(h.is_empty());

        let snap = Snapshot {
            ready: true,
            sampled_at: 100_000,
            cpu: 0.25,
            mem: Mem { total: 16 * GIB, available: 4 * GIB, ..Default::default() },
            gpu: Gpu { busy: Some(0.5), ..Default::default() },
            temps: vec![
                Temp { id: "ssd".into(), label: "SSD".into(), temp: 38.0 },
                Temp { id: "cpu".into(), label: "CPU".into(), temp: 67.5 },
            ],
            ..Default::default()
        };
        h.push_snapshot(&snap);
        assert_eq!(h.len(), 1);
        let p = h.points()[0];
        assert_eq!(p.t_ms, 100_000.0);
        assert!((p.cpu - 0.25).abs() < 1e-6);
        assert!((p.mem - 0.75).abs() < 1e-6);
        assert!((p.temp_c - 67.5).abs() < 1e-5);
        assert!((p.gpu - 0.5).abs() < 1e-6);
        assert!((temp_norm(p.temp_c) - 0.5).abs() < 1e-5);

        let (used, total) = mem_gib(&snap);
        assert!((used - 12.0).abs() < 1e-6);
        assert!((total - 16.0).abs() < 1e-6);

        // Clock jump backwards clears stale points.
        h.push_raw(50_000.0, 0.1, 0.1, 40.0, 0.0);
        assert_eq!(h.len(), 1);
        assert_eq!(h.points()[0].t_ms, 50_000.0);
    }
}
