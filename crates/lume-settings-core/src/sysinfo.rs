//! What Settings → About shows: read from /etc, /proc and /sys directly;
//! only the Hyprland version, the GPU name (lspci) and the Mesa details
//! (glxinfo) take a process, once per read.

use std::process::Command;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SysInfo {
    pub os_name: String,
    pub kernel: String,
    pub wm_version: String,
    pub uptime: String,
    pub cpu_model: String,
    /// Physical cores and hardware threads (not nproc: that is the threads
    /// this process may run on, shrunk by any affinity).
    pub cpu_cores: u32,
    pub cpu_threads: u32,
    /// lspci's description, ids and revision stripped.
    pub gpu: String,
    pub memory_total: String,
    /// Mesa's marketing name, compute units and max clock (AMD only).
    pub gpu_name: String,
    pub gpu_cu: u32,
    pub gpu_mhz: u32,
    pub vram_mib: f64,
    pub gtt_mib: f64,
}

/// Reference Geekbench 6 scores per CPU model (averages of user runs, as
/// the QML page has them): (single, multi).
const BENCH_REF: &[(&str, u32, u32)] = &[("amd ryzen 7 7730u", 2027, 8485)];

impl SysInfo {
    pub fn read() -> SysInfo {
        let mut s = SysInfo {
            os_name: os_name(),
            kernel: read_trim("/proc/sys/kernel/osrelease").unwrap_or_else(|| "—".into()),
            wm_version: wm_version(),
            uptime: uptime(),
            cpu_model: cpu_model(),
            memory_total: memory_total(),
            gpu: gpu(),
            ..Default::default()
        };
        (s.cpu_cores, s.cpu_threads) = cores_threads();
        (s.vram_mib, s.gtt_mib) = vram_gtt();
        (s.gpu_name, s.gpu_cu, s.gpu_mhz) = mesa();
        s
    }

    pub fn cores_text(&self) -> String {
        if self.cpu_cores == 0 {
            return "—".into();
        }
        let mut t = format!("{} cores", self.cpu_cores);
        if self.cpu_threads > self.cpu_cores {
            t += &format!(" · {} threads", self.cpu_threads);
        }
        t
    }

    pub fn gpu_text(&self) -> String {
        if self.gpu_name.is_empty() {
            return self.gpu.clone();
        }
        let mut t = self.gpu_name.clone();
        // lspci's codename, the last capitalised word ("Barcelo").
        if let Some(chip) = self.gpu.split_whitespace().last()
            && chip.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && chip.chars().skip(1).all(|c| c.is_ascii_lowercase())
        {
            t += &format!(" ({chip})");
        }
        if self.gpu_cu > 0 {
            t += &format!(" · {} CU @ {:.1} GHz", self.gpu_cu, self.gpu_mhz as f64 / 1000.0);
        }
        t
    }

    pub fn vram_text(&self) -> String {
        if self.vram_mib <= 0.0 {
            return String::new();
        }
        let gb = |mib: f64| {
            let g = mib / 1024.0;
            if g >= 10.0 { format!("{}", g.round()) } else { format!("{g:.1}").trim_end_matches(".0").to_string() }
        };
        let mut t = format!("{} GB dedicated", gb(self.vram_mib));
        if self.gtt_mib > 0.0 {
            t += &format!(" · up to {} GB shared", gb(self.gtt_mib));
        }
        t
    }

    /// FP32 peak: CUs x 64 ALUs x 2 (FMA) x clock.
    pub fn gpu_tflops(&self) -> f64 {
        self.gpu_cu as f64 * 64.0 * 2.0 * self.gpu_mhz as f64 / 1e6
    }

    pub fn cpu_bench(&self) -> Option<(u32, u32)> {
        let m = self.cpu_model.to_lowercase();
        BENCH_REF.iter().find(|(k, _, _)| m.contains(k)).map(|&(_, s, mu)| (s, mu))
    }

    /// The text "Copy system info" puts on the clipboard.
    pub fn as_text(&self) -> String {
        let mut lines = vec![
            format!("Operating System: {}", self.os_name),
            format!("Kernel: {}", self.kernel),
            format!("Window Manager: {}", self.wm_version),
            format!("Uptime: {}", self.uptime),
            String::new(),
            format!("Processor: {}", self.cpu_model),
            format!("Cores: {}", self.cores_text()),
            format!("Graphics: {}", self.gpu_text()),
        ];
        let vram = self.vram_text();
        if !vram.is_empty() {
            lines.push(format!("Video memory: {vram}"));
        }
        if self.gpu_tflops() > 0.0 {
            lines.push(format!("GPU compute: {:.2} TFLOPS FP32", self.gpu_tflops()));
        }
        if let Some((s, m)) = self.cpu_bench() {
            lines.push(format!("Geekbench 6 (reference): {s} single · {m} multi"));
        }
        lines.push(format!("Memory: {}", self.memory_total));
        lines.join("\n")
    }
}

fn read_trim(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).stdin(std::process::Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn os_name() -> String {
    let raw = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    raw.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_else(|| "Unknown".into())
}

fn wm_version() -> String {
    if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
        return "LumeOS Compositor (lume-comp)".into();
    }
    let Some(raw) = output("hyprctl", &["version"]) else { return "Hyprland".into() };
    let first = raw.lines().next().unwrap_or("").trim();
    let t = match first.to_lowercase().find(" built ") {
        Some(i) => first[..i].trim(),
        None => first,
    };
    if t.is_empty() { "Hyprland".into() } else { t.to_string() }
}

/// `uptime -p` without the process: "3 hours, 12 minutes".
pub fn format_uptime(secs: u64) -> String {
    let (w, d, h, m) = (secs / 604800, secs / 86400 % 7, secs / 3600 % 24, secs / 60 % 60);
    let unit = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if w > 0 {
        parts.push(unit(w, "week"));
    }
    if d > 0 {
        parts.push(unit(d, "day"));
    }
    if h > 0 {
        parts.push(unit(h, "hour"));
    }
    if m > 0 || parts.is_empty() {
        parts.push(unit(m, "minute"));
    }
    parts.join(", ")
}

fn uptime() -> String {
    read_trim("/proc/uptime")
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map(|s| format_uptime(s as u64))
        .unwrap_or_else(|| "—".into())
}

fn cpu_model() -> String {
    let raw = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    raw.lines()
        .find_map(|l| l.strip_prefix("model name").and_then(|r| r.split_once(':')).map(|(_, v)| v.trim().to_string()))
        .unwrap_or_else(|| "—".into())
}

fn cores_threads() -> (u32, u32) {
    let Ok(dir) = std::fs::read_dir("/sys/devices/system/cpu") else { return (0, 0) };
    let mut cores = std::collections::HashSet::new();
    let mut threads = 0;
    for e in dir.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        let Some(n) = name.strip_prefix("cpu") else { continue };
        if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        threads += 1;
        let topo = e.path().join("topology");
        let core = std::fs::read_to_string(topo.join("core_id")).unwrap_or_default();
        let pkg = std::fs::read_to_string(topo.join("physical_package_id")).unwrap_or_default();
        cores.insert((pkg.trim().to_string(), core.trim().to_string()));
    }
    (cores.len() as u32, threads)
}

/// lspci's first VGA/3D/Display line, ids and revision stripped.
pub fn format_gpu(line: &str) -> String {
    let mut g = line.split_once(' ').map(|(_, r)| r).unwrap_or(line);
    if let Some((_, r)) = g.split_once(": ") {
        g = r;
    }
    let mut out = String::new();
    let mut rest = g;
    // Drop "[1002:15e7]"-style ids and "(rev c1)".
    while let Some(i) = rest.find(['[', '(']) {
        out.push_str(&rest[..i]);
        let close = if rest.as_bytes()[i] == b'[' { ']' } else { ')' };
        let inner_end = rest[i..].find(close).map(|j| i + j);
        let inner = &rest[i + 1..inner_end.unwrap_or(rest.len())];
        let drop = if close == ']' {
            inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':')
        } else {
            inner.starts_with("rev")
        };
        match inner_end {
            Some(j) => {
                if !drop {
                    out.push_str(&rest[i..=j]);
                }
                rest = &rest[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    let t = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() { "—".into() } else { t }
}

fn gpu() -> String {
    output("lspci", &["-nn"])
        .and_then(|o| {
            o.lines()
                .find(|l| l.contains("VGA") || l.contains("3D") || l.contains("Display"))
                .map(format_gpu)
        })
        .unwrap_or_else(|| "—".into())
}

fn memory_total() -> String {
    let raw = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kb: f64 = raw
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.0);
    if kb <= 0.0 {
        return "—".into();
    }
    let gb = kb / 1048576.0;
    if gb >= 10.0 || gb.fract() == 0.0 { format!("{} GB", gb.round()) } else { format!("{gb:.1} GB") }
}

fn vram_gtt() -> (f64, f64) {
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else { return (0.0, 0.0) };
    let mut cards: Vec<_> = dir.flatten().map(|e| e.path()).collect();
    cards.sort();
    for c in cards {
        let n = c.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !n.starts_with("card") || n.contains('-') {
            continue;
        }
        let dev = c.join("device");
        let num = |f: &str| std::fs::read_to_string(dev.join(f)).ok().and_then(|s| s.trim().parse::<f64>().ok());
        if let Some(v) = num("mem_info_vram_total") {
            return (v / 1048576.0, num("mem_info_gtt_total").unwrap_or(0.0) / 1048576.0);
        }
    }
    (0.0, 0.0)
}

/// Mesa's AMD_DEBUG=info: marketing name, compute units, max clock.
fn mesa() -> (String, u32, u32) {
    let Ok(out) = Command::new("glxinfo").arg("-B").env("AMD_DEBUG", "info").stdin(std::process::Stdio::null()).output()
    else {
        return (String::new(), 0, 0);
    };
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let mut name = String::new();
    let (mut cu, mut mhz) = (0, 0);
    for l in text.lines() {
        let l = l.trim();
        if let Some(v) = l.strip_prefix("marketing_name = ") {
            name = v.trim().to_string();
        } else if let Some(v) = l.strip_prefix("num_cu = ") {
            cu = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = l.strip_prefix("max_gpu_freq = ") {
            mhz = v.split(|c: char| !c.is_ascii_digit()).next().and_then(|d| d.parse().ok()).unwrap_or(0);
        }
    }
    (name, cu, mhz)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_like_uptime_p() {
        assert_eq!(format_uptime(30), "0 minutes");
        assert_eq!(format_uptime(3600 + 120), "1 hour, 2 minutes");
        assert_eq!(format_uptime(86400 * 8 + 60), "1 week, 1 day, 1 minute");
    }

    #[test]
    fn gpu_line() {
        let l = "04:00.0 VGA compatible controller [0300]: Advanced Micro Devices, Inc. [AMD/ATI] Barcelo [1002:15e7] (rev c1)";
        assert_eq!(format_gpu(l), "Advanced Micro Devices, Inc. [AMD/ATI] Barcelo");
    }
}
