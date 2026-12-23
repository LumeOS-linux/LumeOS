//! The machine's own numbers: processor, memory, disks, network, graphics
//! card, sensors and battery.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Look;
use super::read::{self, Disk, Times, Traffic, value};
use crate::procmon::Mem;

/// All of the machine at one moment. Rates are None until there are two
/// readings, sensors where there are none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct System {
    /// Seconds after the boot.
    pub at: f64,
    /// Percent of all the cores.
    pub user: Option<f32>,
    pub kernel: Option<f32>,
    /// Percent of each.
    pub cores: Vec<f32>,
    pub memory: Mem,
    /// Percent of the last ten seconds something waited for memory.
    pub pressure: f32,
    pub disk: Disk,
    /// Bytes a second, read and written.
    pub disk_rate: Option<(f64, f64)>,
    /// Through the machine's own interfaces.
    pub network: Traffic,
    /// Bytes a second, received and sent.
    pub network_rate: Option<(f64, f64)>,
    /// Only while the network is looked at.
    pub interfaces: Vec<Interface>,
    pub gpu: Option<Gpu>,
    /// Watts of the processor and its graphics.
    pub power: Option<f32>,
    pub cpu_temperature: Option<f32>,
    pub gpu_temperature: Option<f32>,
    /// Turns a minute of the fastest fan, none when stopped. Only while the
    /// fans are looked at.
    pub fan: Option<u32>,
    /// MHz, over the cores.
    pub clock: Option<u32>,
    pub battery: Option<Battery>,
    pub processes: u32,
    pub threads: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Gpu {
    /// Percent.
    pub busy: Option<f32>,
    pub memory: Option<u64>,
    pub memory_total: Option<u64>,
    /// The system's memory it uses.
    pub shared: Option<u64>,
    /// MHz.
    pub clock: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Battery {
    pub percent: u8,
    /// The kernel's word: Charging, Discharging, Full, Not charging.
    pub status: String,
    pub on_power: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Link {
    Wifi,
    #[default]
    Wired,
    Usb,
    Vpn,
    Machines,
    Containers,
}

impl Link {
    pub fn label(self) -> &'static str {
        match self {
            Link::Wifi => "Wi-Fi",
            Link::Wired => "Ethernet",
            Link::Usb => "USB Ethernet",
            Link::Vpn => "Tailscale",
            Link::Machines => "Virtual Machines",
            Link::Containers => "Docker Network",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Interface {
    pub device: String,
    pub link: Link,
    pub address: Option<String>,
    pub connected: bool,
    /// Mb/s, of a cable.
    pub speed: Option<u32>,
    pub traffic: Traffic,
}

pub(super) struct Machine {
    last: Option<f64>,
    cpu: Vec<Times>,
    disk: Disk,
    network: Traffic,
    sensors: Sensors,
    /// Whether a disk of /proc/diskstats is a whole one, a network's
    /// interface a device: asked once.
    whole: HashMap<String, bool>,
    device: HashMap<String, bool>,
}

/// Where this machine keeps its numbers, looked for once.
#[derive(Debug, Default)]
struct Sensors {
    cpu_temperature: Option<PathBuf>,
    gpu_temperature: Option<PathBuf>,
    fans: Vec<PathBuf>,
    power: Option<PathBuf>,
    gpu_clock: Option<PathBuf>,
    gpu: Option<PathBuf>,
    clocks: Vec<PathBuf>,
    battery: Option<PathBuf>,
    adapter: Option<PathBuf>,
    zram: Vec<PathBuf>,
}

fn children(dir: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    out.sort();
    out
}

fn named(path: &Path, prefix: &str) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix))
}

impl Sensors {
    fn find() -> Self {
        let mut out = Self::default();
        let there = |p: PathBuf| p.exists().then_some(p);
        for dir in children("/sys/class/hwmon") {
            // `fan1_input`, and not its limits nor its name.
            let inputs = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path());
            out.fans.extend(inputs.filter(|p| named(p, "fan") && p.to_string_lossy().ends_with("_input")));
            match value::<String>(dir.join("name")).unwrap_or_default().as_str() {
                "k10temp" | "zenpower" | "coretemp" | "cpu_thermal" => {
                    out.cpu_temperature = out.cpu_temperature.or_else(|| there(dir.join("temp1_input")));
                }
                "amdgpu" | "nouveau" | "i915" | "xe" => {
                    out.gpu_temperature = out.gpu_temperature.or_else(|| there(dir.join("temp1_input")));
                    out.power = out
                        .power
                        .or_else(|| there(dir.join("power1_average")))
                        .or_else(|| there(dir.join("power1_input")));
                    out.gpu_clock = out.gpu_clock.or_else(|| there(dir.join("freq1_input")));
                }
                _ => {}
            }
        }
        out.gpu = children("/sys/class/drm").into_iter().map(|c| c.join("device")).find(|d| d.join("gpu_busy_percent").exists());
        out.clocks = children("/sys/devices/system/cpu/cpufreq")
            .into_iter()
            .filter(|p| named(p, "policy"))
            .map(|p| p.join("scaling_cur_freq"))
            .collect();
        for dir in children("/sys/class/power_supply") {
            let kind = value::<String>(dir.join("type")).unwrap_or_default();
            // A mouse's or a keyboard's is of a device, not of the system.
            let device = value::<String>(dir.join("scope")).is_some_and(|s| s == "Device");
            match kind.as_str() {
                "Battery" if !device => out.battery = out.battery.or(Some(dir)),
                "Mains" => out.adapter = out.adapter.or(Some(dir)),
                _ => {}
            }
        }
        out.zram = children("/sys/block").into_iter().filter(|p| named(p, "zram")).map(|p| p.join("mm_stat")).collect();
        out
    }
}

impl Machine {
    pub fn new() -> Self {
        Self {
            last: None,
            cpu: Vec::new(),
            disk: Disk::default(),
            network: Traffic::default(),
            sensors: Sensors::find(),
            whole: HashMap::new(),
            device: HashMap::new(),
        }
    }

    /// When it was last read, in seconds after the boot.
    pub fn last(&self) -> Option<f64> {
        self.last
    }

    pub fn read(&mut self, now: f64, look: Look) -> System {
        let mut out = System { at: now, ..Default::default() };
        let span = self.last.map(|l| now - l).filter(|s| *s > 0.0);
        self.last = Some(now);

        let cpu = read::text("/proc/stat").map(|t| read::cpu_times(&t)).unwrap_or_default();
        let mut loads = self.cpu.iter().zip(&cpu).map(|(a, b)| read::load(*a, *b));
        if let Some((user, kernel)) = loads.next() {
            (out.user, out.kernel) = (Some(user), Some(kernel));
        }
        out.cores = loads.map(|(u, s)| u + s).collect();
        if out.cores.is_empty() {
            out.cores = vec![0.0; cpu.len().saturating_sub(1)];
        }
        self.cpu = cpu;

        out.gpu = self.gpu();
        out.memory = self.memory(out.gpu.and_then(|g| g.shared));
        out.pressure = read::text("/proc/pressure/memory").and_then(|t| read::pressure(&t)).unwrap_or(0.0);

        let whole = &mut self.whole;
        out.disk = read::text("/proc/diskstats")
            .map(|t| {
                // More than there are: some are gone.
                if whole.len() > t.lines().count() {
                    whole.clear();
                }
                read::diskstats(&t, |name| {
                    *whole.entry(name.to_string()).or_insert_with(|| {
                        let dir = Path::new("/sys/block").join(name);
                        // Loops, mapped volumes and zram have no device of their own.
                        dir.join("device").exists()
                    })
                })
            })
            .unwrap_or_default();
        out.disk_rate = span.map(|s| (rate(self.disk.read, out.disk.read, s), rate(self.disk.written, out.disk.written, s)));
        self.disk = out.disk;

        let net = read::text("/proc/net/dev").unwrap_or_default();
        let net = read::net_dev(&net);
        if self.device.len() > net.len() {
            self.device.clear();
        }
        for (name, traffic) in &net {
            let device = self
                .device
                .entry(name.to_string())
                .or_insert_with(|| Path::new("/sys/class/net").join(name).join("device").exists());
            if *device {
                out.network += *traffic;
            }
        }
        out.network_rate = span
            .map(|s| (rate(self.network.received, out.network.received, s), rate(self.network.sent, out.network.sent, s)));
        self.network = out.network;
        if look.network {
            out.interfaces = interfaces(&net);
        }

        let s = &self.sensors;
        let degrees = |p: &Option<PathBuf>| p.as_ref().and_then(value::<f32>).map(|v| v / 1000.0).filter(|v| *v > 0.0);
        out.cpu_temperature = degrees(&s.cpu_temperature);
        out.gpu_temperature = degrees(&s.gpu_temperature);
        if look.fans {
            out.fan = s.fans.iter().filter_map(value).max();
        }
        out.power = s.power.as_ref().and_then(value::<f32>).map(|v| v / 1e6);
        let clocks: Vec<u64> = s.clocks.iter().filter_map(value).collect();
        out.clock = (!clocks.is_empty()).then(|| (clocks.iter().sum::<u64>() / clocks.len() as u64 / 1000) as u32);
        out.battery = s.battery.as_ref().and_then(|dir| {
            let status: String = value(dir.join("status"))?;
            let on_power = match &s.adapter {
                Some(a) => value::<u8>(a.join("online")) == Some(1),
                None => status != "Discharging",
            };
            Some(Battery { percent: value(dir.join("capacity"))?, status, on_power })
        });
        out
    }

    fn gpu(&self) -> Option<Gpu> {
        let dir = self.sensors.gpu.as_ref()?;
        let bytes = |f: &str| value(dir.join(f));
        Some(Gpu {
            busy: value(dir.join("gpu_busy_percent")),
            memory: bytes("mem_info_vram_used"),
            memory_total: bytes("mem_info_vram_total"),
            shared: bytes("mem_info_gtt_used"),
            clock: self.sensors.gpu_clock.as_ref().and_then(value::<u64>).map(|hz| (hz / 1_000_000) as u32),
        })
    }

    /// The same parts the bar's island tells (scripts/procmon.py `read_mem`).
    fn memory(&self, gpu: Option<u64>) -> Mem {
        let text = read::text("/proc/meminfo").unwrap_or_default();
        let of: HashMap<&str, u64> = text
            .lines()
            .filter_map(|l| {
                let (key, v) = l.split_once(':')?;
                Some((key, v.split_ascii_whitespace().next()?.parse::<u64>().ok()? * 1024))
            })
            .collect();
        let get = |key: &str| of.get(key).copied().unwrap_or(0);
        let total = get("MemTotal");
        let available = get("MemAvailable");
        let used = total.saturating_sub(available);
        let gpu = of.get("GPUActive").copied().or(gpu).unwrap_or(0);
        let gpu_pool = get("GPUReclaim");
        let kernel = ["SUnreclaim", "KernelStack", "PageTables", "SecPageTables", "Percpu"].map(get).iter().sum();
        let zram = self
            .sensors
            .zram
            .iter()
            .filter_map(|p| read::text(p)?.split_ascii_whitespace().nth(2)?.parse::<u64>().ok())
            .sum();
        let (apps, shared) = (get("AnonPages"), get("Shmem"));
        Mem {
            total,
            used,
            available,
            apps,
            shared,
            gpu,
            gpu_pool,
            kernel,
            zram,
            cache: used.saturating_sub(apps + shared + gpu + gpu_pool + kernel + zram),
            swap_total: get("SwapTotal"),
            swap_used: get("SwapTotal").saturating_sub(get("SwapFree")),
        }
    }
}

fn rate(before: u64, now: u64, span: f64) -> f64 {
    now.saturating_sub(before) as f64 / span
}

/// The ones a person would name: not the loopback, nor each container's and
/// guest's end of a bridge.
fn interfaces(net: &[(&str, Traffic)]) -> Vec<Interface> {
    let addresses = addresses();
    net.iter()
        .filter_map(|(name, traffic)| {
            if *name == "lo" || name.starts_with("veth") || name.starts_with("vnet") {
                return None;
            }
            let dir = Path::new("/sys/class/net").join(name);
            let device = dir.join("device").exists();
            let state: String = value(dir.join("operstate")).unwrap_or_default();
            let up = state != "down";
            if !device && !up {
                return None;
            }
            let link = link(name, device, dir.join("wireless").exists(), dir.join("device/bInterfaceNumber").exists());
            Some(Interface {
                device: name.to_string(),
                link,
                address: addresses.get(*name).cloned(),
                connected: up,
                speed: value::<i64>(dir.join("speed")).filter(|v| device && *v > 0).map(|v| v as u32),
                traffic: *traffic,
            })
        })
        .collect()
}

fn link(name: &str, device: bool, wireless: bool, usb: bool) -> Link {
    match () {
        () if wireless => Link::Wifi,
        () if device && usb => Link::Usb,
        () if device => Link::Wired,
        () if name.starts_with("tailscale") || name.starts_with("wg") || name.starts_with("tun") => Link::Vpn,
        () if name.starts_with("virbr") => Link::Machines,
        () => Link::Containers,
    }
}

/// The first IPv4 address of each interface.
fn addresses() -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut list = std::ptr::null_mut::<libc::ifaddrs>();
    // SAFETY: the list is walked while it lives and freed once; an address is
    // read as what its family says it is.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut at = list;
        while let Some(entry) = at.as_ref() {
            at = entry.ifa_next;
            if entry.ifa_addr.is_null() || i32::from((*entry.ifa_addr).sa_family) != libc::AF_INET {
                continue;
            }
            let name = std::ffi::CStr::from_ptr(entry.ifa_name).to_string_lossy().into_owned();
            let v4 = entry.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned();
            let ip = std::net::Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr));
            out.entry(name).or_insert_with(|| ip.to_string());
        }
        libc::freeifaddrs(list);
    }
    out
}

/// The processes that keep the machine awake now (logind's inhibitors of
/// sleep or idle that block). The bus is kept between two questions; one that
/// has no answer in time is let go.
pub async fn sleep_blockers() -> zbus::Result<HashSet<u32>> {
    static BUS: tokio::sync::Mutex<Option<zbus::Connection>> = tokio::sync::Mutex::const_new(None);
    const PATIENCE: Duration = Duration::from_secs(2);

    let mut kept = BUS.lock().await;
    let work = async {
        let bus = match kept.take() {
            Some(bus) => bus,
            None => zbus::Connection::system().await?,
        };
        let pids = blockers(&bus).await?;
        Ok((bus, pids))
    };
    let late = |_| Err(zbus::Error::Failure("no answer".into()));
    let (bus, pids) = tokio::time::timeout(PATIENCE, work).await.unwrap_or_else(late)?;
    *kept = Some(bus);
    Ok(pids)
}

async fn blockers(bus: &zbus::Connection) -> zbus::Result<HashSet<u32>> {
    let reply = bus
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "ListInhibitors",
            &(),
        )
        .await?;
    let list: Vec<(String, String, String, String, u32, u32)> = reply.body().deserialize()?;
    Ok(list
        .into_iter()
        .filter(|(what, _, _, mode, ..)| mode == "block" && what.split(':').any(|w| w == "sleep" || w == "idle"))
        .map(|(.., pid)| pid)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interface_goes_by_what_it_is() {
        assert_eq!(link("wlan0", true, true, false), Link::Wifi);
        assert_eq!(link("enp2s0", true, false, false), Link::Wired);
        assert_eq!(link("enp5s0f3u2u2", true, false, true), Link::Usb);
        assert_eq!(link("tailscale0", false, false, false), Link::Vpn);
        assert_eq!(link("virbr0", false, false, false), Link::Machines);
        assert_eq!(link("br-67f33b8f418e", false, false, false), Link::Containers);
    }

    #[test]
    fn a_counter_that_went_back_is_no_rate() {
        assert_eq!(rate(100, 300, 2.0), 100.0);
        assert_eq!(rate(300, 100, 2.0), 0.0);
    }

    #[test]
    fn the_parts_of_the_memory_are_within_it() {
        let mut m = Machine::new();
        let s = m.read(1.0, Look { network: true, ..Default::default() });
        let mem = s.memory;
        assert!(mem.total > 0 && mem.used <= mem.total);
        assert!(s.user.is_none() && s.disk_rate.is_none(), "one reading is no rate");
        assert!(s.interfaces.iter().all(|i| i.device != "lo"));
        let s = m.read(2.0, Look::default());
        assert!(s.user.is_some() && s.disk_rate.is_some() && s.interfaces.is_empty());
    }
}
