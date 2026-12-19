//! Audio: the outputs, the default one's volume and mute, and the apps
//! playing, through PipeWire's pulse server (`pactl -f json`; changes come
//! from one long-lived `pactl subscribe`).

use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader, Lines};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::hypr::publish;

#[derive(Debug, Clone, PartialEq)]
pub struct Sink {
    pub name: String,
    pub description: String,
}

/// An app's stream (a sink input).
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub index: u32,
    pub app: String,
    pub icon: Option<String>,
    pub binary: Option<String>,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// The default output's volume, 0 to 1 (more when boosted).
    pub volume: f32,
    pub muted: bool,
    pub sinks: Vec<Sink>,
    /// The default output's name.
    pub default: String,
    pub streams: Vec<Stream>,
}

async fn pactl(args: &[&str]) -> Option<String> {
    let out = Command::new("pactl").args(args).stdin(Stdio::null()).output().await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The average of a pactl JSON volume's channels, 0 to 1.
fn volume_of(v: &Value) -> f32 {
    let Some(map) = v.as_object() else { return 0.0 };
    let percents: Vec<f32> = map
        .values()
        .filter_map(|c| c.get("value_percent")?.as_str()?.trim_end_matches('%').trim().parse().ok())
        .collect();
    if percents.is_empty() { 0.0 } else { percents.iter().sum::<f32>() / percents.len() as f32 / 100.0 }
}

async fn read() -> Option<State> {
    let (sinks, default, inputs) = tokio::join!(
        pactl(&["-f", "json", "list", "sinks"]),
        pactl(&["get-default-sink"]),
        pactl(&["-f", "json", "list", "sink-inputs"]),
    );
    let sinks: Value = serde_json::from_str(&sinks?).ok()?;
    let default = default?.trim().to_string();
    let mut state = State { default: default.clone(), ..Default::default() };
    for s in sinks.as_array()? {
        let name = s["name"].as_str().unwrap_or_default().to_string();
        if name == default {
            state.volume = volume_of(&s["volume"]);
            state.muted = s["mute"].as_bool().unwrap_or(false);
        }
        state.sinks.push(Sink { description: s["description"].as_str().unwrap_or(&name).to_string(), name });
    }
    if let Some(inputs) = inputs.and_then(|i| serde_json::from_str::<Value>(&i).ok()) {
        for i in inputs.as_array().into_iter().flatten() {
            let p = &i["properties"];
            let prop = |k: &str| p[k].as_str().map(str::to_string).filter(|s| !s.is_empty());
            // Event sounds and alerts: WirePlumber's one Notification level,
            // not an app (common/Audio.qml `appStreams`).
            if prop("media.role").as_deref() == Some("Notification") {
                continue;
            }
            state.streams.push(Stream {
                index: i["index"].as_u64().unwrap_or_default() as u32,
                app: prop("application.name").or_else(|| prop("media.name")).unwrap_or_else(|| "Unknown".into()),
                icon: prop("application.icon_name"),
                binary: prop("application.process.binary"),
                volume: volume_of(&i["volume"]),
                muted: i["mute"].as_bool().unwrap_or(false),
            });
        }
    }
    Some(state)
}

/// Sets the default output's volume (0 to 1) and unmutes it.
pub async fn set_volume(v: f32) {
    let to = (v.clamp(0.0, 1.0) * 100.0).round() as i32;
    let _ = pactl(&["set-sink-mute", "@DEFAULT_SINK@", "0"]).await;
    let _ = pactl(&["set-sink-volume", "@DEFAULT_SINK@", &format!("{to}%")]).await;
}

/// Changes the volume by `delta` (0.05 = 5 points), up to 100 %.
pub async fn change_volume(delta: f32) {
    let now = read().await.map(|s| s.volume).unwrap_or(0.0);
    set_volume(now + delta).await;
}

pub async fn toggle_mute() {
    let _ = pactl(&["set-sink-mute", "@DEFAULT_SINK@", "toggle"]).await;
}

pub async fn set_default(sink: &str) {
    let _ = pactl(&["set-default-sink", sink]).await;
}

pub async fn set_stream_volume(index: u32, v: f32) {
    let to = (v.clamp(0.0, 1.0) * 100.0).round() as i32;
    let _ = pactl(&["set-sink-input-volume", &index.to_string(), &format!("{to}%")]).await;
}

pub async fn set_stream_mute(index: u32, muted: bool) {
    let _ = pactl(&["set-sink-input-mute", &index.to_string(), if muted { "1" } else { "0" }]).await;
}

pub async fn toggle_stream_mute(index: u32) {
    let _ = pactl(&["set-sink-input-mute", &index.to_string(), "toggle"]).await;
}

/// Reads away the rest of a burst: each line left in the queue would cost one
/// more [`read`] (three processes) and have the shown volume trail the drag.
/// Ends 15 ms after the last line, or 40 ms in, so a long drag still shows.
async fn settle<R: AsyncBufRead + Unpin>(lines: &mut Lines<R>) {
    let end = Instant::now() + Duration::from_millis(40);
    loop {
        let quiet = (Instant::now() + Duration::from_millis(15)).min(end);
        // Cancel-safe: a line cut short by the timeout stays for the next read.
        if !matches!(tokio::time::timeout_at(quiet, lines.next_line()).await, Ok(Ok(Some(_)))) {
            return;
        }
    }
}

pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        // Ends once every Receiver is gone (a Settings page closed), and
        // `pactl subscribe` with it (tied).
        while !tx.is_closed() {
            if let Some(s) = read().await {
                publish(&tx, s);
            }
            let mut subscribe = Command::new("pactl");
            subscribe.arg("subscribe").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
            let Ok(mut child) = crate::tied::spawn(subscribe) else {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(5)) => continue,
                    _ = tx.closed() => return,
                }
            };
            let Some(out) = child.stdout.take() else { continue };
            let mut lines = BufReader::new(out).lines();
            loop {
                let line = tokio::select! {
                    l = lines.next_line() => l,
                    _ = tx.closed() => {
                        let _ = child.kill().await;
                        return;
                    }
                };
                let Ok(Some(line)) = line else { break };
                // "Event 'change' on sink #57", "... on sink-input #12", "... on server"
                if line.contains(" sink") || line.contains("server") {
                    // A volume drag sends a burst: read once it settles.
                    settle(&mut lines).await;
                    if let Some(s) = read().await {
                        publish(&tx, s);
                    }
                }
            }
            let _ = child.kill().await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = tx.closed() => return,
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn a_burst_is_read_away_and_the_next_event_is_not() {
        let (mut tx, rx) = tokio::io::duplex(4096);
        let mut lines = BufReader::new(rx).lines();
        tx.write_all(b"Event 'change' on sink #57\n".repeat(30).as_slice()).await.unwrap();
        settle(&mut lines).await;
        tx.write_all(b"Event 'change' on server\n").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("Event 'change' on server"));
        // Ends by itself while the events keep coming.
        let drag = tokio::spawn(async move {
            while tx.write_all(b"Event 'change' on sink #57\n").await.is_ok() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
        tokio::time::timeout(Duration::from_secs(5), settle(&mut lines)).await.expect("ends mid-drag");
        drop(lines);
        drag.await.unwrap();
    }
}
