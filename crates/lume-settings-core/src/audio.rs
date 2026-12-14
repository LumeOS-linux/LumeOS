//! Audio helpers missing from `lume_shell_core::audio`: hardware input
//! devices (sources), per-sink volume/mute, explicit stream mute, and
//! WirePlumber's Notification-role volume/mute (`pw-metadata` + `pw-play`,
//! matching `common/Audio.qml`).

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// WirePlumber route-settings key shared with `common/Audio.qml` and pavucontrol.
pub const NOTIF_METADATA_KEY: &str = "restore.stream.Output/Audio.media.role:Notification";
/// Freedesktop event sound played after changing notification volume/mute.
pub const NOTIFICATION_PREVIEW_SOUND: &str = "/usr/share/sounds/freedesktop/stereo/message.oga";

/// Volume, mute and device icon hint of one hardware sink.
#[derive(Debug, Clone, PartialEq)]
pub struct SinkLevel {
    pub volume: f32,
    pub muted: bool,
    pub icon_name: Option<String>,
}

/// A hardware audio input (microphone), excluding sink `.monitor` sources.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub name: String,
    pub description: String,
    pub volume: f32,
    pub muted: bool,
}

/// Audio state not carried by `lume_shell_core::audio::State`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extras {
    pub sink_levels: HashMap<String, SinkLevel>,
    pub sources: Vec<Source>,
    pub default_source: String,
}

/// Stored volume and mute for WirePlumber's Notification media role.
#[derive(Debug, Clone, PartialEq)]
pub struct NotificationAudio {
    /// Perceptual cubic scale (0.0..=1.0), matching PwNodeAudio.volume.
    pub volume: f32,
    pub muted: bool,
    pub channels: Vec<String>,
}

impl Default for NotificationAudio {
    fn default() -> Self {
        Self { volume: 1.0, muted: false, channels: vec!["FL".into(), "FR".into()] }
    }
}

/// Semantic icon category for an output sink (matches `Bluetooth.qml` `sinkIcon`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkIconKind {
    Bluetooth,
    Headphones,
    /// A Bluetooth headset or headphones: the shell's earbuds.
    Earbuds,
    Tv,
    Laptop,
    Speaker,
}

/// Kills and reaps the underlying `pactl subscribe` process when dropped.
pub struct SubscribeGuard {
    child: Arc<Mutex<Option<Child>>>,
}

impl Drop for SubscribeGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn run_output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn run_pactl(args: &[&str]) {
    let _ = Command::new("pactl")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Average of a pactl JSON `volume` map's channels, 0.0 to 1.0 (or higher when boosted).
pub fn volume_of(v: &Value) -> f32 {
    let Some(map) = v.as_object() else { return 0.0 };
    let percents: Vec<f32> = map
        .values()
        .filter_map(|c| c.get("value_percent")?.as_str()?.trim_end_matches('%').trim().parse().ok())
        .collect();
    if percents.is_empty() { 0.0 } else { percents.iter().sum::<f32>() / percents.len() as f32 / 100.0 }
}

/// Parses per-sink volume, mute and `device.icon_name` from `pactl -f json list sinks`.
pub fn parse_sink_levels(raw: &str) -> HashMap<String, SinkLevel> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else { return HashMap::new() };
    let mut out = HashMap::with_capacity(items.len());
    for s in items {
        let Some(name) = s.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else { continue };
        let icon_name = s
            .get("properties")
            .and_then(|p| p.get("device.icon_name"))
            .and_then(Value::as_str)
            .filter(|i| !i.is_empty())
            .map(str::to_string);
        out.insert(
            name.to_string(),
            SinkLevel {
                volume: volume_of(&s["volume"]),
                muted: s.get("mute").and_then(Value::as_bool).unwrap_or(false),
                icon_name,
            },
        );
    }
    out
}

/// Parses hardware input devices from `pactl -f json list sources`, excluding sink monitors.
pub fn parse_sources(raw: &str) -> Vec<Source> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else { return Vec::new() };
    let mut out = Vec::new();
    for s in items {
        let Some(name) = s.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) else { continue };
        let props = s.get("properties");
        let prop = |k: &str| props.and_then(|p| p.get(k)).and_then(Value::as_str).filter(|v| !v.is_empty());

        // PipeWire exposes every sink as a `.monitor` source in pactl; AudioPage only shows real inputs.
        let is_monitor = name.ends_with(".monitor")
            || prop("device.class") == Some("monitor")
            || prop("media.class") == Some("Audio/Sink")
            || s.get("monitor_source").and_then(Value::as_str).is_some_and(|m| !m.is_empty());
        if is_monitor {
            continue;
        }

        let description = s
            .get("description")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
            .or_else(|| prop("node.description"))
            .or_else(|| prop("device.description"))
            .unwrap_or(name)
            .to_string();

        out.push(Source {
            name: name.to_string(),
            description,
            volume: volume_of(&s["volume"]),
            muted: s.get("mute").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    out
}

/// Chooses the output device icon from its PipeWire node name and optional `device.icon_name`.
pub fn sink_icon_kind(node_name: &str, device_icon_name: Option<&str>) -> SinkIconKind {
    let name = node_name.to_lowercase();
    if name.starts_with("bluez") {
        let icon = device_icon_name.unwrap_or_default().to_lowercase();
        if icon.contains("headphone") || icon.contains("headset") {
            return SinkIconKind::Earbuds;
        }
        if icon.contains("speaker") || icon.contains("audio") {
            return SinkIconKind::Speaker;
        }
        return SinkIconKind::Bluetooth;
    }
    if name.contains("headphone") || name.contains("headset") {
        return SinkIconKind::Headphones;
    }
    if name.contains("hdmi") || name.contains("displayport") {
        return SinkIconKind::Tv;
    }
    if name.contains(".usb-") || name.contains("_usb") {
        return if name.contains("speaker") { SinkIconKind::Speaker } else { SinkIconKind::Headphones };
    }
    if name.contains("speaker") {
        return SinkIconKind::Laptop;
    }
    SinkIconKind::Speaker
}

/// Parses `pw-metadata -n route-settings 0 restore.stream.Output/Audio.media.role:Notification`.
/// Returns `None` when no value has been stored yet or the JSON cannot be parsed.
pub fn parse_notification_metadata(output: &str) -> Option<NotificationAudio> {
    let start = output.find("value:'")? + "value:'".len();
    let rest = &output[start..];
    let end = rest.find("' type:")?;
    let payload = &rest[..end];
    let obj: Value = serde_json::from_str(payload).ok()?;

    let mut out = NotificationAudio::default();
    if let Some(channels) = obj.get("channels").and_then(Value::as_array) {
        let parsed: Vec<String> = channels.iter().filter_map(Value::as_str).map(str::to_string).collect();
        if !parsed.is_empty() {
            out.channels = parsed;
        }
    }
    if let Some(volumes) = obj.get("volumes").and_then(Value::as_array) {
        let vals: Vec<f64> = volumes.iter().filter_map(Value::as_f64).collect();
        if !vals.is_empty() {
            let lin = vals.iter().sum::<f64>() / vals.len() as f64;
            out.volume = (lin.max(0.0).cbrt() as f32).clamp(0.0, 1.0);
        }
    }
    if let Some(mute) = obj.get("mute").and_then(Value::as_bool) {
        out.muted = mute;
    }
    Some(out)
}

/// Formats the JSON payload written to WirePlumber's `route-settings` metadata
/// (cubic perceptual volume converted to linear per-channel values, 6 decimal places).
pub fn format_notification_json(notif: &NotificationAudio) -> String {
    let v = (notif.volume.clamp(0.0, 1.0) as f64).powi(3);
    let lin = (v * 1_000_000.0).round() / 1_000_000.0;
    let channels: &[String] = &notif.channels;
    let fallback = ["FL".to_string(), "FR".to_string()];
    let channels = if channels.is_empty() { &fallback[..] } else { channels };
    let volumes: Vec<f64> = vec![lin; channels.len()];
    json!({
        "mute": notif.muted,
        "volumes": volumes,
        "channels": channels,
    })
    .to_string()
}

/// True when a `pactl subscribe` line signals a sink, source or server change
/// (excludes `sink-input` and `source-output`).
pub fn is_extra_subscribe_event(line: &str) -> bool {
    let Some((_, rest)) = line.split_once(" on ") else { return false };
    matches!(rest.split_whitespace().next(), Some("sink" | "source" | "server"))
}

/// Reads per-sink levels, hardware sources and the default source via `pactl`.
pub fn read_extras() -> Extras {
    let sink_levels = run_output("pactl", &["-f", "json", "list", "sinks"])
        .map(|s| parse_sink_levels(&s))
        .unwrap_or_default();
    let sources = run_output("pactl", &["-f", "json", "list", "sources"])
        .map(|s| parse_sources(&s))
        .unwrap_or_default();
    let default_source = run_output("pactl", &["get-default-source"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    Extras { sink_levels, sources, default_source }
}

/// Reads the stored Notification-role volume/mute from WirePlumber metadata.
pub fn read_notification() -> NotificationAudio {
    run_output("pw-metadata", &["-n", "route-settings", "0", NOTIF_METADATA_KEY])
        .and_then(|s| parse_notification_metadata(&s))
        .unwrap_or_default()
}

/// Writes the Notification-role volume/mute to WirePlumber metadata and, when
/// `play_preview` is true and unmuted, plays the freedesktop notification chime.
pub fn write_notification(notif: &NotificationAudio, play_preview: bool) -> Result<(), String> {
    let payload = format_notification_json(notif);
    let status = Command::new("pw-metadata")
        .args(["-n", "route-settings", "0", NOTIF_METADATA_KEY, &payload, "Spa:String:JSON"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("pw-metadata failed to spawn: {e}"))?;
    if !status.success() {
        return Err(format!("pw-metadata exited with {status}"));
    }
    if play_preview && !notif.muted && Path::new(NOTIFICATION_PREVIEW_SOUND).is_file() {
        let chime = Command::new("pw-play")
            .args(["--media-role=Notification", "--", NOTIFICATION_PREVIEW_SOUND])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        // Reaped when it ends: each preview was a zombie for the life of the app.
        if let Ok(mut chime) = chime {
            std::thread::spawn(move || chime.wait());
        }
    }
    Ok(())
}

/// Unmutes `name` and sets its sink volume (clamped 0.0..=1.0).
pub fn set_sink_volume(name: &str, volume: f32) {
    let pct = format!("{}%", (volume.clamp(0.0, 1.0) * 100.0).round() as i32);
    run_pactl(&["set-sink-mute", name, "0"]);
    run_pactl(&["set-sink-volume", name, &pct]);
}

pub fn toggle_sink_mute(name: &str) {
    run_pactl(&["set-sink-mute", name, "toggle"]);
}

pub fn set_default_source(name: &str) {
    run_pactl(&["set-default-source", name]);
}

/// Unmutes `name` and sets its source volume (clamped 0.0..=1.0).
pub fn set_source_volume(name: &str, volume: f32) {
    let pct = format!("{}%", (volume.clamp(0.0, 1.0) * 100.0).round() as i32);
    run_pactl(&["set-source-mute", name, "0"]);
    run_pactl(&["set-source-volume", name, &pct]);
}

pub fn toggle_source_mute(name: &str) {
    run_pactl(&["set-source-mute", name, "toggle"]);
}

/// Explicitly sets a sink-input's mute flag (matches QML group mute/unmute).
pub fn set_stream_mute(index: u32, muted: bool) {
    let idx = index.to_string();
    run_pactl(&["set-sink-input-mute", &idx, if muted { "1" } else { "0" }]);
}

/// Starts a background `pactl subscribe` watcher that invokes `on_event` on
/// sink/source/server changes. Dropping the returned guard terminates `pactl`.
pub fn spawn_subscribe(mut on_event: impl FnMut() + Send + 'static) -> std::io::Result<SubscribeGuard> {
    let mut subscribe = Command::new("pactl");
    subscribe.arg("subscribe").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = crate::tied::spawn(subscribe)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("pactl subscribe stdout missing"))?;
    let shared = Arc::new(Mutex::new(Some(child)));
    let reaper = Arc::clone(&shared);
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if is_extra_subscribe_event(&line) {
                on_event();
            }
        }
        if let Ok(mut guard) = reaper.lock()
            && let Some(mut c) = guard.take()
        {
            let _ = c.wait();
        }
    });
    Ok(SubscribeGuard { child: shared })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sink_levels_and_icon_hint() {
        let raw = r#"[
            {
                "name": "alsa_output.pci-0000_05_00.6.HiFi__Speaker__sink",
                "mute": false,
                "volume": {
                    "front-left": {"value_percent": "60%"},
                    "front-right": {"value_percent": "60%"}
                },
                "properties": {"device.icon_name": "audio-speakers"}
            },
            {
                "name": "bluez_output.AA_BB_CC_DD_EE_FF.1",
                "mute": true,
                "volume": {
                    "front-left": {"value_percent": "50%"},
                    "front-right": {"value_percent": "70%"}
                },
                "properties": {"device.icon_name": "audio-headset-bluetooth"}
            }
        ]"#;
        let map = parse_sink_levels(raw);
        assert_eq!(map.len(), 2);
        let spk = &map["alsa_output.pci-0000_05_00.6.HiFi__Speaker__sink"];
        assert!((spk.volume - 0.6).abs() < 1e-4);
        assert!(!spk.muted);
        assert_eq!(spk.icon_name.as_deref(), Some("audio-speakers"));

        let bt = &map["bluez_output.AA_BB_CC_DD_EE_FF.1"];
        assert!((bt.volume - 0.6).abs() < 1e-4);
        assert!(bt.muted);
        assert_eq!(bt.icon_name.as_deref(), Some("audio-headset-bluetooth"));
    }

    #[test]
    fn parses_sources_and_skips_monitors() {
        let raw = r#"[
            {
                "name": "alsa_output.pci.HiFi__Speaker__sink.monitor",
                "description": "Monitor of Speaker",
                "mute": false,
                "monitor_source": "alsa_output.pci.HiFi__Speaker__sink",
                "volume": {"front-left": {"value_percent": "100%"}},
                "properties": {"device.class": "monitor", "media.class": "Audio/Sink"}
            },
            {
                "name": "alsa_input.pci.HiFi__Mic1__source",
                "description": "Ryzen HD Audio Controller Digital Microphone",
                "mute": false,
                "monitor_source": "",
                "volume": {
                    "front-left": {"value_percent": "94%"},
                    "front-right": {"value_percent": "94%"}
                },
                "properties": {"device.class": "sound", "media.class": "Audio/Source"}
            },
            {
                "name": "alsa_input.usb-mic",
                "description": "",
                "mute": true,
                "monitor_source": "",
                "volume": {"mono": {"value_percent": "50%"}},
                "properties": {"device.description": "USB Condenser Mic"}
            }
        ]"#;
        let sources = parse_sources(raw);
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].name, "alsa_input.pci.HiFi__Mic1__source");
        assert_eq!(sources[0].description, "Ryzen HD Audio Controller Digital Microphone");
        assert!((sources[0].volume - 0.94).abs() < 1e-4);
        assert!(!sources[0].muted);

        assert_eq!(sources[1].name, "alsa_input.usb-mic");
        assert_eq!(sources[1].description, "USB Condenser Mic");
        assert!((sources[1].volume - 0.5).abs() < 1e-4);
        assert!(sources[1].muted);
    }

    #[test]
    fn parses_and_formats_notification_metadata() {
        let sample = "Found \"route-settings\" metadata 42\n\
            update: id:0 key:'restore.stream.Output/Audio.media.role:Notification' \
            value:'{\"mute\":false,\"volumes\":[0.024917,0.024917],\"channels\":[\"FL\",\"FR\"]}' \
            type:'Spa:String:JSON'\n";
        let n = parse_notification_metadata(sample).expect("parsed");
        assert!(!n.muted);
        assert_eq!(n.channels, vec!["FL", "FR"]);
        assert!((n.volume - 0.024917_f64.cbrt() as f32).abs() < 1e-4);

        let formatted = format_notification_json(&NotificationAudio {
            volume: 0.5,
            muted: true,
            channels: vec!["FL".into(), "FR".into()],
        });
        assert_eq!(formatted, r#"{"mute":true,"volumes":[0.125,0.125],"channels":["FL","FR"]}"#);
        assert_eq!(parse_notification_metadata("Found \"route-settings\" metadata 42\n"), None);
    }

    #[test]
    fn classifies_sink_icons() {
        assert_eq!(sink_icon_kind("bluez_output.AA_BB.1", Some("audio-headset-bluetooth")), SinkIconKind::Earbuds);
        assert_eq!(sink_icon_kind("bluez_output.AA_BB.1", Some("audio-speakers-bluetooth")), SinkIconKind::Speaker);
        assert_eq!(sink_icon_kind("bluez_output.AA_BB.1", None), SinkIconKind::Bluetooth);
        assert_eq!(sink_icon_kind("alsa_output.pci.HiFi__HDMI1__sink", None), SinkIconKind::Tv);
        assert_eq!(sink_icon_kind("alsa_output.pci.HiFi__Speaker__sink", None), SinkIconKind::Laptop);
        assert_eq!(sink_icon_kind("alsa_output.usb-Logitech_Headset.analog", None), SinkIconKind::Headphones);
        assert_eq!(sink_icon_kind("alsa_output.usb-Desktop_Speaker.analog", None), SinkIconKind::Speaker);
        assert_eq!(sink_icon_kind("alsa_output.pci.analog-stereo", None), SinkIconKind::Speaker);
    }

    #[test]
    fn filters_pactl_subscribe_lines() {
        assert!(is_extra_subscribe_event("Event 'change' on sink #54"));
        assert!(is_extra_subscribe_event("Event 'new' on source #55"));
        assert!(is_extra_subscribe_event("Event 'change' on server #0"));
        assert!(is_extra_subscribe_event("Event 'change' on server"));
        assert!(!is_extra_subscribe_event("Event 'change' on sink-input #12"));
        assert!(!is_extra_subscribe_event("Event 'remove' on source-output #9"));
        assert!(!is_extra_subscribe_event("Event 'change' on client #33"));
    }
}
