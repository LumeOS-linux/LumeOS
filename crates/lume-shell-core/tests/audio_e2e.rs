// SPDX-License-Identifier: GPL-3.0-or-later
//! The audio service end to end, against a fake `pactl` on PATH: its JSON
//! served from files, `subscribe` a process that waits, every other call
//! recorded. Its own test binary: it sets the process environment.

use std::path::Path;
use std::time::Duration;

use lume_shell_core::audio;

const SINKS: &str = r#"[
  {"index":57,"name":"alsa_output.pci-0000_00_1f.3.analog-stereo","description":"Speakers","mute":false,
   "volume":{"front-left":{"value_percent":"40%"},"front-right":{"value_percent":"60%"}}},
  {"index":81,"name":"bluez_output.AA_BB_CC_DD_EE_FF.1","description":"Galaxy Buds","mute":false,
   "volume":{"mono":{"value_percent":"100%"}}}
]"#;

const INPUTS: &str = r#"[
  {"index":12,"mute":false,"volume":{"front-left":{"value_percent":"80%"}},
   "properties":{"application.name":"Firefox","application.process.binary":"firefox","media.role":"Movie"}},
  {"index":13,"mute":true,"volume":{"front-left":{"value_percent":"30%"}},
   "properties":{"application.name":"Firefox","application.process.binary":"firefox"}},
  {"index":14,"mute":false,"volume":{"mono":{"value_percent":"100%"}},
   "properties":{"application.name":"pw-play","media.role":"Notification"}}
]"#;

fn fake_pactl(dir: &Path) {
    std::fs::write(dir.join("sinks.json"), SINKS).unwrap();
    std::fs::write(dir.join("inputs.json"), INPUTS).unwrap();
    let script = format!(
        r#"#!/bin/sh
d='{d}'
case "$*" in
  "-f json list sinks") cat "$d/sinks.json" ;;
  "-f json list sink-inputs") cat "$d/inputs.json" ;;
  "get-default-sink") echo alsa_output.pci-0000_00_1f.3.analog-stereo ;;
  "subscribe") exec sleep 600 ;;
  *) echo "$*" >> "$d/calls.log" ;;
esac
"#,
        d = dir.display()
    );
    let bin = dir.join("pactl");
    std::fs::write(&bin, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test]
async fn the_apps_are_the_streams_that_are_not_alerts() {
    let dir = std::env::temp_dir().join(format!("lume-audio-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    fake_pactl(&dir);
    let path = std::env::var("PATH").unwrap_or_default();
    // SAFETY: this test binary is single-threaded at this point; nothing else reads the environment yet.
    unsafe { std::env::set_var("PATH", format!("{}:{path}", dir.display())) };

    let mut rx = audio::spawn();
    let state = tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|s| !s.sinks.is_empty()))
        .await
        .expect("the first read")
        .unwrap()
        .clone();

    assert_eq!(state.default, "alsa_output.pci-0000_00_1f.3.analog-stereo");
    assert!((state.volume - 0.5).abs() < 1e-6, "the channels' average: {}", state.volume);
    assert_eq!(state.sinks.len(), 2);
    let indices: Vec<u32> = state.streams.iter().map(|s| s.index).collect();
    assert_eq!(indices, [12, 13], "the Notification stream is WirePlumber's level, not an app");
    assert_eq!(state.streams[0].app, "Firefox");
    assert_eq!(state.streams[0].binary.as_deref(), Some("firefox"));
    assert!(state.streams[1].muted);

    audio::set_stream_mute(12, true).await;
    audio::set_stream_mute(13, false).await;
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap();
    assert_eq!(calls, "set-sink-input-mute 12 1\nset-sink-input-mute 13 0\n");
    let _ = std::fs::remove_dir_all(&dir);
}
