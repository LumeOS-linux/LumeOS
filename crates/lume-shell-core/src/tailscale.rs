// SPDX-License-Identifier: GPL-3.0-or-later
//! Tailscale service (`Tailscale.qml`): event-driven over a single
//! `tailscale debug watch-ipn --initial` child killed on drop, refreshing the
//! peer list from `tailscale status --json` on debounced bus traffic.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::process::Stdio;
use std::time::Duration;

use futures_util::Stream;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::time::Instant;

const DEBOUNCE: Duration = Duration::from_millis(300);
const RETRY_FLOOR_MS: u64 = 5_000;
const RETRY_CAP_MS: u64 = 300_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    pub dns_name: String,
    pub ip: String,
    pub online: bool,
    pub os: String,
    pub exit_node_option: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub running: bool,
    pub magic_dns: bool,
    pub ssh: bool,
    /// Active exit node ID (`Prefs.ExitNodeID`), `None` for direct traffic.
    pub exit_node: Option<String>,
    pub self_id: String,
    pub self_name: String,
    pub self_ip: String,
    pub peers: Vec<Peer>,
}

/// Snapshot of this node and its tailnet peers from `tailscale status --json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    pub self_id: String,
    pub self_name: String,
    pub self_ip: String,
    pub peers: Vec<Peer>,
}

#[derive(Deserialize)]
struct IpnNotify {
    #[serde(rename = "State", default)]
    state: Option<i64>,
    #[serde(rename = "Prefs", default)]
    prefs: Option<IpnPrefs>,
}

#[derive(Deserialize)]
struct IpnPrefs {
    #[serde(rename = "CorpDNS", default)]
    corp_dns: bool,
    #[serde(rename = "RunSSH", default)]
    run_ssh: bool,
    #[serde(rename = "ExitNodeID", default)]
    exit_node_id: Option<String>,
}

#[derive(Deserialize)]
struct RawStatus {
    #[serde(rename = "Self", default)]
    self_node: Option<RawNode>,
    #[serde(rename = "Peer", default)]
    peers: Option<HashMap<String, RawNode>>,
}

#[derive(Deserialize)]
struct RawNode {
    #[serde(rename = "ID", default)]
    id: Option<String>,
    #[serde(rename = "HostName", default)]
    host_name: Option<String>,
    #[serde(rename = "DNSName", default)]
    dns_name: Option<String>,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Option<Vec<String>>,
    #[serde(rename = "OS", default)]
    os: Option<String>,
    #[serde(rename = "Online", default)]
    online: Option<bool>,
    #[serde(rename = "ExitNodeOption", default)]
    exit_node_option: Option<bool>,
}

fn parse_node(n: RawNode) -> Peer {
    let dns_name = n.dns_name.unwrap_or_default().trim_end_matches('.').to_string();
    let host = n.host_name.unwrap_or_default();
    let name = if !host.is_empty() {
        host
    } else if let Some(first) = dns_name.split('.').next().filter(|s| !s.is_empty()) {
        first.to_string()
    } else {
        "?".to_string()
    };
    let ip = n
        .tailscale_ips
        .unwrap_or_default()
        .into_iter()
        .find(|a| !a.contains(':'))
        .unwrap_or_default();
    Peer {
        id: n.id.unwrap_or_default(),
        name,
        dns_name,
        ip,
        online: n.online.unwrap_or(false),
        os: n.os.unwrap_or_default(),
        exit_node_option: n.exit_node_option.unwrap_or(false),
    }
}

/// Reads this node and the peer list once via `tailscale status --json`.
pub async fn devices() -> Option<Devices> {
    let out = Command::new("tailscale")
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    let raw: RawStatus = serde_json::from_slice(&out.stdout).ok()?;
    let (self_id, self_name, self_ip) = match raw.self_node.map(parse_node) {
        Some(me) => (me.id, me.name, me.ip),
        None => (String::new(), String::new(), String::new()),
    };
    let mut peers: Vec<Peer> = raw.peers.unwrap_or_default().into_values().map(parse_node).collect();
    // Online first, then alphabetical by name — stable while the menu is open.
    peers.sort_by(|a, b| {
        b.online
            .cmp(&a.online)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    Some(Devices { self_id, self_name, self_ip, peers })
}

fn apply_devices(status: &mut Status, d: Devices) {
    status.self_id = d.self_id;
    status.self_name = d.self_name;
    status.self_ip = d.self_ip;
    status.peers = d.peers;
}

struct Running {
    _child: Child,
    lines: Lines<BufReader<ChildStdout>>,
    buf: Vec<String>,
    status: Status,
    have_initial: bool,
    pending_refresh: Option<Instant>,
    retry_ms: u64,
}

enum WatchState {
    Spawn { status: Status, have_initial: bool, retry_ms: u64 },
    WaitRetry { status: Status, have_initial: bool, retry_ms: u64 },
    Running(Running),
}

enum Step {
    Line(std::io::Result<Option<String>>),
    Refresh,
}

async fn next_step(r: &mut Running) -> Step {
    match r.pending_refresh {
        Some(deadline) => tokio::select! {
            res = r.lines.next_line() => Step::Line(res),
            () = tokio::time::sleep_until(deadline) => Step::Refresh,
        },
        None => Step::Line(r.lines.next_line().await),
    }
}

/// Streams Tailscale status updates only while consumed. Runs one
/// `tailscale debug watch-ipn --initial` child (`tied`), so
/// dropping the stream terminates the watcher at once. Ends without yielding
/// if `tailscale` is not installed.
pub fn watch() -> impl Stream<Item = Status> + Send + 'static {
    let init = WatchState::Spawn { status: Status::default(), have_initial: false, retry_ms: RETRY_FLOOR_MS };
    futures_util::stream::unfold(init, |mut state| async move {
        loop {
            match state {
                WatchState::WaitRetry { status, have_initial, retry_ms } => {
                    tokio::time::sleep(Duration::from_millis(retry_ms)).await;
                    let next_retry = (retry_ms * 2).min(RETRY_CAP_MS);
                    state = WatchState::Spawn { status, have_initial, retry_ms: next_retry };
                }
                WatchState::Spawn { status, have_initial, retry_ms } => {
                    let mut watch = Command::new("tailscale");
                    watch
                        .args(["debug", "watch-ipn", "--initial"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null());
                    let mut child = match crate::tied::spawn(watch) {
                        Ok(c) => c,
                        Err(e) if e.kind() == ErrorKind::NotFound => return None,
                        Err(_) => {
                            state = WatchState::WaitRetry { status, have_initial, retry_ms };
                            continue;
                        }
                    };
                    let Some(stdout) = child.stdout.take() else {
                        state = WatchState::WaitRetry { status, have_initial, retry_ms };
                        continue;
                    };
                    let lines = BufReader::new(stdout).lines();
                    state = WatchState::Running(Running {
                        _child: child,
                        lines,
                        buf: Vec::new(),
                        status,
                        have_initial,
                        pending_refresh: None,
                        retry_ms,
                    });
                }
                WatchState::Running(mut r) => match next_step(&mut r).await {
                    Step::Refresh => {
                        r.pending_refresh = None;
                        if let Some(d) = devices().await {
                            apply_devices(&mut r.status, d);
                            let out = r.status.clone();
                            return Some((out, WatchState::Running(r)));
                        }
                        state = WatchState::Running(r);
                    }
                    Step::Line(Ok(Some(raw_line))) => {
                        let line = raw_line.trim_end_matches('\r');
                        // Skip banner lines such as "Connected." before the first JSON object.
                        if r.buf.is_empty() && line != "{" {
                            state = WatchState::Running(r);
                            continue;
                        }
                        let closing = line == "}";
                        r.buf.push(line.to_string());
                        if !closing {
                            state = WatchState::Running(r);
                            continue;
                        }
                        let text = r.buf.join("\n");
                        r.buf.clear();

                        // Peer deltas carry neither Prefs nor a numeric State — skip JSON parsing.
                        let has_prefs = text.contains("\"Prefs\": {");
                        let has_state = text.contains("\"State\": ") && !text.contains("\"State\": null");
                        if !has_prefs && !has_state {
                            if r.have_initial {
                                r.pending_refresh = Some(Instant::now() + DEBOUNCE);
                            }
                            state = WatchState::Running(r);
                            continue;
                        }

                        let Ok(n) = serde_json::from_str::<IpnNotify>(&text) else {
                            state = WatchState::Running(r);
                            continue;
                        };
                        r.retry_ms = RETRY_FLOOR_MS;
                        // ipn.State 6 = Running; Stopped/NeedsLogin/Starting all read false.
                        if let Some(s) = n.state {
                            r.status.running = s == 6;
                        }
                        if let Some(p) = n.prefs {
                            r.status.magic_dns = p.corp_dns;
                            r.status.ssh = p.run_ssh;
                            r.status.exit_node = p.exit_node_id.filter(|id| !id.is_empty());
                        }

                        if !r.have_initial {
                            if let Some(d) = devices().await {
                                apply_devices(&mut r.status, d);
                            }
                            r.have_initial = true;
                            r.pending_refresh = None;
                        } else {
                            r.pending_refresh = Some(Instant::now() + DEBOUNCE);
                        }
                        let out = r.status.clone();
                        return Some((out, WatchState::Running(r)));
                    }
                    Step::Line(Ok(None) | Err(_)) => {
                        let Running { mut status, have_initial, retry_ms, .. } = r;
                        if have_initial {
                            status.running = false;
                            let out = status.clone();
                            return Some((out, WatchState::WaitRetry { status, have_initial, retry_ms }));
                        }
                        state = WatchState::WaitRetry { status, have_initial, retry_ms };
                    }
                },
            }
        }
    })
}

async fn run_cli(args: &[&str]) -> Result<(), String> {
    let out = Command::new("tailscale")
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let first = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
        .or_else(|| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("exit {}", out.status.code().unwrap_or(-1)));
    Err(first)
}

/// Connects (`up`) or disconnects (`down`) Tailscale without resetting stored prefs.
pub async fn set_up(up: bool) -> Result<(), String> {
    run_cli(&[if up { "up" } else { "down" }]).await
}

/// Toggles MagicDNS (`--accept-dns`).
pub async fn set_magic_dns(on: bool) -> Result<(), String> {
    let flag = format!("--accept-dns={on}");
    run_cli(&["set", &flag]).await
}

/// Toggles Tailscale SSH (`--ssh`), accepting the lose-ssh risk when disabling.
pub async fn set_ssh(on: bool) -> Result<(), String> {
    if on {
        run_cli(&["set", "--ssh=true"]).await
    } else {
        run_cli(&["set", "--ssh=false", "--accept-risk=lose-ssh"]).await
    }
}

/// Sets the exit node IP (or `None` to return to direct traffic).
pub async fn set_exit_node(ip: Option<String>) -> Result<(), String> {
    let flag = format!("--exit-node={}", ip.as_deref().unwrap_or(""));
    run_cli(&["set", &flag]).await
}

/// Copies `value` to the Wayland clipboard via `wl-copy`.
pub async fn copy_address(value: String) {
    if value.is_empty() {
        return;
    }
    // Out of the bar's cgroup, stdin-only (never in argv or systemd journal).
    crate::detached::launch_with_input("wl-copy", [] as [&str; 0], value.as_bytes());
}
