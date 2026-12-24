use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use lume_desktop::{default_runtime_dir, send_local_request};
use lume_protocol::{BtOp, LocalRequest, RadioKind, SidecarCodec, SidecarMode};

#[derive(Parser, Debug)]
#[command(name = "lume-ctl", about = "CLI client for lumed (lume-connect)")]
struct Cli {
    #[arg(long, env = "LUME_SOCKET")]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Command,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum RadioArg {
    Wifi,
    Data,
    Airplane,
}

impl From<RadioArg> for RadioKind {
    fn from(r: RadioArg) -> Self {
        match r {
            RadioArg::Wifi => RadioKind::Wifi,
            RadioArg::Data => RadioKind::Data,
            RadioArg::Airplane => RadioKind::Airplane,
        }
    }
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum BtOpArg {
    List,
    State,
    Connect,
    Disconnect,
    Religa,
}

impl From<BtOpArg> for BtOp {
    fn from(o: BtOpArg) -> Self {
        match o {
            BtOpArg::List => BtOp::List,
            BtOpArg::State => BtOp::State,
            BtOpArg::Connect => BtOp::Connect,
            BtOpArg::Disconnect => BtOp::Disconnect,
            BtOpArg::Religa => BtOp::Religa,
        }
    }
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Show daemon status and connected devices.
    Status,
    /// List online devices.
    Devices,
    /// Run a uid=2000 shell command on an Android device (replaces SSH + rish).
    Exec {
        device: String,
        #[arg(long, default_value_t = 15000)]
        timeout_ms: u64,
        /// Only sealed with the device's own key; else nothing is sent.
        #[arg(long)]
        require_key: bool,
        #[arg(required = true, trailing_var_arg = true)]
        command: Vec<String>,
    },
    /// Read phone status (battery, Wi-Fi, cell, radios), or toggle a radio.
    PhoneStatus {
        device: String,
        #[arg(long, value_enum)]
        set: Option<RadioArg>,
        #[arg(long)]
        state: Option<String>,
    },
    /// Bluetooth operations on an Android device (replaces BtCtl over SSH).
    Bt {
        device: String,
        #[arg(value_enum)]
        op: BtOpArg,
        #[arg(long)]
        mac: Option<String>,
        #[arg(long, default_value_t = 8000)]
        wait_ms: u64,
        #[arg(long, default_value_t = 3)]
        rounds: u32,
        #[arg(long, default_value_t = 0)]
        strong_ms: u64,
        #[arg(long, default_value_t = false)]
        hold: bool,
    },
    /// Switch shared Bluetooth headset to target device (pc | phone | tablet).
    Fone { target: String },
    /// Push text to clipboard across devices.
    Clip {
        text: String,
        #[arg(long)]
        secret: bool,
        #[arg(long)]
        to: Option<String>,
    },
    /// Publish a JSON event onto the modular satellite bus.
    Bus {
        topic: String,
        payload_json: String,
        #[arg(long)]
        to: Option<String>,
    },
    /// Send a Sidecar session offer to an Android peer via lumed.
    SidecarOffer {
        device: String,
        #[arg(long)]
        session_id: String,
        #[arg(long, value_delimiter = ',')]
        host_ips: Vec<String>,
        #[arg(long, default_value_t = 4785)]
        port: u16,
        #[arg(long)]
        auth_token: String,
        #[arg(long, default_value = "extend")]
        mode: String,
        #[arg(long, default_value = "hevc")]
        codec: String,
        #[arg(long, default_value_t = 1920)]
        width: u32,
        #[arg(long, default_value_t = 1200)]
        height: u32,
        #[arg(long, default_value_t = 60)]
        fps: u32,
        #[arg(long, default_value_t = 20_000)]
        bitrate_kbps: u32,
        #[arg(long, default_value_t = false)]
        usb_ready: bool,
    },
    /// Stop an active Sidecar session on an Android peer.
    SidecarStop {
        #[arg(long)]
        device: Option<String>,
        #[arg(long)]
        session_id: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
}

async fn seals(sock: &std::path::Path) -> bool {
    let status = send_local_request(sock, &LocalRequest::Status).await;
    status.is_ok_and(|s| s.data.is_some_and(|d| d["exec_seal"] == 1))
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let sock = cli
        .socket
        .unwrap_or_else(|| default_runtime_dir().join("lume-connect.sock"));

    let req = match cli.cmd {
        Command::Status => LocalRequest::Status,
        Command::Devices => LocalRequest::Devices,
        Command::Exec {
            device,
            timeout_ms,
            require_key,
            command,
        } => {
            // One from before the keys takes no notice of it, and sends the command in the open.
            if require_key && !seals(&sock).await {
                eprintln!("this lumed does not seal commands: nothing was sent");
                std::process::exit(1);
            }
            LocalRequest::Exec {
                device,
                command: command.join(" "),
                timeout_ms,
                require_key,
            }
        }
        Command::PhoneStatus { device, set, state } => match (set, state) {
            (Some(radio), Some(val)) => {
                let enabled = matches!(val.to_ascii_lowercase().as_str(), "on" | "1" | "true");
                LocalRequest::RadioSet {
                    device,
                    radio: radio.into(),
                    enabled,
                }
            }
            _ => LocalRequest::PhoneStatus { device },
        },
        Command::Bt {
            device,
            op,
            mac,
            wait_ms,
            rounds,
            strong_ms,
            hold,
        } => LocalRequest::Bt {
            device,
            op: op.into(),
            mac,
            wait_ms,
            rounds,
            strong_ms,
            hold,
        },
        Command::Fone { target } => LocalRequest::HeadsetSwitch { target },
        Command::Clip { text, secret, to } => LocalRequest::ClipSend { text, secret, to },
        Command::Bus {
            topic,
            payload_json,
            to,
        } => {
            let payload = match serde_json::from_str(&payload_json) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("invalid JSON payload: {e}");
                    std::process::exit(2);
                }
            };
            LocalRequest::BusPublish { topic, payload, to }
        }
        Command::SidecarOffer {
            device,
            session_id,
            host_ips,
            port,
            auth_token,
            mode,
            codec,
            width,
            height,
            fps,
            bitrate_kbps,
            usb_ready,
        } => LocalRequest::SidecarOffer {
            device,
            session_id,
            host_ips,
            port,
            auth_token,
            mode: if mode.eq_ignore_ascii_case("mirror") {
                SidecarMode::Mirror
            } else {
                SidecarMode::Extend
            },
            codec: if codec.eq_ignore_ascii_case("h264") {
                SidecarCodec::H264
            } else {
                SidecarCodec::Hevc
            },
            width,
            height,
            fps,
            bitrate_kbps,
            usb_ready,
        },
        Command::SidecarStop {
            device,
            session_id,
            reason,
        } => LocalRequest::SidecarStop {
            device,
            session_id,
            reason,
        },
    };

    let sealed_only = matches!(
        req,
        LocalRequest::Exec {
            require_key: true,
            ..
        }
    );
    match send_local_request(&sock, &req).await {
        Ok(resp) => {
            println!("{}", serde_json::to_string_pretty(&resp).unwrap());
            if sealed_only && resp.ok && resp.data.as_ref().is_none_or(|d| d["sealed"] != true) {
                eprintln!("the command did not go sealed");
                std::process::exit(1);
            }
            if !resp.ok {
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("error talking to lumed ({}): {e}", sock.display());
            std::process::exit(1);
        }
    }
}
