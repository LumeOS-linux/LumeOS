use clap::{Parser, Subcommand};
use lume_universal::config::{Config, DeviceLink, Mode};
use lume_universal::wire::Edge;
use lume_universal::{Options, adb, run};
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "lume-universal", about = "Lume Universal Control (desktop mouse and keyboard on Android, over USB)")]
struct Args {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Run the service (the default).
    Run,
    /// List Android devices on the USB cable.
    Devices,
    /// Show the configuration.
    Show,
    /// Put a device beyond an edge of a desktop output.
    Link {
        serial: String,
        #[arg(long)]
        output: String,
        /// left, right, top or bottom
        #[arg(long)]
        edge: String,
        /// Px of push that take a drag of files across
        #[arg(long, default_value_t = 24)]
        resist: u16,
        /// The pointer crosses for a push of this many px past the edge...
        #[arg(long, default_value_t = lume_universal::config::DEFAULT_PUSH_PX)]
        push_px: u16,
        /// ...lasting at least this many ms...
        #[arg(long, default_value_t = lume_universal::config::DEFAULT_PUSH_MS)]
        push_ms: u16,
        /// ...with no pause longer than this many ms
        #[arg(long, default_value_t = lume_universal::config::DEFAULT_PUSH_GAP_MS)]
        push_gap_ms: u16,
        /// Android pointer speed setting, -7..=7 (default: read from the device)
        #[arg(long, allow_hyphen_values = true)]
        pointer_speed: Option<i32>,
        #[arg(long, default_value = "")]
        name: String,
        /// Stretch of the edge that crosses, in % from its top or left end
        #[arg(long, default_value_t = 0.0)]
        start: f64,
        #[arg(long, default_value_t = 100.0)]
        end: f64,
    },
    /// Stop using a device.
    Unlink { serial: String },
}

/// Sends SIGHUP to the running service (`lumed`, or `lume-universal run`) of
/// this user, so it picks the new configuration up.
fn reload_running() -> String {
    use std::os::unix::fs::MetadataExt;
    let me = std::process::id();
    let Ok(uid) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
        return "running service not reloaded".into();
    };
    let mut pids = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if pid == me || entry.metadata().ok().map(|m| m.uid()) != Some(uid) {
            continue;
        }
        let Ok(exe) = std::fs::read_link(entry.path().join("exe")) else {
            continue;
        };
        let args = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let args: Vec<&[u8]> = args.split(|b| *b == 0).filter(|a| !a.is_empty()).collect();
        let service = match exe.file_name().and_then(|n| n.to_str()) {
            Some("lumed") => true,
            // Only `lume-universal [run]`: the other commands die on SIGHUP.
            Some("lume-universal") => args.len() == 1 || args.get(1) == Some(&&b"run"[..]),
            _ => false,
        };
        if service {
            pids.push(pid);
        }
    }
    if pids.is_empty() {
        return "no running service (lumed) to reload".into();
    }
    for pid in &pids {
        let _ = std::process::Command::new("kill")
            .args(["-HUP", &pid.to_string()])
            .status();
    }
    format!("reloaded the running service (pid {pids:?})")
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let opts = Options::default();
    match Args::parse().cmd.unwrap_or(Cmd::Run) {
        Cmd::Run => run(opts).await?,
        Cmd::Devices => {
            let out = tokio::process::Command::new(adb::adb())
                .args(["devices", "-l"])
                .output()
                .await?;
            for d in adb::parse_devices(&String::from_utf8_lossy(&out.stdout)) {
                println!("{}\t{}", d.serial, d.model);
            }
        }
        Cmd::Show => {
            let cfg = Config::load(&opts.config)?;
            println!("{}", serde_json::to_string_pretty(&cfg)?);
        }
        Cmd::Link {
            serial,
            output,
            edge,
            resist,
            push_px,
            push_ms,
            push_gap_ms,
            pointer_speed,
            name,
            start,
            end,
        } => {
            let Some(side) = Edge::parse(&edge) else {
                return Err(format!("edge must be left, right, top or bottom, not {edge:?}").into());
            };
            let mut cfg = Config::load(&opts.config)?;
            // One link, in place of whatever the device had; what Settings
            // keeps for it (`peer`, `ui`...) stays.
            let old = cfg.devices.iter().find(|d| d.serial == serial);
            let link = DeviceLink {
                name,
                resist,
                push_px,
                push_ms,
                push_gap_ms,
                pointer_speed,
                start,
                end,
                peer: old.and_then(|d| d.peer.clone()),
                rest: old.map(|d| d.rest.clone()).unwrap_or_default(),
                ..DeviceLink::new(&serial, &output, side)
            };
            if link.links()[0].span().is_none() {
                return Err("the stretch must lie in 0..=100 and be at least 5 % long".into());
            }
            // In place: the order in the file gives the link ids.
            match cfg.devices.iter_mut().find(|d| d.serial == link.serial) {
                Some(d) => *d = link,
                None => cfg.devices.push(link),
            }
            let linked: Vec<&str> = cfg.universal_links().iter().map(|(_, d, _)| d.serial.as_str()).collect();
            for d in &cfg.devices {
                if d.mode == Mode::Universal && !d.links().is_empty() && !linked.contains(&d.serial.as_str()) {
                    eprintln!("warning: {} overlaps another device on that edge and stays unlinked", d.serial);
                }
            }
            cfg.save(&opts.config)?;
            println!("saved {}; {}", opts.config.display(), reload_running());
        }
        Cmd::Unlink { serial } => {
            let mut cfg = Config::load(&opts.config)?;
            cfg.devices.retain(|d| d.serial != serial);
            if cfg.devices.is_empty() {
                // No file, no socket: the compositor stops listening (opt-in).
                match std::fs::remove_file(&opts.config) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
                println!("removed {}; {}", opts.config.display(), reload_running());
            } else {
                cfg.save(&opts.config)?;
                println!("saved {}; {}", opts.config.display(), reload_running());
            }
        }
    }
    Ok(())
}
