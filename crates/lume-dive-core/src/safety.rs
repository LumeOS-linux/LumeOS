// SPDX-License-Identifier: GPL-3.0-or-later
//! Sensitive-window blocklist protecting password managers, privilege prompts, and lockscreens.

use crate::config::DiveConfig;

/// Default sensitive `app_id` substrings blocked from capture and synthetic input.
pub fn default_blocked_app_ids() -> Vec<String> {
    [
        "bitwarden",
        "keepassxc",
        "1password",
        "enpass",
        "seahorse",
        "gnome-keyring",
        "pinentry",
        "polkit",
        "lxqt-policykit",
        "hyprpolkitagent",
        "hyprlock",
        "swaylock",
        "gtklock",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

/// Returns `true` if a window's `app_id` or `title` matches a blocked sensitive pattern.
pub fn is_window_blocked(app_id: &str, title: &str, config: &DiveConfig) -> bool {
    let app_lower = app_id.trim().to_ascii_lowercase();
    let title_lower = title.trim().to_ascii_lowercase();

    for pattern in &config.blocked_app_ids {
        let p = pattern.trim().to_ascii_lowercase();
        if p.is_empty() {
            continue;
        }
        if app_lower.contains(&p) {
            return true;
        }
    }

    // Extra defense-in-depth for authentication dialogs even if app_id is generic.
    title_lower.contains("authenticate") && app_lower.contains("agent")
        || title_lower.contains("pinentry")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{OverlayColor, OverlayItem};
    use crate::protocol::{ClientRequest, DaemonEvent};

    #[test]
    fn blocks_sensitive_apps_case_insensitively() {
        let cfg = DiveConfig::default();
        assert!(is_window_blocked("Bitwarden", "Bitwarden Vault", &cfg));
        assert!(is_window_blocked("org.keepassxc.KeePassXC", "Passwords.kdbx", &cfg));
        assert!(is_window_blocked("polkit-gnome-authentication-agent-1", "Authenticate", &cfg));
        assert!(!is_window_blocked("firefox", "Rust docs", &cfg));
        assert!(!is_window_blocked("com.mitchellh.ghostty", "cargo test", &cfg));
    }

    #[test]
    fn protocol_and_overlay_roundtrip() {
        let req = ClientRequest::OverlayAdd {
            items: vec![
                OverlayItem::Arrow {
                    id: "a1".into(),
                    from_x: 100.0,
                    from_y: 200.0,
                    to_x: 340.0,
                    to_y: 420.0,
                    label: Some("Click here".into()),
                    color: OverlayColor::Cyan,
                    ttl_ms: 5000,
                },
                OverlayItem::HighlightBox {
                    id: "h1".into(),
                    x: 300.0,
                    y: 400.0,
                    width: 120.0,
                    height: 36.0,
                    label: Some("Save".into()),
                    color: OverlayColor::Accent,
                    ttl_ms: 5000,
                },
            ],
        };
        let raw = serde_json::to_string(&req).unwrap();
        assert_eq!(serde_json::from_str::<ClientRequest>(&raw).unwrap(), req);

        let ev = DaemonEvent::Aborted {
            reason: "physical_pointer_motion".into(),
        };
        let raw_ev = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<DaemonEvent>(&raw_ev).unwrap(), ev);
    }
}
