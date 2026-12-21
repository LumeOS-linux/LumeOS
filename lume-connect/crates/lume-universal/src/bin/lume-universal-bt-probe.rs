//! Standalone probe binary for `bt.rs` (BLE HOGP peripheral on BlueZ).
//!
//! Built only when `--features bt` is enabled so `lume-universal` (default
//! features) and `lumed` do not pull `zbus`. Used by the `btvirt` virtual-
//! controller test suite (Phase 2.3) and bench radio validation (Phase 2.4).

use std::sync::Arc;

use clap::{Parser, Subcommand};
use lume_universal::hid::{self, KeyboardReport, MouseReport};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing_subscriber::EnvFilter;

#[path = "../bt.rs"]
mod bt;

use bt::{
    HogpConfig, HogpServer, PairingAgent, PairingRequest, PairingResponse, PeerEvent, connect_bus,
    list_adapters,
};

#[derive(Parser)]
#[command(name = "lume-universal-bt-probe", about = "BLE HOGP peripheral probe for lume-universal")]
struct Cli {
    /// Override D-Bus system bus address (e.g. unix:path=/tmp/... for btvirt benches).
    #[arg(long, global = true)]
    bus: Option<String>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Lists local BlueZ adapters and checks whether they can host BLE HOGP.
    Inspect,
    /// Runs the BLE HOGP peripheral server and optionally reads JSON commands on stdin.
    Serve {
        /// Adapter name (`hci0`) or BlueZ object path (`/org/bluez/hci0`).
        #[arg(long)]
        adapter: Option<String>,
        /// BLE advertised local name.
        #[arg(long, default_value = "Lume Universal")]
        name: String,
        /// Start advertising on startup (non-discoverable unless `--discoverable` is set).
        #[arg(long)]
        advertise: bool,
        /// Mark initial advertisement as discoverable (implies `--advertise`).
        #[arg(long)]
        discoverable: bool,
        /// Timeout in seconds for discoverable advertisements (0 = no timeout).
        #[arg(long, default_value_t = bt::DEFAULT_DISCOVERABLE_TIMEOUT_SECS)]
        discoverable_timeout: u16,
        /// Allow only these peer MAC addresses to subscribe to HOGP reports (repeatable).
        #[arg(long = "allow")]
        allow: Vec<String>,
        /// Register a DisplayYesNo pairing agent that auto-confirms Numeric Comparison
        /// (for automated btvirt test benches only).
        #[arg(long)]
        auto_confirm: bool,
        /// Optional static 6-digit passkey for KeyboardOnly peers when `--auto-confirm` is set.
        #[arg(long)]
        passkey: Option<u32>,
        /// Read JSON control lines on stdin and emit JSON status/event lines on stdout.
        #[arg(long)]
        control_stdin: bool,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum ControlCmd {
    Mouse {
        mac: String,
        #[serde(default)]
        buttons: u8,
        #[serde(default)]
        dx: i16,
        #[serde(default)]
        dy: i16,
        #[serde(default)]
        wheel: i8,
        #[serde(default)]
        pan: i8,
    },
    Key {
        mac: String,
        #[serde(default)]
        modifiers: u8,
        #[serde(default)]
        keys: [u8; 6],
    },
    Advertise {
        enabled: bool,
        #[serde(default)]
        discoverable: bool,
    },
    Trust {
        device_path: String,
    },
    Forget {
        mac: String,
    },
    Peers,
    Quit,
}

fn emit(v: serde_json::Value) {
    println!("{v}");
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Inspect => {
            let conn = connect_bus(cli.bus.as_deref()).await?;
            let adapters = list_adapters(&conn).await?;
            for a in &adapters {
                let verdict = a.check_hogp();
                emit(json!({
                    "t": "adapter",
                    "path": a.path,
                    "address": a.address,
                    "version": a.version,
                    "roles": a.roles,
                    "gatt_manager": a.gatt_manager,
                    "adv_supported_instances": a.adv_supported_instances,
                    "powered": a.powered,
                    "hogp_ok": verdict.is_ok(),
                    "secure_connections": verdict.as_ref().map(|s| s.secure_connections).unwrap_or(false),
                    "concurrent_dual_role": verdict.as_ref().map(|s| s.concurrent_dual_role).unwrap_or(false),
                    "error": verdict.err(),
                }));
            }
        }
        Cmd::Serve {
            adapter,
            name,
            advertise,
            discoverable,
            discoverable_timeout,
            allow,
            auto_confirm,
            passkey,
            control_stdin,
        } => {
            let allowed_macs = if allow.is_empty() {
                None
            } else {
                let mut set = std::collections::HashSet::new();
                for m in &allow {
                    let norm = bt::normalize_mac(m)
                        .ok_or_else(|| format!("invalid MAC in --allow: {m}"))?;
                    set.insert(norm);
                }
                Some(set)
            };
            let cfg = HogpConfig {
                adapter,
                local_name: name,
                discoverable,
                start_advertising: advertise || discoverable,
                discoverable_timeout_secs: (discoverable_timeout > 0)
                    .then_some(discoverable_timeout),
                allowed_macs,
                bus_address: cli.bus.clone(),
                ..HogpConfig::default()
            };
            let (server, mut events) = HogpServer::start(cfg).await?;
            let agent = if auto_confirm {
                Some(
                    PairingAgent::register(
                        server.connection(),
                        true,
                        Arc::new(move |req| match req {
                            PairingRequest::ConfirmPasskey { mac, passkey } => {
                                emit(json!({ "t": "pair_confirm", "mac": mac, "passkey": passkey }));
                                PairingResponse::Accept
                            }
                            PairingRequest::DisplayPasskey {
                                mac,
                                passkey,
                                entered,
                            } => {
                                emit(json!({ "t": "display_passkey", "mac": mac, "passkey": passkey, "entered": entered }));
                                PairingResponse::Accept
                            }
                            PairingRequest::DisplayPinCode { mac, pincode } => {
                                emit(json!({ "t": "display_pin", "mac": mac, "pincode": pincode }));
                                PairingResponse::Accept
                            }
                            PairingRequest::RequestPasskey { mac } => {
                                if let Some(code) = passkey {
                                    emit(json!({ "t": "request_passkey", "mac": mac, "passkey": code }));
                                    PairingResponse::Passkey(code)
                                } else {
                                    emit(json!({ "t": "request_passkey_rejected", "mac": mac }));
                                    PairingResponse::Reject
                                }
                            }
                            PairingRequest::AuthorizeService { mac, uuid } => {
                                emit(json!({ "t": "auth_service", "mac": mac, "uuid": uuid }));
                                PairingResponse::Accept
                            }
                        }),
                    )
                    .await?,
                )
            } else {
                None
            };

            let caps = server.adapter_caps();
            let sup = server.adapter_support();
            emit(json!({
                "t": "started",
                "adapter": caps.path,
                "address": caps.address,
                "version": caps.version,
                "dual_role_spec": sup.dual_role_spec,
                "secure_connections": sup.secure_connections,
                "concurrent_dual_role": sup.concurrent_dual_role,
                "report_map_len": bt::hogp_report_map().len(),
                "pnp_id_len": bt::pnp_id_bytes().len(),
                "min_report_gap_ms": bt::BLE_MIN_REPORT_GAP.as_millis() as u64,
            }));

            let ev_task = tokio::spawn(async move {
                while let Some(ev) = events.recv().await {
                    match ev {
                        PeerEvent::Subscribed {
                            mac,
                            device_path,
                            kind,
                            mtu,
                        } => emit(json!({
                            "t": "peer_subscribed",
                            "mac": mac,
                            "device_path": device_path,
                            "kind": format!("{kind:?}").to_lowercase(),
                            "mtu": mtu,
                        })),
                        PeerEvent::Ready {
                            mac,
                            device_path,
                            mtu,
                        } => emit(json!({
                            "t": "peer_ready",
                            "mac": mac,
                            "device_path": device_path,
                            "mtu": mtu,
                        })),
                        PeerEvent::Disconnected { mac, device_path } => emit(json!({
                            "t": "peer_disconnected",
                            "mac": mac,
                            "device_path": device_path,
                        })),
                        PeerEvent::Suspended { mac, suspended } => emit(json!({
                            "t": "peer_suspended",
                            "mac": mac,
                            "suspended": suspended,
                        })),
                        PeerEvent::AdvertisementReleased => {
                            emit(json!({ "t": "adv_released" }));
                        }
                    }
                }
            });

            if control_stdin {
                let mut lines = BufReader::new(tokio::io::stdin()).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let cmd: ControlCmd = match serde_json::from_str(trimmed) {
                        Ok(c) => c,
                        Err(e) => {
                            emit(json!({ "t": "err", "why": e.to_string() }));
                            continue;
                        }
                    };
                    match cmd {
                        ControlCmd::Mouse {
                            mac,
                            buttons,
                            dx,
                            dy,
                            wheel,
                            pan,
                        } => {
                            let r = MouseReport {
                                buttons,
                                dx,
                                dy,
                                wheel,
                                pan,
                            };
                            match server.send_mouse(&mac, r) {
                                Ok(()) => emit(json!({ "t": "ok", "op": "mouse" })),
                                Err(e) => emit(json!({ "t": "err", "op": "mouse", "why": e.to_string() })),
                            }
                        }
                        ControlCmd::Key {
                            mac,
                            modifiers,
                            keys,
                        } => {
                            let r = KeyboardReport { modifiers, keys };
                            match server.send_keyboard(&mac, r) {
                                Ok(()) => emit(json!({ "t": "ok", "op": "key" })),
                                Err(e) => emit(json!({ "t": "err", "op": "key", "why": e.to_string() })),
                            }
                        }
                        ControlCmd::Advertise {
                            enabled,
                            discoverable,
                        } => match server.set_advertising(enabled, discoverable).await {
                            Ok(()) => emit(json!({ "t": "ok", "op": "advertise" })),
                            Err(e) => emit(json!({ "t": "err", "op": "advertise", "why": e.to_string() })),
                        },
                        ControlCmd::Trust { device_path } => {
                            match bt::set_device_trusted(server.connection(), &device_path, true).await {
                                Ok(()) => emit(json!({ "t": "ok", "op": "trust" })),
                                Err(e) => emit(json!({ "t": "err", "op": "trust", "why": e.to_string() })),
                            }
                        }
                        ControlCmd::Forget { mac } => {
                            server.forget_peer(&mac);
                            emit(json!({ "t": "ok", "op": "forget" }));
                        }
                        ControlCmd::Peers => {
                            let list: Vec<_> = server
                                .peers()
                                .into_iter()
                                .map(|p| json!({
                                    "mac": p.mac,
                                    "device_path": p.device_path,
                                    "mtu": p.mtu,
                                    "mouse": p.mouse_ready,
                                    "keyboard": p.keyboard_ready,
                                }))
                                .collect();
                            emit(json!({
                                "t": "peers",
                                "peers": list,
                                "advertising": server.is_advertising().await,
                            }));
                        }
                        ControlCmd::Quit => break,
                    }
                }
            } else {
                let _ = tokio::signal::ctrl_c().await;
            }

            if let Some(a) = agent {
                a.unregister().await;
            }
            server.shutdown().await;
            ev_task.abort();
        }
    }
    Ok(())
}
