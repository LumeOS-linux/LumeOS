use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use lume_desktop::{default_runtime_dir, send_local_request};
use lume_protocol::{LocalRequest, SidecarCodec, SidecarMode};
use lume_sidecar::DEFAULT_SIDECAR_PORT;
use lume_sidecar::control;
use lume_sidecar::door::{self, Door};
use lume_sidecar::mirror::{MirrorConfig, run_android_mirror};
use lume_sidecar::nets;
use lume_sidecar::server::{ServerAuth, run_server};
use lume_sidecar::usb::{
    HOSTS_TOPIC, announced_ips, discover_host_ips, hosts_payload, remove_adb_reverse,
    setup_adb_reverse,
};
use tokio::net::TcpListener;
use tracing::{debug, info, warn};
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(
    name = "lume-sidecar",
    about = "Native low-latency Sidecar display host for LumeOS (Hyprland + VA-API + multitouch/stylus)"
)]
struct Cli {
    /// Only this address, for test benches. Without it: the cable, the home network and Tailscale,
    /// each on its own interface.
    #[arg(long, env = "LUME_SIDECAR_BIND")]
    bind: Option<String>,

    /// Shared secret token (defaults to ~/.config/lume-connect/token).
    #[arg(long, env = "LUME_TOKEN")]
    token: Option<String>,

    /// Path to file containing the shared token.
    #[arg(long, env = "LUME_TOKEN_FILE")]
    token_file: Option<PathBuf>,

    /// Path to lumed local Unix socket for 1-click signaling.
    #[arg(long, env = "LUME_SOCKET")]
    socket: Option<PathBuf>,

    /// The addresses to tell the paired devices, as `ip,ip:port`, instead of the ones found here:
    /// for a listener that is reached through a forward (a port mapping, a VM).
    #[arg(long, env = "LUME_SIDECAR_ANNOUNCE")]
    announce: Option<String>,

    /// Automatically configure `adb reverse` when an Android device is plugged in over USB.
    #[arg(long, default_value_t = true)]
    usb: bool,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum ModeArg {
    Extend,
    Mirror,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CodecArg {
    Hevc,
    H264,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Run as a persistent Sidecar host waiting for Android tablets/phones to connect.
    Serve,
    /// Start Sidecar and send a 1-click SidecarOffer to a paired Android peer via lumed.
    Connect {
        /// Target device_id known to lumed (e.g. "tablet" or "phone").
        device: String,
        #[arg(long, value_enum, default_value_t = ModeArg::Extend)]
        mode: ModeArg,
        #[arg(long, value_enum, default_value_t = CodecArg::Hevc)]
        codec: CodecArg,
        #[arg(long, default_value_t = 1920)]
        width: u32,
        #[arg(long, default_value_t = 1200)]
        height: u32,
        #[arg(long, default_value_t = 60)]
        fps: u32,
        #[arg(long, default_value_t = 20_000)]
        bitrate_kbps: u32,
    },
    /// Mirror an Android screen onto this desktop (100% native zero-copy VA-API DMA-BUF -> Wayland).
    Mirror {
        /// Remote device_id managed by lumed (e.g. "s22" or "tab") — zero ADB, works over LAN & 4G!
        #[arg(long)]
        device: Option<String>,
        /// Specific ADB serial (defaults to first USB or wireless ADB device when --device is omitted).
        #[arg(long)]
        serial: Option<String>,
        /// Force streaming through lume-relay WSS binary bridge (auto-selected on 4G/off-LAN).
        #[arg(long, default_value_t = false)]
        relay: bool,
        /// Override lume-relay WSS URL (defaults to LUME_RELAY_URL / ~/.config/lume-connect/env).
        #[arg(long, env = "LUME_RELAY_URL")]
        relay_url: Option<String>,
        /// Video codec (`h265` or `h264`).
        #[arg(long, default_value = "h265")]
        codec: String,
        /// Maximum long-edge resolution in pixels.
        #[arg(long, default_value_t = 1600)]
        max_size: u32,
        /// Maximum FPS (0 = auto-detect device native refresh rate, capped at 60 on relay/4G).
        #[arg(long, default_value_t = 0)]
        max_fps: u32,
        /// Target video bitrate in Mbps (0 = auto: 24 USB, 16 LAN, 8 relay/4G).
        #[arg(long, default_value_t = 0)]
        bitrate_mbps: u32,
        /// Turn the physical Android screen off while mirroring.
        #[arg(long, default_value_t = false)]
        screen_off: bool,
        /// Optional virtual secondary Android display (e.g. "1600x1000/240").
        #[arg(long)]
        new_display: Option<String>,
    },
    /// The devices let in, and the networks listened on or left out, as JSON.
    Status,
    /// Forget a device: its session ends now, and the next time it is asked about.
    Forget {
        device: String,
        /// Only at this address.
        #[arg(long)]
        addr: Option<std::net::IpAddr>,
    },
    /// Ask about new devices for the next two minutes, also after a «Not now». Lets nobody in.
    AllowNew,
    /// Check host readiness (Hyprland, /dev/uinput, GStreamer VA-API, ADB USB).
    Doctor,
}

fn load_master_token(cli: &Cli) -> Option<String> {
    if let Some(ref t) = cli.token
        && !t.trim().is_empty()
    {
        return Some(t.trim().to_string());
    }
    let path = cli.token_file.clone().unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        PathBuf::from(home).join(".config/lume-connect/token")
    });
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    if matches!(cli.cmd, Some(Cmd::Doctor)) {
        run_doctor().await;
        return;
    }

    if let Some(request) = control_request(&cli) {
        if let Err(e) = tell_service(request).await {
            eprintln!("lume-sidecar: {e}");
            std::process::exit(1);
        }
        return;
    }

    let relay_token = load_master_token(&cli);
    if let Some(Cmd::Mirror {
        device,
        serial,
        relay,
        relay_url,
        codec,
        max_size,
        max_fps,
        bitrate_mbps,
        screen_off,
        new_display,
    }) = cli.cmd
    {
        let cfg = MirrorConfig {
            device,
            serial,
            force_relay: relay,
            relay_url,
            relay_token,
            codec,
            max_size,
            max_fps,
            bitrate_mbps,
            screen_off,
            stay_awake: true,
            new_display,
        };
        if let Err(e) = run_android_mirror(cfg) {
            eprintln!("lume-sidecar mirror failed: {e}");
            std::process::exit(1);
        }
        return;
    }

    let listening = match &cli.bind {
        Some(bind) => TcpListener::bind(bind).await.and_then(|l| {
            let addr = l.local_addr()?;
            Ok((nets::listen_fixed(l), addr.port(), Announced::Fixed(addr.ip())))
        }),
        None => nets::listen(DEFAULT_SIDECAR_PORT)
            .map(|(incoming, there)| (incoming, DEFAULT_SIDECAR_PORT, Announced::Interfaces(there))),
    };
    let (incoming, port, announced) = match listening {
        Ok(l) => l,
        Err(e) => {
            let on = cli.bind.as_deref().unwrap_or("the loopback");
            eprintln!("failed to bind Sidecar TCP listener on {on}: {e}");
            std::process::exit(1);
        }
    };
    info!(port, "lume-sidecar server listening");
    let runtime = match control::dir().and_then(|d| Ok((control::lock(&d)?, d))) {
        Ok((Some(lock), d)) => (lock, d),
        Ok((None, _)) => {
            eprintln!("another lume-sidecar is running");
            std::process::exit(1);
        }
        // Without them a device could not be forgotten for sure.
        Err(e) => {
            eprintln!("the lock of lume-sidecar cannot be had: {e}");
            std::process::exit(1);
        }
    };
    let (_lock, runtime) = runtime;
    // The consent card of the bar is not there yet: until then nobody new comes in.
    let door = Door::that_cannot_ask();
    let there = match &announced {
        Announced::Interfaces(there) => Some(there.clone()),
        _ => None,
    };
    if let Err(e) = control::serve(&runtime, door.clone(), there) {
        eprintln!("the control socket of lume-sidecar cannot be made: {e}");
        std::process::exit(1);
    }
    // No session yet: whatever a previous run left pauses no device.
    lume_sidecar::presence::reset(port);

    let usb_serials = if cli.usb {
        let initial = setup_adb_reverse(port).await;
        let door = door.clone();
        // Periodically refresh `adb reverse` so replugging USB-C restores wired Sidecar automatically.
        tokio::spawn(async move {
            let mut known: std::collections::HashSet<String> = initial.into_iter().collect();
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let current: std::collections::HashSet<String> =
                    door.cables(true).await.unwrap_or_default().into_iter().collect();
                if current != known {
                    let refreshed = setup_adb_reverse(port).await;
                    known = refreshed.into_iter().collect();
                }
            }
        });
        lume_sidecar::usb::adb_connected_serials().await
    } else {
        Vec::new()
    };

    let auth = ServerAuth::new(load_master_token(&cli));

    if let Some(Cmd::Connect {
        device,
        mode,
        codec,
        width,
        height,
        fps,
        bitrate_kbps,
    }) = cli.cmd
    {
        let session_id = Uuid::new_v4().to_string();
        let ephemeral_token = Uuid::new_v4().simple().to_string();
        auth.register_session_token(ephemeral_token.clone()).await;

        let usb_ready = !usb_serials.is_empty();
        let host_ips = discover_host_ips(usb_ready).await;
        let sock = cli
            .socket
            .clone()
            .unwrap_or_else(|| default_runtime_dir().join("lume-connect.sock"));

        let req = LocalRequest::SidecarOffer {
            device: device.clone(),
            session_id,
            host_ips,
            port,
            auth_token: ephemeral_token,
            mode: match mode {
                ModeArg::Extend => SidecarMode::Extend,
                ModeArg::Mirror => SidecarMode::Mirror,
            },
            codec: match codec {
                CodecArg::Hevc => SidecarCodec::Hevc,
                CodecArg::H264 => SidecarCodec::H264,
            },
            width,
            height,
            fps,
            bitrate_kbps,
            usb_ready,
        };

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            match send_local_request(&sock, &req).await {
                Ok(resp) if resp.ok => {
                    info!(%device, "SidecarOffer accepted by Android peer");
                }
                Ok(resp) => {
                    warn!(%device, error = ?resp.error, "SidecarOffer rejected");
                }
                Err(e) => {
                    warn!(%device, error = %e, "could not reach lumed for SidecarOffer");
                }
            }
        });
    }

    let sock = cli
        .socket
        .clone()
        .unwrap_or_else(|| default_runtime_dir().join("lume-connect.sock"));
    let announced = match cli.announce.as_deref().and_then(parse_announce) {
        Some((ips, port)) => Announced::Told(ips, port),
        None => announced,
    };
    tokio::spawn(announce_hosts(sock, announced, port));

    // systemd stops it with SIGTERM: the reverse and the sessions file are
    // cleaned up then too (Universal Control resumes at once).
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    let stopped_listening = tokio::select! {
        () = run_server(incoming, auth, door) => true,
        _ = tokio::signal::ctrl_c() => {
            info!("received Ctrl-C, shutting down lume-sidecar");
            false
        }
        _ = terminate => {
            info!("received SIGTERM, shutting down lume-sidecar");
            false
        }
    };

    if !usb_serials.is_empty() {
        remove_adb_reverse(&usb_serials, port).await;
    }
    lume_sidecar::presence::reset(port);

    if stopped_listening {
        eprintln!("lume-sidecar stopped listening");
        std::process::exit(1);
    }
}

/// What a command asks of the running service; `None` for those that do not.
fn control_request(cli: &Cli) -> Option<control::Request> {
    match cli.cmd.as_ref()? {
        Cmd::Status => Some(control::Request::Status),
        Cmd::Forget { device, addr } => {
            Some(control::Request::Forget { device_id: device.clone(), addr: *addr })
        }
        Cmd::AllowNew => Some(control::Request::AllowNew),
        _ => None,
    }
}

async fn tell_service(request: control::Request) -> Result<(), String> {
    let known = door::known_path().ok_or("no HOME")?;
    let dir = control::dir().map_err(|e| e.to_string())?;
    let forgets = matches!(request, control::Request::Forget { .. });
    match control::ask(&dir, &known, request).await {
        Ok(reply) => {
            println!("{reply}");
            Ok(())
        }
        Err(e) if forgets => Err(format!("NOT finished, the device may still be in: {e}")),
        Err(e) => Err(e),
    }
}

/// Where the devices are told to dial.
enum Announced {
    /// `--announce`.
    Told(Vec<String>, u16),
    /// `--bind`.
    Fixed(std::net::IpAddr),
    /// The interfaces listened on now.
    Interfaces(tokio::sync::watch::Receiver<nets::Nets>),
}

/// Tells the paired devices, through lumed and the Lume Connect bus, where this Sidecar listens:
/// when the addresses change (Wi-Fi swapped, Tailscale up) and once a minute (an app that came
/// online in between, or a lumed that restarted). An unreachable lumed is not an error: USB, and
/// the paired host, still work.
/// `ip,ip:port` of `--announce`; `None` (and a warning) when it does not read.
fn parse_announce(s: &str) -> Option<(Vec<String>, u16)> {
    let parsed = s.rsplit_once(':').and_then(|(ips, port)| {
        let port: u16 = port.trim().parse().ok().filter(|p| *p > 0)?;
        let ips: Vec<String> = ips
            .split(',')
            .map(|ip| ip.trim().to_string())
            .filter(|ip| ip.parse::<std::net::IpAddr>().is_ok())
            .collect();
        (!ips.is_empty()).then_some((ips, port))
    });
    if parsed.is_none() {
        warn!(announce = %s, "LUME_SIDECAR_ANNOUNCE is not `ip,ip:port`: announcing what is found here");
    }
    parsed
}

async fn announce_hosts(
    sock: PathBuf,
    announced: Announced,
    port: u16,
) {
    const CHECK: std::time::Duration = std::time::Duration::from_secs(5);
    const AGAIN: std::time::Duration = std::time::Duration::from_secs(60);
    let mut last: Option<(Vec<String>, std::time::Instant)> = None;
    loop {
        let (ips, port) = match &announced {
            Announced::Told(ips, port) => (ips.clone(), *port),
            Announced::Fixed(bind) => (announced_ips(*bind, &discover_host_ips(false).await), port),
            Announced::Interfaces(there) => (nets::addresses(&there.borrow().heard), port),
        };
        let due = match &last {
            None => true,
            Some((prev, at)) => prev != &ips || at.elapsed() >= AGAIN,
        };
        if due && !ips.is_empty() {
            let req = LocalRequest::BusPublish {
                topic: HOSTS_TOPIC.into(),
                payload: hosts_payload(&ips, port),
                to: None,
            };
            match send_local_request(&sock, &req).await {
                Ok(resp) if resp.ok => {
                    if last.as_ref().is_none_or(|(prev, _)| prev != &ips) {
                        info!(?ips, port, "told the paired devices where the Sidecar listens");
                    }
                    last = Some((ips, std::time::Instant::now()));
                }
                Ok(resp) => debug!(error = ?resp.error, "lumed did not pass the Sidecar addresses on"),
                Err(e) => debug!(error = %e, "lumed not reachable for the Sidecar addresses"),
            }
        }
        tokio::time::sleep(CHECK).await;
    }
}

async fn run_doctor() {
    println!("=== Lume Sidecar Doctor ===");
    match lume_sidecar::hypr::list_monitors().await {
        Ok(ms) => println!("[OK] Hyprland reachable ({} monitors)", ms.len()),
        Err(e) => println!("[FAIL] Hyprland: {e}"),
    }
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/uinput")
    {
        Ok(_) => println!("[OK] /dev/uinput writable (multitouch + stylus + keyboard ready)"),
        Err(e) => println!("[WARN] /dev/uinput not writable ({e}) — add user to uinput/input group"),
    }
    let hevc = lume_sidecar::encoder::VideoEncoder::pick_codec(&[SidecarCodec::Hevc]);
    let h264 = lume_sidecar::encoder::VideoEncoder::pick_codec(&[SidecarCodec::H264]);
    println!("[OK] Preferred video encoders: HEVC->{hevc:?}, H264->{h264:?}");
    let serials = lume_sidecar::usb::adb_connected_serials().await;
    if serials.is_empty() {
        println!("[INFO] No USB ADB device attached (LAN/Tailscale mode available)");
    } else {
        println!("[OK] USB Sidecar devices ready: {serials:?}");
    }
    let ips = discover_host_ips(!serials.is_empty()).await;
    println!("[INFO] Candidate host endpoints: {ips:?}");
}

#[cfg(test)]
mod tests {
    use super::parse_announce;

    #[test]
    fn announce_reads_ips_and_one_port() {
        assert_eq!(
            parse_announce("192.168.0.111,100.85.137.118:14786"),
            Some((vec!["192.168.0.111".into(), "100.85.137.118".into()], 14786))
        );
        assert_eq!(parse_announce("192.168.0.111"), None);
        assert_eq!(parse_announce("gr08.lan:4785"), None);
        assert_eq!(parse_announce("192.168.0.111:0"), None);
    }
}
