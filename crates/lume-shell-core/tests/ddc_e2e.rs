// SPDX-License-Identifier: GPL-3.0-or-later
//! The DDC/CI monitors against a fake `ddcutil` (a script, the only thing
//! on PATH with that name), never a real one: what is read, and how a drag's
//! writes are spaced. Its own test binary: it sets the process environment.

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use lume_shell_core::brightness;

/// Three monitors: bus 5 with both features, 6 without contrast, 7 mute.
const DDCUTIL: &str = r#"#!/bin/sh
case "$1" in
detect) cat <<END
Display 1
   I2C bus:  /dev/i2c-5
   DRM connector:           card1-HDMI-A-1
   Monitor:                 SAM:U28E590:SN00000001

Display 2
   I2C bus:  /dev/i2c-6
   DRM connector:           card1-DP-2
   Monitor:                 RTK::

Display 3
   I2C bus:  /dev/i2c-7
   DRM connector:           card1-DP-3
   Monitor:                 ACR:MUTE:1
END
;;
getvcp) case "$*" in
  *"--bus 5"*) echo "VCP 10 C 40 80"; echo "VCP 12 C 75 100";;
  *"--bus 6"*) echo "VCP 10 C 20 100"; echo "VCP 12 ERR"; exit 1;;
  *) exit 1;;
esac;;
setvcp) echo "start $*" >>"$DDC_LOG"; /bin/sleep 0.1; echo "end" >>"$DDC_LOG";;
esac
"#;

#[tokio::test(flavor = "multi_thread")]
async fn reads_and_spaces_its_writes() {
    let dir = std::env::temp_dir().join(format!("lume-ddc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("log");
    for (name, body) in [("ddcutil", DDCUTIL), ("brightnessctl", "#!/bin/sh\nexit 0\n")] {
        std::fs::write(dir.join(name), body).unwrap();
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // SAFETY: the only test of this binary; nothing else reads the environment yet.
    unsafe {
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", dir.display()));
        std::env::set_var("DDC_LOG", &log);
    }

    let outputs: Vec<_> = brightness::outputs().await.into_iter().filter(|o| o.id != "internal").collect();
    let seen: Vec<_> = outputs.iter().map(|o| (o.name.as_str(), o.connector.as_str(), o.value, o.contrast)).collect();
    // The mute one is not there; the one with no model goes by its connector.
    assert_eq!(seen, [("U28E590", "HDMI-A-1", 0.5, Some(0.75)), ("DP-2", "DP-2", 0.2, None)]);

    // A 60-step drag of the brightness, the contrast once, all at once.
    for i in 1..=60 {
        brightness::set(&outputs[0], i as f32 / 100.0).await;
    }
    brightness::set_contrast(&outputs[0], 0.3).await;
    brightness::set_contrast(&outputs[1], 0.3).await; // it has none: nothing
    let read = || std::fs::read_to_string(&log).unwrap_or_default();
    let start = Instant::now();
    while !(read().contains("setvcp 12 30") && read().ends_with("end\n")) {
        assert!(start.elapsed() < Duration::from_secs(5), "{}", read());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let text = read();
    let lines: Vec<&str> = text.lines().collect();
    // One at a time: every start is followed by its end.
    assert!(lines.chunks(2).all(|c| c.len() == 2 && c[0].starts_with("start") && c[1] == "end"), "{text}");
    let sets: Vec<&str> = lines.iter().filter_map(|l| l.strip_prefix("start ")).collect();
    assert!(sets.len() <= 4, "a drag is not one write per step: {text}");
    let last = |vcp: &str| sets.iter().rfind(|s| s.starts_with(vcp)).copied();
    assert_eq!(last("setvcp 10"), Some("setvcp 10 60 --bus 5 --noverify"));
    assert_eq!(last("setvcp 12"), Some("setvcp 12 30 --bus 5 --noverify"));
    assert!(!text.contains("--bus 6"));
    let _ = std::fs::remove_dir_all(&dir);
}
