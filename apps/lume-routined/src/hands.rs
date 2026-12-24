// SPDX-License-Identifier: GPL-3.0-only
//! The real [`Hands`]: the screen filter (lume-comp), the default output's volume
//! (`pactl`) and each screen's brightness (lume-shell-core). Called from the engine's
//! thread; what is async runs on the daemon's runtime through `block_on`.

use std::process::{Command, Stdio};

use lume_shell_core::brightness;
use serde_json::{Value, json};
use tokio::runtime::Handle;

use crate::engine::{BRIGHTNESS, FILTER, Hands, Key, VOLUME};
use crate::gray::ScreenFilter;

pub struct RealHands {
    filter: ScreenFilter,
    rt: Handle,
}

impl RealHands {
    pub fn new(rt: Handle) -> Self {
        Self { filter: ScreenFilter::default(), rt }
    }
}

impl Hands for RealHands {
    fn read(&mut self, key: &Key) -> Result<Value, String> {
        match key.resource.as_str() {
            FILTER => self.filter.read().map(|(f, _)| json!(f)),
            VOLUME => volume().map(|v| json!(v)),
            BRIGHTNESS => {
                let id = key.by.as_deref().unwrap_or_default();
                let outputs = self.rt.block_on(brightness::outputs());
                let o = outputs.iter().find(|o| o.id == id).ok_or_else(|| format!("no display {id}"))?;
                Ok(json!((o.value * 100.0).round() as u64))
            }
            other => Err(format!("cannot read {other}")),
        }
    }

    fn write(&mut self, key: &Key, value: &Value) -> Result<Value, String> {
        match key.resource.as_str() {
            FILTER => {
                self.filter.write(value.as_str().ok_or("a filter is a name")?)?;
                Ok(value.clone())
            }
            VOLUME => {
                let to = value.as_f64().ok_or("a volume is a number")?.round().clamp(0.0, 150.0) as u64;
                pactl(&["set-sink-volume", "@DEFAULT_SINK@", &format!("{to}%")])?;
                match volume()? {
                    v if v.abs_diff(to) <= 1 => Ok(json!(v)),
                    v => Err(format!("the volume stayed at {v}%")),
                }
            }
            BRIGHTNESS => {
                let id = key.by.as_deref().unwrap_or_default();
                let to = value.as_f64().ok_or("a brightness is a number")?.clamp(0.0, 100.0) as f32 / 100.0;
                let outputs = self.rt.block_on(brightness::outputs());
                let o = outputs.iter().find(|o| o.id == id).ok_or_else(|| format!("no display {id}"))?;
                // Waits for the write: `pay` leaves right after it.
                let there = self.rt.block_on(brightness::set_now(o, to)).ok_or("the brightness was not set")?;
                Ok(json!((there * 100.0).round() as u64))
            }
            other => Err(format!("cannot set {other}")),
        }
    }

    fn displays(&mut self) -> Vec<String> {
        self.rt.block_on(brightness::outputs()).into_iter().map(|o| o.id).collect()
    }
}

fn pactl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("pactl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("pactl: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("pactl: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// The default output's volume, in percent: the first channel's.
fn volume() -> Result<u64, String> {
    let out = pactl(&["get-sink-volume", "@DEFAULT_SINK@"])?;
    percent(&out).ok_or_else(|| format!("pactl said: {}", out.trim()))
}

/// `Volume: front-left: 26214 /  40% / -23.87 dB,   front-right: …` → 40.
fn percent(s: &str) -> Option<u64> {
    let at = s.find('%')?;
    let head = &s[..at];
    let start = head.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
    head[start..].parse().ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_percent_of_pactl() {
        let s = "Volume: front-left: 26214 /  40% / -23.87 dB,   front-right: 26214 /  40% / -23.87 dB\n        balance 0.00\n";
        assert_eq!(super::percent(s), Some(40));
        assert_eq!(super::percent("Volume: mono: 65536 / 100% / 0.00 dB"), Some(100));
        assert_eq!(super::percent("nothing"), None);
    }
}
