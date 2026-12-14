//! Captive portal probe (phase 1; the full background service stays in QML for
//! now). Runs the shell's `scripts/captive-portal.sh probe` once on island open
//! and opens the login URL with `xdg-open` when requested.

use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::shell;

const FALLBACK_URL: &str = "http://neverssl.com";
const PROBE_TIMEOUT: Duration = Duration::from_secs(12);

/// Runs `captive-portal.sh probe` once and returns the portal URL if the
/// current Wi-Fi network sits behind a captive portal.
pub async fn probe() -> Option<String> {
    let script = shell::script_path("captive-portal.sh");
    let mut cmd = Command::new("bash");
    cmd.arg(&script)
        .arg("probe")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(PROBE_TIMEOUT, cmd.output()).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    parse_probe(&String::from_utf8_lossy(&out.stdout))
}

fn parse_probe(stdout: &str) -> Option<String> {
    let line = stdout.trim();
    if let Some(rest) = line.strip_prefix("portal") {
        let rest = rest.trim();
        // Matches CaptivePortal.qml: empty redirect falls back to neverssl.com.
        if rest.is_empty() {
            return Some(FALLBACK_URL.to_string());
        }
        return Some(rest.to_string());
    }
    None
}

/// Opens the captive portal login URL in the default browser, detached.
pub fn open(url: &str) {
    let target = if url.trim().is_empty() { FALLBACK_URL } else { url.trim() };
    crate::detached::launch("xdg-open", [target]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_probe_verdicts() {
        assert_eq!(parse_probe("online\n"), None);
        assert_eq!(parse_probe("offline\n"), None);
        assert_eq!(parse_probe("nodns\n"), None);
        assert_eq!(parse_probe("portal\n"), Some(FALLBACK_URL.to_string()));
        assert_eq!(
            parse_probe("portal http://hotspot.example/login\n"),
            Some("http://hotspot.example/login".to_string())
        );
    }
}
