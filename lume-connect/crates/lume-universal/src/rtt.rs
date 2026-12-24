//! How long a visited device takes to answer: the round trips of a visit, told in one log line
//! at its end. Only times are kept, nothing of what was sent.
//!
//! On the sealed channel they come for free: the app answers the signs of life a visit needs
//! anyway ([`crate::net`]). `hid -` on the cable answers nothing, so there it takes an echo of
//! its own ([`cable`]), only with [`CABLE_VAR`] set: it wakes the device four times a second.
//!
//! A round trip is desktop, link, device and back. It is not the time until the screen shows
//! it, and on Wi-Fi the app answers while on the cable the device's `cat` does.

use std::collections::VecDeque;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::time::Instant;
use tracing::{debug, info};

/// `1`: visits over the cable are measured too.
pub const CABLE_VAR: &str = "LUME_UNIVERSAL_RTT_CABLE";
/// As long as a sealed sign of life.
const LINE: usize = 23;

/// The round trips of one visit; logged when dropped, however the visit ends.
pub struct Rtts {
    device: String,
    via: &'static str,
    /// Asked and not answered yet, oldest first.
    asked: VecDeque<(u32, Instant)>,
    took_us: Vec<u32>,
}

#[derive(Debug, PartialEq, Eq)]
struct Summary {
    samples: usize,
    median: u32,
    p90: u32,
    max: u32,
}

impl Rtts {
    pub fn new(device: &str, via: &'static str) -> Self {
        Self { device: device.into(), via, asked: VecDeque::new(), took_us: Vec::new() }
    }

    pub fn asked(&mut self, n: u32, at: Instant) {
        self.asked.push_back((n, at));
    }

    /// An answer to something not asked in this visit counts for nothing.
    pub fn answered(&mut self, n: u32, at: Instant) {
        if let Some(i) = self.asked.iter().position(|(a, _)| *a == n) {
            let (_, t) = self.asked[i];
            self.asked.remove(i);
            self.took_us.push(u32::try_from((at - t).as_micros()).unwrap_or(u32::MAX));
        }
    }

    /// One measured elsewhere ([`crate::motion`]).
    pub fn took(&mut self, t: Duration) {
        self.took_us.push(u32::try_from(t.as_micros()).unwrap_or(u32::MAX));
    }

    fn summary(&self) -> Option<Summary> {
        let mut v = self.took_us.clone();
        v.sort_unstable();
        // Nearest rank: always a time that was measured.
        let at = |percent: usize| v[(v.len() * percent).div_ceil(100).max(1) - 1];
        (!v.is_empty()).then(|| Summary { samples: v.len(), median: at(50), p90: at(90), max: at(100) })
    }
}

impl Drop for Rtts {
    fn drop(&mut self) {
        let unanswered = self.asked.len();
        let Some(s) = self.summary() else {
            if unanswered > 0 {
                info!(device = %self.device, via = self.via, unanswered, "visit over: no round trip measured");
            }
            return;
        };
        let ms = |us: u32| f64::from(us) / 1000.0;
        info!(
            device = %self.device, via = self.via, samples = s.samples, unanswered,
            median_ms = ms(s.median), p90_ms = ms(s.p90), max_ms = ms(s.max),
            "visit over: round trip (there and back)"
        );
    }
}

/// An echo beside `hid -` for as long as what it returns is kept.
pub fn cable(adb: String, serial: &str, every: Duration) -> oneshot::Sender<()> {
    let (tx, over) = oneshot::channel::<()>();
    let serial = serial.to_string();
    tokio::spawn(async move {
        tokio::select! {
            r = echo(&adb, &serial, every) => if let Err(e) = r {
                debug!(%serial, "no echo over the cable: {e}");
            },
            _ = over => {}
        }
    });
    tx
}

async fn echo(adb: &str, serial: &str, every: Duration) -> std::io::Result<()> {
    let mut child = Command::new(adb)
        .args(["-s", serial, "shell", "-T", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut w = child.stdin.take().expect("piped");
    let mut r = child.stdout.take().expect("piped");
    let line = |n: u32| format!("{n:0width$}\n", width = LINE - 1);
    let (mut buf, mut got) = ([0u8; LINE], 0);
    // The first one waits for the shell to open: not a round trip.
    w.write_all(line(0).as_bytes()).await?;
    r.read_exact(&mut buf).await?;
    let mut rtts = Rtts::new(serial, "usb");
    let mut n = 0u32;
    let mut next = Instant::now();
    loop {
        tokio::select! {
            k = r.read(&mut buf[got..]) => {
                let at = Instant::now();
                match k? {
                    0 => return Ok(()),
                    k => got += k,
                }
                if got == LINE {
                    got = 0;
                    if let Some(n) = std::str::from_utf8(&buf).ok().and_then(|l| l.trim_end().parse().ok()) {
                        rtts.answered(n, at);
                    }
                }
            }
            () = tokio::time::sleep_until(next) => {
                n = n.wrapping_add(1);
                let at = Instant::now();
                next = at + every;
                rtts.asked(n, at);
                w.write_all(line(n).as_bytes()).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visit_is_summed_up_by_its_own_answers() {
        let t = Instant::now();
        let mut r = Rtts::new("phone", "wifi");
        assert_eq!(r.summary(), None);
        r.answered(7, t);
        assert_eq!(r.summary(), None, "asked before this visit");
        for n in 1..=10u32 {
            r.asked(n, t);
        }
        // Late and out of order; the last one never comes.
        for n in (1..=9u32).rev() {
            r.answered(n, t + Duration::from_millis(u64::from(n)));
        }
        r.answered(9, t + Duration::from_secs(9));
        assert_eq!(r.summary(), Some(Summary { samples: 9, median: 5000, p90: 9000, max: 9000 }));
        assert_eq!(r.asked.len(), 1);
    }

    #[tokio::test]
    async fn the_echo_of_the_cable_ends_with_its_visit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-rtt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (adb, log) = (dir.join("adb"), dir.join("log"));
        let script = format!("#!/bin/sh\necho \"$@\" >> {0}\ntee -a {0}\necho over >> {0}\n", log.display());
        std::fs::write(&adb, script).unwrap();
        std::fs::set_permissions(&adb, std::fs::Permissions::from_mode(0o755)).unwrap();
        let visit = cable(adb.display().to_string(), "S", Duration::from_millis(10));
        let read = || std::fs::read_to_string(&log).unwrap_or_default();
        let until = async |f: &dyn Fn(&str) -> bool| {
            for _ in 0..500 {
                if f(&read()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("{}", read());
        };
        until(&|l| l.lines().count() > 5).await;
        assert_eq!(read().lines().next(), Some("-s S shell -T cat"));
        drop(visit);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let n = read().lines().filter(|l| l.starts_with('0')).count();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(read().lines().filter(|l| l.starts_with('0')).count(), n, "asks nothing after the visit");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
