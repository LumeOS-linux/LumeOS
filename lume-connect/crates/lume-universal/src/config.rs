//! `~/.config/lume-connect/universal.json`: which device sits beyond which
//! edge of which output. Settings > Displays will write the same file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::pointer::AccelParams;
use crate::wire::Edge;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub devices: Vec<DeviceLink>,
}

/// How a device is used when it is plugged in. Sidecar (the device as a
/// screen of the desktop) belongs to `lume-sidecar`; this daemon skips it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Universal,
    Sidecar,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLink {
    /// `adb` serial (only USB transports are used).
    pub serial: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mode: Mode,
    /// Desktop output the device sits next to (`DP-1`, `eDP-1`...).
    pub output: String,
    /// Side of that output: `left`, `right`, `top`, `bottom`.
    pub edge: String,
    /// Px of push past an edge before control crosses (both ways).
    #[serde(default = "default_resist")]
    pub resist: u16,
    /// Android "pointer speed" setting, -7..=7. Unset: read from the device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer_speed: Option<i32>,
}

/// Below this a brush of the edge would take the pointer; above it, nobody
/// gets across. The compositor refuses anything outside.
pub const MIN_RESIST: u16 = 8;
pub const MAX_RESIST: u16 = 2000;

fn default_resist() -> u16 {
    24
}

impl DeviceLink {
    pub fn edge(&self) -> Option<Edge> {
        Edge::parse(&self.edge)
    }

    /// The configured speed wins over the one read from the device.
    pub fn accel(&self, device_speed: Option<i32>) -> AccelParams {
        let speed = self.pointer_speed.or(device_speed).unwrap_or(0);
        AccelParams {
            scale: (speed.clamp(-7, 7) as f32 / 4.0).exp2(),
            ..AccelParams::default()
        }
    }
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        // No home: no configuration (never one planted in a shared directory).
        .unwrap_or_default();
    if base.as_os_str().is_empty() {
        return PathBuf::new();
    }
    base.join("lume-connect/universal.json")
}

impl Config {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Written to a temporary file and renamed: a reader never sees half.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let raw = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, raw + "\n")?;
        std::fs::rename(tmp, path)
    }

    /// Devices driven by this daemon, with their link id (1-based, stable while
    /// the file does not change).
    pub fn universal_links(&self) -> impl Iterator<Item = (u8, &DeviceLink)> {
        self.devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.mode == Mode::Universal && d.edge().is_some())
            .take(250)
            .map(|(i, d)| (i as u8 + 1, d))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_file_gets_defaults_and_bad_edges_are_skipped() {
        let cfg: Config = serde_json::from_str(
            r#"{"devices":[
                {"serial":"R52T","output":"DP-1","edge":"right"},
                {"serial":"X","output":"DP-1","edge":"diagonal"},
                {"serial":"S22","output":"eDP-1","edge":"left","mode":"sidecar"},
                {"serial":"P","output":"eDP-1","edge":"bottom","pointer_speed":4}
            ]}"#,
        )
        .unwrap();
        let links: Vec<_> = cfg.universal_links().map(|(i, d)| (i, d.serial.as_str())).collect();
        assert_eq!(links, vec![(1, "R52T"), (4, "P")]);
        assert_eq!(cfg.devices[0].resist, 24);
        assert_eq!(cfg.devices[0].accel(None).scale, 1.0);
        assert_eq!(cfg.devices[3].accel(None).scale, 2.0);
        // Unset: what the device says; set: the configuration wins.
        assert_eq!(cfg.devices[0].accel(Some(-4)).scale, 0.5);
        assert_eq!(cfg.devices[3].accel(Some(-4)).scale, 2.0);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = std::env::temp_dir().join(format!("lume-universal-cfg-{}", std::process::id()));
        let path = dir.join("universal.json");
        let cfg = Config {
            devices: vec![DeviceLink {
                serial: "R52T".into(),
                name: "Tab S7 FE".into(),
                mode: Mode::Universal,
                output: "DP-1".into(),
                edge: "right".into(),
                resist: 30,
                pointer_speed: None,
            }],
        };
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
        assert_eq!(Config::load(&dir.join("none.json")).unwrap(), Config::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
