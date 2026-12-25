// SPDX-License-Identifier: GPL-3.0-only
//! The real [`Hands`]: the screen filter (lume-comp), the default output's volume
//! (`pactl`) and each screen's brightness (lume-shell-core). Called from the engine's
//! thread; what is async runs on the daemon's runtime through `block_on`.

//!
//! Every command has a limit and is killed past it: a sound server that does not answer
//! must not hold the gray, which waits on the same thread.

use std::future::Future;
use std::process::Stdio;
use std::time::Duration;

use lume_shell_core::brightness::{self, Output};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::runtime::Handle;

use crate::engine::{BRIGHTNESS, FILTER, Hands, Key, VOLUME};
use crate::gray::ScreenFilter;

const SOUND_LIMIT: Duration = Duration::from_secs(2);
/// Looking for the displays asks each monitor over a slow wire.
const DISPLAYS_LIMIT: Duration = Duration::from_secs(6);
const DISPLAY_LIMIT: Duration = Duration::from_secs(4);

pub struct RealHands {
    filter: ScreenFilter,
    rt: Handle,
    /// The program, and what goes before its arguments (tests).
    pactl: Vec<String>,
}

impl RealHands {
    pub fn new(rt: Handle) -> Self {
        Self { filter: ScreenFilter::default(), rt, pactl: vec!["pactl".into()] }
    }

    /// Waits for `f` at most `limit`; past it, `f` is dropped and its command killed.
    fn within<T>(&self, limit: Duration, what: &str, f: impl Future<Output = T>) -> Result<T, String> {
        self.rt
            .block_on(async { tokio::time::timeout(limit, f).await })
            .map_err(|_| format!("{what} did not answer in {} s", limit.as_secs()))
    }

    fn pactl(&self, args: &[&str]) -> Result<String, String> {
        let run = async {
            Command::new(&self.pactl[0]).args(&self.pactl[1..]).args(args).stdin(Stdio::null()).kill_on_drop(true).output().await
        };
        let out = self.within(SOUND_LIMIT, "pactl", run)?.map_err(|e| format!("pactl: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!("pactl: {}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    }

    /// An output's volume, in percent: the first channel's.
    fn volume(&self, sink: &str) -> Result<u64, String> {
        let out = self.pactl(&["get-sink-volume", sink])?;
        percent(&out).ok_or_else(|| format!("pactl said: {}", out.trim()))
    }

    fn display(&self, id: &str) -> Result<Output, String> {
        let outputs = self.within(DISPLAYS_LIMIT, "the displays", brightness::outputs())?;
        outputs.into_iter().find(|o| o.id == id).ok_or_else(|| format!("no display {id}"))
    }
}

fn sink_of(key: &Key) -> &str {
    key.by.as_deref().unwrap_or("@DEFAULT_SINK@")
}

impl Hands for RealHands {
    fn read(&mut self, key: &Key) -> Result<Value, String> {
        match key.resource.as_str() {
            FILTER => self.filter.read().map(|(f, _)| json!(f)),
            VOLUME => self.volume(sink_of(key)).map(|v| json!(v)),
            BRIGHTNESS => {
                let o = self.display(key.by.as_deref().unwrap_or_default())?;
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
                self.pactl(&["set-sink-volume", sink_of(key), &format!("{to}%")])?;
                match self.volume(sink_of(key))? {
                    v if v.abs_diff(to) <= 1 => Ok(json!(v)),
                    v => Err(format!("the volume stayed at {v}%")),
                }
            }
            BRIGHTNESS => {
                let to = value.as_f64().ok_or("a brightness is a number")?.clamp(0.0, 100.0) as f32 / 100.0;
                let o = self.display(key.by.as_deref().unwrap_or_default())?;
                // Waits for the write: `pay` leaves right after it.
                let there = self
                    .within(DISPLAY_LIMIT, "the display", brightness::set_now(&o, to))?
                    .ok_or("the brightness was not set")?;
                Ok(json!((there * 100.0).round() as u64))
            }
            other => Err(format!("cannot set {other}")),
        }
    }

    fn sink(&mut self) -> Result<String, String> {
        let name = self.pactl(&["get-default-sink"])?.trim().to_string();
        if name.is_empty() { Err("no sound output".into()) } else { Ok(name) }
    }

    fn displays(&mut self) -> Vec<String> {
        match self.within(DISPLAYS_LIMIT, "the displays", brightness::outputs()) {
            Ok(outputs) => outputs.into_iter().map(|o| o.id).collect(),
            Err(why) => {
                log::warn!("{why}");
                Vec::new()
            }
        }
    }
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
    use super::*;
    use std::time::Instant;

    /// Hands whose `pactl` is `script`, run by sh, with what it was asked in the file given back.
    fn with_pactl(tag: &str, script: &str) -> (tokio::runtime::Runtime, RealHands, std::path::PathBuf) {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let asked = std::env::temp_dir().join(format!("lume-routined-pactl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_file(&asked);
        let script = format!("echo \"$@\" >> {}; {script}", asked.display());
        let mut h = RealHands::new(rt.handle().clone());
        h.pactl = ["sh", "-c", &script, "pactl"].map(String::from).to_vec();
        (rt, h, asked)
    }

    #[test]
    fn a_sound_server_that_does_not_answer_is_given_up() {
        let (_rt, mut h, asked) = with_pactl("hung", "exec sleep 20");
        let k = Key::by(VOLUME, "speakers");
        let from = Instant::now();
        assert!(h.read(&k).unwrap_err().contains("did not answer"));
        assert!(h.write(&k, &json!(40)).unwrap_err().contains("did not answer"));
        assert!(h.sink().unwrap_err().contains("did not answer"));
        assert!(from.elapsed() < Duration::from_secs(10), "took {:?}", from.elapsed());
        let _ = std::fs::remove_file(asked);
    }

    #[test]
    fn a_display_that_does_not_answer_is_given_up() {
        let (_rt, h, _) = with_pactl("display", "true");
        let from = Instant::now();
        let r = h.within(Duration::from_millis(100), "the display", std::future::pending::<()>());
        assert!(r.unwrap_err().contains("did not answer"));
        assert!(from.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_volume_is_of_the_output_named_not_of_the_one_in_use() {
        let (_rt, mut h, asked) = with_pactl("named", "case $1 in get-default-sink) echo headphones;; *) echo 'Volume: mono: 1 / 70% / 0 dB';; esac");
        assert_eq!(h.sink().unwrap(), "headphones");
        let k = Key::by(VOLUME, "speakers");
        assert_eq!(h.read(&k).unwrap(), json!(70));
        assert_eq!(h.write(&k, &json!(70)).unwrap(), json!(70));
        let asked_for = std::fs::read_to_string(&asked).unwrap();
        assert_eq!(
            asked_for.lines().collect::<Vec<_>>(),
            ["get-default-sink", "get-sink-volume speakers", "set-sink-volume speakers 70%", "get-sink-volume speakers"]
        );
        let _ = std::fs::remove_file(asked);
    }

    #[test]
    fn the_percent_of_pactl() {
        let s = "Volume: front-left: 26214 /  40% / -23.87 dB,   front-right: 26214 /  40% / -23.87 dB\n        balance 0.00\n";
        assert_eq!(super::percent(s), Some(40));
        assert_eq!(super::percent("Volume: mono: 65536 / 100% / 0.00 dB"), Some(100));
        assert_eq!(super::percent("nothing"), None);
    }
}
