//! A click takes you TO the app: the "default" action lets the app pick the
//! destination, then the shell focuses and raises the app's window itself
//! (Hyprland's `misc:focus_on_activate` is off). The port of `_windowTarget`
//! and `_focusTarget` of the QML `Notifications.qml`.

use std::sync::Arc;

use crate::hypr;

use super::Notification;
use super::apps::{self, Entry};

/// What identifies the app's window, captured BEFORE the action runs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Target {
    /// The web app's StartupWMClass, lowercase.
    pub startup_class: String,
    /// The entry's id and the desktop-entry hint, lowercase.
    pub ids: Vec<String>,
    /// The app's resolved name, lowercase.
    pub name: String,
    /// The raw app_name, lowercase.
    pub app_name: String,
    pub browser: bool,
    pub entry: Option<Arc<Entry>>,
}

/// Captures the window-matching target for `n` before its default action runs.
pub fn target(n: &Notification) -> Target {
    let startup_class = n
        .app
        .entry
        .as_ref()
        .map(|e| e.startup_class.to_lowercase())
        .unwrap_or_default();
    let mut ids = Vec::new();
    if let Some(e) = &n.app.entry
        && !e.id.is_empty()
    {
        ids.push(e.id.to_lowercase());
    }
    let de = apps::strip_desktop(&n.desktop_entry);
    if !de.is_empty() {
        ids.push(de.to_lowercase());
    }
    Target {
        startup_class,
        ids,
        name: n.app.name.to_lowercase(),
        app_name: n.app_name.to_lowercase(),
        browser: apps::is_browser(n),
        entry: n.app.entry.clone(),
    }
}

/// Picks the best Hyprland window for `t`: the web app's own window
/// (`StartupWMClass`), else a window of the app's desktop id, else a browser
/// window whose title names the app; ties go to the most recently focused.
pub fn best_window<'a>(t: &Target, clients: &'a [hypr::Client]) -> Option<&'a hypr::Client> {
    let app_dash = apps::collapse_ws_with(&t.app_name, "-");
    let app_flat = apps::collapse_ws_with(&t.app_name, "");
    let mut best: Option<&'a hypr::Client> = None;
    let mut best_score = 0.0_f64;

    for c in clients {
        if c.address.is_empty() {
            continue;
        }
        let cls = c.class.to_lowercase();
        let title = c.title.to_lowercase();
        let base = if !t.startup_class.is_empty() && cls == t.startup_class {
            100.0
        } else if !t.browser && !cls.is_empty() && t.ids.iter().any(|id| id == &cls) {
            90.0
        } else if !t.browser
            && !cls.is_empty()
            && t.ids.iter().any(|id| !id.is_empty() && (cls.contains(id.as_str()) || id.contains(cls.as_str())))
        {
            70.0
        } else if t.browser && !t.name.is_empty() && title.contains(&t.name) {
            60.0
        } else if !t.browser
            && !t.app_name.is_empty()
            && ((!app_dash.is_empty() && cls.contains(&app_dash)) || (!app_flat.is_empty() && cls.contains(&app_flat)))
        {
            50.0
        } else if !t.browser && !t.app_name.is_empty() && title.contains(&t.app_name) {
            30.0
        } else if t.browser && !cls.is_empty() && t.ids.iter().any(|id| id == &cls) {
            // A site with no web app and a tab title that doesn't name it:
            // the browser window used last is still the best guess.
            10.0
        } else {
            continue;
        };

        // Prefer the most recently used among equals.
        let score = base - (c.focus_history_id.min(9) as f64) * 0.1;
        if score > best_score {
            best_score = score;
            best = Some(c);
        }
    }

    best
}

/// Focuses and raises the best window for `t`, or launches the app when no
/// window matches.
pub async fn focus(t: Target) {
    let raw = match hypr::request("j/clients").await {
        Ok(r) => r,
        Err(err) => {
            log::warn!("notifications activate: hyprland j/clients failed: {err}");
            return;
        }
    };
    let clients: Vec<hypr::Client> = match serde_json::from_str(&raw) {
        Ok(c) => c,
        Err(err) => {
            log::warn!("notifications activate: invalid j/clients json: {err}");
            return;
        }
    };
    if let Some(c) = best_window(&t, &clients) {
        hypr::raise_window(&c.address, &c.workspace.name).await;
    } else if let Some(entry) = &t.entry {
        launch(entry);
    }
}

fn launch(entry: &Entry) {
    let cmd = clean_exec(&entry.exec);
    if cmd.is_empty() {
        return;
    }
    crate::detached::launch("sh", ["-c", cmd.as_str()]);
}

/// Strips desktop entry Exec field codes (`%f %F %u %U %i %c %k`) and unescapes
/// `%%` → `%`, leaving other `%` sequences (such as URL escapes) untouched.
pub(crate) fn clean_exec(exec: &str) -> String {
    let bytes = exec.as_bytes();
    let mut out = String::with_capacity(exec.len());
    let mut i = 0;
    while i < bytes.len() {
        // Drop quoted single field codes like `"%u"` or `'%F'` wholly so we do
        // not pass a stray empty argument to the app.
        if (bytes[i] == b'"' || bytes[i] == b'\'')
            && i + 3 < bytes.len()
            && bytes[i + 1] == b'%'
            && is_field_code(bytes[i + 2])
            && bytes[i + 3] == bytes[i]
        {
            i += 4;
            continue;
        }
        if bytes[i] == b'%' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'%' {
                out.push('%');
                i += 2;
                continue;
            }
            if is_field_code(bytes[i + 1]) {
                i += 2;
                continue;
            }
        }
        let ch = exec[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out.trim().to_string()
}

fn is_field_code(b: u8) -> bool {
    matches!(b, b'f' | b'F' | b'u' | b'U' | b'i' | b'c' | b'k')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::AppInfo;

    fn client(addr: &str, class: &str, title: &str, focus_history_id: i32) -> hypr::Client {
        hypr::Client {
            address: addr.into(),
            class: class.into(),
            title: title.into(),
            focus_history_id,
            ..hypr::Client::default()
        }
    }

    #[test]
    fn target_captures_fields_lowercased() {
        let entry = Arc::new(Entry {
            id: "WhatsApp".into(),
            name: "WhatsApp".into(),
            startup_class: "chrome-web.whatsapp.com__-Default".into(),
            ..Entry::default()
        });
        let n = Notification {
            app_name: "Google Chrome".into(),
            desktop_entry: "google-chrome.desktop".into(),
            app: AppInfo {
                key: "web:web.whatsapp.com".into(),
                name: "WhatsApp".into(),
                entry: Some(entry.clone()),
                ..AppInfo::default()
            },
            ..Notification::default()
        };
        let t = target(&n);
        assert_eq!(t.startup_class, "chrome-web.whatsapp.com__-default");
        assert_eq!(t.ids, vec!["whatsapp", "google-chrome"]);
        assert_eq!(t.name, "whatsapp");
        assert_eq!(t.app_name, "google chrome");
        assert!(t.browser);
        assert_eq!(t.entry, Some(entry));
    }

    #[test]
    fn best_window_prefers_higher_tier_and_recent_focus() {
        let t = Target {
            startup_class: "chrome-web.whatsapp.com__-default".into(),
            ids: vec!["whatsapp".into(), "google-chrome".into()],
            name: "whatsapp".into(),
            app_name: "google chrome".into(),
            browser: true,
            entry: None,
        };
        let clients = vec![
            client("", "chrome-web.whatsapp.com__-Default", "WhatsApp", 0), // empty address skipped
            client("0x1", "google-chrome", "GitHub", 0),                    // score 10
            client("0x2", "google-chrome", "WhatsApp — Chrome", 1),         // score 59.9
            client("0x3", "chrome-web.whatsapp.com__-Default", "WA", 5),    // score 99.5
            client("0x4", "chrome-web.whatsapp.com__-Default", "WA 2", 1),  // score 99.9
        ];
        let best = best_window(&t, &clients).expect("matched");
        assert_eq!(best.address, "0x4");

        // Without StartupWMClass windows, browser tab title (60) beats generic browser (10).
        let best_tab = best_window(&t, &clients[..3]).expect("matched");
        assert_eq!(best_tab.address, "0x2");

        // Without tab title match, falls back to browser window (10).
        let best_fallback = best_window(&t, &clients[..2]).expect("matched");
        assert_eq!(best_fallback.address, "0x1");
    }

    #[test]
    fn best_window_non_browser_scoring_tiers() {
        let t = Target {
            startup_class: String::new(),
            ids: vec!["org.gnome.nautilus".into()],
            name: "files".into(),
            app_name: "my files".into(),
            browser: false,
            entry: None,
        };
        let c_title = client("0x30", "other", "Open My Files", 0);        // 30
        let c_app_dash = client("0x50", "x-my-files-app", "x", 0);        // 50
        let c_app_flat = client("0x51", "myfiles", "x", 0);               // 50
        let c_id_sub = client("0x70", "nautilus", "x", 0);                // 70 (id contains cls)
        let c_id_exact = client("0x90", "org.gnome.Nautilus", "x", 9);    // 89.1

        assert_eq!(best_window(&t, &[c_title.clone()]).map(|c| c.address.as_str()), Some("0x30"));
        assert_eq!(best_window(&t, &[c_title.clone(), c_app_dash.clone()]).map(|c| c.address.as_str()), Some("0x50"));
        assert_eq!(best_window(&t, &[c_title.clone(), c_app_flat]).map(|c| c.address.as_str()), Some("0x51"));
        assert_eq!(best_window(&t, &[c_app_dash, c_id_sub.clone()]).map(|c| c.address.as_str()), Some("0x70"));
        assert_eq!(best_window(&t, &[c_id_sub, c_id_exact]).map(|c| c.address.as_str()), Some("0x90"));
        assert!(best_window(&t, &[client("0x99", "unrelated", "unrelated", 0)]).is_none());
    }

    #[test]
    fn clean_exec_strips_field_codes_and_preserves_urls() {
        assert_eq!(clean_exec("firefox %u"), "firefox");
        assert_eq!(clean_exec("code --unity-launch \"%F\""), "code --unity-launch");
        assert_eq!(clean_exec("app '%f' %i %c %k"), "app");
        assert_eq!(
            clean_exec("google-chrome --app=https://example.com/a%20b --pct=100%% %U"),
            "google-chrome --app=https://example.com/a%20b --pct=100%"
        );
    }
}
