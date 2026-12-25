use std::path::PathBuf;

use clap::{Parser, Subcommand};
use lume_desktop::{DaemonConfig, default_runtime_dir, pair_keys, run_daemon};
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(name = "lumed", about = "Lume Connect desktop daemon")]
struct Args {
    #[arg(long, env = "LUME_DEVICE_ID", default_value = "desktop")]
    device_id: String,

    #[arg(long, env = "LUME_DEVICE_NAME", default_value = "Desktop")]
    device_name: String,

    #[arg(long, env = "LUME_TOKEN")]
    token: Option<String>,

    #[arg(long, env = "LUME_TOKEN_FILE")]
    token_file: Option<PathBuf>,

    /// Direct WebSocket listener for Tailscale / Bluetooth PAN.
    #[arg(long, env = "LUME_DIRECT_BIND", default_value = "0.0.0.0:4780")]
    direct_bind: String,

    /// Optional VPS WebSocket/TLS relay URL (e.g. wss://relay.example.com/ws).
    #[arg(long, env = "LUME_RELAY_URL")]
    relay_url: Option<String>,

    /// Local Unix socket path for lume-ctl and local integrations.
    #[arg(long, env = "LUME_SOCKET")]
    socket: Option<PathBuf>,

    /// Path to write online device state JSON.
    #[arg(long, env = "LUME_STATE_FILE")]
    state_file: Option<PathBuf>,

    /// Optional Bluetooth MAC of shared headset (e.g. wireless earbuds).
    #[arg(long, env = "LUME_HEADSET_MAC")]
    headset_mac: Option<String>,

    /// The devices' own keys, the ones the relay never learns.
    #[arg(long, env = "LUME_PAIR_KEYS")]
    pair_keys: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Writes down, once, the devices paired before there were keys: they go on as they were until
    /// the cable brings theirs. Refuses when they were written down already, and while lumed runs.
    MigrateLegacy {
        /// The settings that name them (phone_device_id, tablet_device_id).
        #[arg(long)]
        settings: Option<PathBuf>,
    },
}

/// `~/.config/<rest>`; without a home there is no such file, and none is guessed.
fn config(rest: &str) -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config").join(rest))
        .ok_or_else(|| "HOME is not set".to_string())
}

#[tokio::main]
#[allow(deprecated)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let args = Args::parse();
    let rt = default_runtime_dir();
    let socket_path = args.socket.unwrap_or_else(|| rt.join("lume-connect.sock"));
    let keys = match args.pair_keys {
        Some(p) => p,
        None => config("lume-connect/pair-keys.json")?,
    };
    // Before anything is written, and until the end.
    let _one = pair_keys::claim(&rt, &socket_path)?;
    if let Some(Command::MigrateLegacy { settings }) = args.command {
        let settings = match settings {
            Some(p) => p,
            None => config("lumeos/settings.json")?,
        };
        for id in pair_keys::migrate_legacy(&keys, &settings)? {
            println!("{id}: as before, until the cable brings its key");
        }
        return Ok(());
    }
    let token = match (args.token, args.token_file) {
        (Some(t), _) => t.trim().to_string(),
        (None, Some(path)) => std::fs::read_to_string(path)?.trim().to_string(),
        (None, None) => {
            let default_path = std::env::var("HOME")
                .map(|h| PathBuf::from(h).join(".config/lume-connect/token"))
                .unwrap_or_else(|_| PathBuf::from("/etc/lume-connect/token"));
            std::fs::read_to_string(&default_path)
                .map_err(|e| format!("failed to read token from {}: {e}", default_path.display()))?
                .trim()
                .to_string()
        }
    };

    let cfg = DaemonConfig {
        device_id: args.device_id,
        device_name: args.device_name,
        token,
        direct_bind: if args.direct_bind.is_empty() {
            None
        } else {
            Some(args.direct_bind)
        },
        relay_url: args.relay_url.filter(|s| !s.trim().is_empty()),
        socket_path,
        state_file: args
            .state_file
            .unwrap_or_else(|| rt.join("lume-devices.json")),
        pair_keys: std::sync::Arc::new(pair_keys::PairKeys::open(keys)),
        headset_mac: args.headset_mac.filter(|s| !s.trim().is_empty()),
        enable_clipboard_watcher: true,
        came_online: std::sync::Arc::default(),
    };

    // Universal Control runs inside lumed. Until a device is linked
    // (`lume-universal link ...`, which sends SIGHUP) it only waits for that
    // signal: no adb server is started behind the user's back, and the signal
    // never kills lumed.
    let mut universal = lume_universal::Options::default();
    // Without the cable only with a device that has its own key. The pairing token is not one:
    // the relay checks it, and could be this desktop to the phone.
    universal.net.keys = Some(cfg.pair_keys.clone());
    universal.net.lumed = cfg.socket_path.clone();
    universal.net.online = cfg.came_online.clone();
    if std::env::var("LUME_UNIVERSAL").as_deref() != Ok("0") {
        tokio::spawn(async move {
            if let Err(e) = lume_universal::run(universal).await {
                tracing::warn!(error = %e, "universal control stopped");
            }
        });
    }

    run_daemon(cfg).await?;
    // Told to end: at once, as ever, whatever Universal Control waits for.
    std::process::exit(0)
}
