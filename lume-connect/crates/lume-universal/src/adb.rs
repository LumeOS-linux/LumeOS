//! The `adb` side: which devices are on the cable, how big their screen is,
//! and the `hid -` processes that become their mouse and keyboard.
//!
//! Only USB transports are used. A wireless-debugging serial (`ip:port`,
//! `adb-...._adb-tls-connect._tcp`) is refused: keystrokes include passwords
//! and Wi-Fi waits for pairing with encryption.

use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::ballistics::FLAT;

/// `LUME_ADB` overrides the binary (tests use a fake one).
pub fn adb() -> String {
    std::env::var("LUME_ADB").unwrap_or_else(|_| "adb".into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDevice {
    pub serial: String,
    pub model: String,
}

/// Parses `adb devices -l` (or one `track-devices -l` update).
/// `LUME_UNIVERSAL_EXTRA_SERIALS` (comma-separated) admits serials without a
/// USB transport, such as an emulator on a test bench; never a network one.
pub fn parse_devices(text: &str) -> Vec<UsbDevice> {
    let extra: Vec<String> = std::env::var("LUME_UNIVERSAL_EXTRA_SERIALS")
        .map(|v| v.split(',').map(|s| s.trim().to_string()).collect())
        .unwrap_or_default();
    parse_devices_with(text, &extra)
}

fn parse_devices_with(text: &str, extra: &[String]) -> Vec<UsbDevice> {
    text.lines()
        .filter_map(|line| {
            let mut cols = line.split_whitespace();
            let serial = cols.next()?;
            if cols.next()? != "device" {
                return None;
            }
            if serial.contains(':') || serial.contains("._adb-tls-") {
                return None;
            }
            let rest: Vec<&str> = cols.collect();
            if !rest.iter().any(|c| c.starts_with("usb:")) && !extra.iter().any(|e| e == serial) {
                return None;
            }
            let model = rest
                .iter()
                .find_map(|c| c.strip_prefix("model:"))
                .unwrap_or("")
                .to_string();
            Some(UsbDevice {
                serial: serial.to_string(),
                model,
            })
        })
        .collect()
}

/// Follows `adb track-devices -l`: one full list per change, nothing in
/// between (the adb server pushes it; no polling). Restarts if adb exits.
pub fn track_devices(tx: mpsc::UnboundedSender<Vec<UsbDevice>>) {
    tokio::spawn(async move {
        let mut backoff = 1u64;
        loop {
            let child = Command::new(adb())
                .args(["track-devices", "-l"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn();
            match child {
                Ok(mut child) => {
                    let mut out = child.stdout.take().expect("piped");
                    loop {
                        let mut len = [0u8; 4];
                        if out.read_exact(&mut len).await.is_err() {
                            break;
                        }
                        let Some(n) = std::str::from_utf8(&len)
                            .ok()
                            .and_then(|s| usize::from_str_radix(s, 16).ok())
                        else {
                            warn!("adb track-devices: bad length");
                            break;
                        };
                        let mut body = vec![0u8; n];
                        if out.read_exact(&mut body).await.is_err() {
                            break;
                        }
                        backoff = 1;
                        if tx
                            .send(parse_devices(&String::from_utf8_lossy(&body)))
                            .is_err()
                        {
                            return;
                        }
                    }
                    let _ = child.kill().await;
                    let _ = tx.send(Vec::new());
                }
                Err(e) => debug!(error = %e, "adb not available"),
            }
            if tx.is_closed() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(30);
        }
    });
}

/// Current logical size (rotation applied) of the built-in screen from
/// `dumpsys display`: `mOverrideDisplayInfo=DisplayInfo{..., displayId 0,
/// ..., real 2560 x 1600, ...}`. Other displays (DeX, casting, virtual) are
/// skipped; a line without any `displayId` is taken as the built-in one.
pub fn parse_display_size(text: &str) -> Option<(u32, u32)> {
    let builtin = |l: &&str| l.contains("displayId 0,") || !l.contains("displayId ");
    let line = text
        .lines()
        .filter(builtin)
        .find(|l| l.contains("mOverrideDisplayInfo"))
        .or_else(|| text.lines().filter(builtin).find(|l| l.contains("DisplayInfo{")))?;
    let at = line.find(", real ")? + ", real ".len();
    let mut it = line[at..].split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty());
    let w = it.next()?.parse().ok()?;
    let h = it.next()?.parse().ok()?;
    Some((w, h))
}

/// Asked with `adb`, for at most `wait`.
pub async fn display_size(adb: &str, serial: &str, wait: Duration) -> Option<(u32, u32)> {
    let out = output_in(wait, Command::new(adb).args(["-s", serial, "shell", "dumpsys", "display"])).await.filter(answered)?;
    parse_display_size(&String::from_utf8_lossy(&out.stdout))
}

/// Android's pointer speed setting (`settings get system pointer_speed`,
/// -7..=7; 0 when never set or set back); `None` when unreadable.
pub fn parse_pointer_speed(text: &str) -> Option<i32> {
    match text.trim() {
        "null" => Some(0),
        t => t.parse::<i32>().ok().filter(|v| (-7..=7).contains(v)),
    }
}

/// What says that, one a line: the pointer speed, the version, and what turns the acceleration of
/// a mouse off (Samsung's setting, Android's own).
pub const ASK_SPEED: &str = "settings get system pointer_speed; getprop ro.build.version.sdk; \
     settings get system enhance_pointer_precision; settings get system mouse_pointer_acceleration_enabled";

/// The pointer speed, and which Android it is (`Build.VERSION.SDK_INT`, and
/// [`crate::ballistics::FLAT`]): asked with `adb`, for at most `wait`.
pub async fn pointer_speed(adb: &str, serial: &str, wait: Duration) -> (Option<i32>, Option<u8>) {
    let args = ["-s", serial, "shell", ASK_SPEED];
    match output_in(wait, Command::new(adb).args(args)).await.filter(answered) {
        Some(out) => parse_speed_and_android(&String::from_utf8_lossy(&out.stdout)),
        None => (None, None),
    }
}

fn parse_speed_and_android(text: &str) -> (Option<i32>, Option<u8>) {
    let mut lines = text.lines();
    let speed = lines.next().and_then(parse_pointer_speed);
    let sdk = lines.next().and_then(|l| l.trim().parse::<u8>().ok()).filter(|v| v & FLAT == 0);
    let flat = lines.any(|l| l.trim() == "0");
    (speed, sdk.map(|v| if flat { v | FLAT } else { v }))
}

/// How long a read-only query that a decision waits on may take (a device
/// that hangs must not hold the Sidecar check up).
pub const QUERY_WAIT: Duration = Duration::from_secs(3);

/// `cmd`'s output, or nothing after [`QUERY_WAIT`] (the child is killed).
async fn output_within(cmd: &mut Command) -> Option<std::process::Output> {
    output_in(QUERY_WAIT, cmd).await
}

/// What a command that failed left on its output is no answer.
fn answered(out: &std::process::Output) -> bool {
    out.status.success()
}

async fn output_in(wait: Duration, cmd: &mut Command) -> Option<std::process::Output> {
    cmd.stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    tokio::time::timeout(wait, cmd.output()).await.ok()?.ok()
}

/// The name Android gives the device (Settings > About), if any.
pub async fn device_name(serial: &str) -> Option<String> {
    let out = output_within(Command::new(adb()).args(["-s", serial, "shell", "settings", "get", "global", "device_name"])).await?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!name.is_empty() && name != "null").then_some(name)
}

/// The device's `adb reverse` rules (`tcp:4785 tcp:4785`...).
pub async fn reverse_list(serial: &str) -> Vec<String> {
    let Some(out) = output_within(Command::new(adb()).args(["-s", serial, "reverse", "--list"])).await else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect()
}

/// One `adb shell hid -` process: one HID device on the phone, alive until
/// stdin closes (the tool then destroys it) or the cable goes.
pub struct HidProc {
    child: Child,
    stdin: ChildStdin,
}

impl HidProc {
    pub async fn spawn(serial: &str, register: &str) -> std::io::Result<Self> {
        let mut child = Command::new(adb())
            .args(["-s", serial, "shell", "-T", "hid", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        // What `hid` or adb say when they fail goes to the log.
        if let Some(err) = child.stderr.take() {
            let serial = serial.to_string();
            tokio::spawn(async move {
                use tokio::io::AsyncBufReadExt;
                let mut lines = tokio::io::BufReader::new(err).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    warn!(%serial, "adb shell hid: {line}");
                }
            });
        }
        let mut stdin = child.stdin.take().expect("piped");
        stdin.write_all(register.as_bytes()).await?;
        stdin.flush().await?;
        Ok(Self { child, stdin })
    }

    /// The tool exits at once when it is missing or cannot open `/dev/uhid`.
    pub fn exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    pub async fn send(&mut self, line: &str) -> std::io::Result<()> {
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await
    }

    /// Closing stdin lets the tool remove the device cleanly; the kill is the
    /// fallback if it does not exit by itself.
    pub async fn close(mut self) {
        let _ = self.stdin.shutdown().await;
        drop(self.stdin);
        if tokio::time::timeout(std::time::Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_authorized_usb_devices_are_listed() {
        let text = "R52T30XXXX device usb:1-4 product:gta7litewifixx model:SM_T735 device:gta7litewifi transport_id:3\n\
                    RFCT20YYYY unauthorized usb:1-3 transport_id:4\n\
                    192.168.0.9:5555 device product:r0q model:SM_S901E transport_id:5\n\
                    adb-RFCT-abc._adb-tls-connect._tcp device product:r0q model:SM_S901E transport_id:6\n\
                    emulator-5554 device product:sdk model:sdk transport_id:7\n";
        assert_eq!(
            parse_devices(text),
            vec![UsbDevice {
                serial: "R52T30XXXX".into(),
                model: "SM_T735".into()
            }]
        );
        assert!(parse_devices("").is_empty());
    }

    #[test]
    fn an_emulator_is_listed_only_when_named_and_never_a_network_device() {
        let text = "emulator-5554          device product:sdk model:Pixel transport_id:1\n\
                    10.0.0.2:5555 device product:x model:Y transport_id:2\n";
        assert!(parse_devices_with(text, &[]).is_empty());
        let extra = ["emulator-5554".to_string(), "10.0.0.2:5555".to_string()];
        let got = parse_devices_with(text, &extra);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].serial, "emulator-5554");
    }

    #[test]
    fn display_size_follows_rotation() {
        let landscape = "  mOverrideDisplayInfo=DisplayInfo{\"Built-in Screen\", displayId 0, ..., real 2560 x 1600, largest app 2560 x 2560, smallest app 1600 x 1504, appVsyncOff 0, rotation 0}";
        assert_eq!(parse_display_size(landscape), Some((2560, 1600)));
        let portrait = "mBaseDisplayInfo=DisplayInfo{\"x\", real 1600 x 2560, rotation 1}\n  mOverrideDisplayInfo=DisplayInfo{\"x\", displayId 0, real 1600 x 2560, rotation 1}";
        assert_eq!(parse_display_size(portrait), Some((1600, 2560)));
        assert_eq!(parse_display_size("nothing here"), None);
        // A second display listed first (DeX, casting) is not the tablet's.
        let two = "  mOverrideDisplayInfo=DisplayInfo{\"HDMI\", displayId 2, real 1920 x 1080, rotation 0}\n  mOverrideDisplayInfo=DisplayInfo{\"Built-in\", displayId 0, real 1600 x 2560, rotation 1}";
        assert_eq!(parse_display_size(two), Some((1600, 2560)));
    }

    #[test]
    fn pointer_speed_is_read_only_when_sane() {
        assert_eq!(parse_pointer_speed("3\n"), Some(3));
        assert_eq!(parse_pointer_speed("-7"), Some(-7));
        assert_eq!(parse_pointer_speed("null\n"), Some(0));
        assert_eq!(parse_pointer_speed(""), None);
        assert_eq!(parse_pointer_speed("12"), None);
        assert_eq!(parse_speed_and_android("null\n36\n"), (Some(0), Some(36)));
        assert_eq!(parse_speed_and_android("Failure calling service settings\n34\n"), (None, Some(34)));
        assert_eq!(parse_speed_and_android("-3\n"), (Some(-3), None));
        for (text, android) in [("0\nnull", 36 | FLAT), ("null\n0", 36 | FLAT), ("1\nnull", 36), ("null\nnull", 36), ("1\n1", 36)] {
            assert_eq!(parse_speed_and_android(&format!("0\n36\n{text}\n")), (Some(0), Some(android)), "{text}");
        }
    }
}
