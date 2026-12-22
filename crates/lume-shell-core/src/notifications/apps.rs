//! WHICH APP a notification came from, and the text helpers the pills read.
//! The port of `info()`, `webApps`, `pwaForHost`, `tmpTagEntry`,
//! `originHost`, `plainBody` and `title` of the QML `Notifications.qml`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{AppInfo, Image, Notification};

const BROWSER_IDS: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "com.google.chrome",
    "chromium",
    "chromium-browser",
    "org.chromium.chromium",
    "brave-browser",
    "com.brave.browser",
    "microsoft-edge",
    "vivaldi-stable",
];

const BROWSER_NAMES: &[&str] = &[
    "google chrome",
    "chromium",
    "brave",
    "microsoft edge",
    "vivaldi",
];

const HOST_NOISE: &[&str] = &["www", "web", "app", "apps", "m", "mail", "cloud", "office", "com"];

/// A desktop entry, as far as notifications read it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    /// The desktop file id ("org.gnome.Nautilus", "brave-xyz-Default").
    pub id: String,
    pub name: String,
    /// The `Icon=` value (theme name or absolute path).
    pub icon: String,
    /// `StartupWMClass=`, as written.
    pub startup_class: String,
    /// `Exec=`, as written (field codes included).
    pub exec: String,
    pub no_display: bool,
}

/// Every installed desktop entry, loaded once.
#[derive(Debug, Clone, Default)]
pub struct Index {
    entries: Vec<Arc<Entry>>,
    /// Host (lowercase) → first visible Chromium web app matching it.
    web_apps: HashMap<String, Arc<Entry>>,
}

impl Index {
    /// Scans the XDG and Flatpak applications directories once, in priority
    /// order (earlier wins on the same desktop file id).
    pub fn load() -> Index {
        Index::load_from(&application_dirs())
    }

    /// Like [`Index::load`], from `dirs` only (in priority order): for whoever
    /// must not trust the user's own entries (the polkit agent).
    pub fn load_from(dirs: &[PathBuf]) -> Index {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for dir in dirs {
            if dir.is_dir() {
                scan_dir(dir, dir, 0, &mut seen, &mut entries);
            }
        }
        Index::from_entries(entries)
    }

    pub fn from_entries(entries: Vec<Entry>) -> Index {
        let entries: Vec<Arc<Entry>> = entries.into_iter().map(Arc::new).collect();
        let mut web_apps = HashMap::new();
        for e in &entries {
            if e.no_display {
                continue;
            }
            if let Some(host) = parse_web_app_host(&e.startup_class) {
                web_apps.entry(host).or_insert_with(|| e.clone());
            }
        }
        Index { entries, web_apps }
    }

    /// Every entry, in priority order.
    pub fn entries(&self) -> &[Arc<Entry>] {
        &self.entries
    }

    /// Exact id first, then case-insensitive id.
    pub fn by_id(&self, id: &str) -> Option<Arc<Entry>> {
        if id.is_empty() {
            return None;
        }
        if let Some(e) = self.entries.iter().find(|e| e.id == id) {
            return Some(e.clone());
        }
        let lower = id.to_lowercase();
        self.entries.iter().find(|e| e.id.to_lowercase() == lower).cloned()
    }

    /// A window class's entry, as the QML dock finds it, case aside:
    /// `StartupWMClass`, the id, the id's last part (org.kde.dolphin →
    /// dolphin), the name.
    pub fn for_class(&self, class: &str) -> Option<Arc<Entry>> {
        if class.is_empty() {
            return None;
        }
        let class = class.to_lowercase();
        let find = |of: fn(&Entry) -> &str| self.entries.iter().find(|e| of(e).to_lowercase() == class).cloned();
        find(|e| &e.startup_class)
            .or_else(|| find(|e| &e.id))
            .or_else(|| find(|e| e.id.rsplit('.').next().unwrap_or_default()))
            .or_else(|| find(|e| &e.name))
    }

    /// Quickshell's heuristic lookup: `by_id`, then `StartupWMClass` exact,
    /// then `StartupWMClass` case-insensitive.
    pub fn heuristic_lookup(&self, name: &str) -> Option<Arc<Entry>> {
        if name.is_empty() {
            return None;
        }
        if let Some(e) = self.by_id(name) {
            return Some(e);
        }
        if let Some(e) = self.entries.iter().find(|e| !e.startup_class.is_empty() && e.startup_class == name) {
            return Some(e.clone());
        }
        let lower = name.to_lowercase();
        self.entries
            .iter()
            .find(|e| !e.startup_class.is_empty() && e.startup_class.to_lowercase() == lower)
            .cloned()
    }

    /// The Chromium web app whose StartupWMClass carries `host`.
    pub fn web_app(&self, host: &str) -> Option<Arc<Entry>> {
        if host.is_empty() {
            return None;
        }
        self.web_apps.get(&host.to_lowercase()).cloned()
    }

    /// An installed PWA (`Exec` contains `--app-id=`, visible) whose name
    /// contains a meaningful label of `host`; shortest name wins.
    pub fn pwa_for_host(&self, host: &str) -> Option<Arc<Entry>> {
        let lower = host.to_lowercase();
        let mut parts: Vec<&str> = lower.split('.').collect();
        parts.pop();
        let labels: Vec<&str> = parts
            .into_iter()
            .filter(|l| l.len() > 2 && !HOST_NOISE.contains(l))
            .collect();
        if labels.is_empty() {
            return None;
        }
        let mut best: Option<(usize, &Arc<Entry>)> = None;
        for e in &self.entries {
            if e.no_display || !e.exec.contains("--app-id=") {
                continue;
            }
            let nm = e.name.to_lowercase();
            if !labels.iter().any(|l| nm.contains(l)) {
                continue;
            }
            let len = e.name.chars().count();
            if best.is_none_or(|(best_len, _)| len < best_len) {
                best = Some((len, e));
            }
        }
        best.map(|(_, e)| e.clone())
    }

    /// A browser profile can name its app through `TMPDIR=$XDG_RUNTIME_DIR/<id>`,
    /// which makes Chromium place its logo under `/run/user/<uid>/<id>/org.chromium...`.
    fn tmp_tag_entry(&self, n: &Notification) -> Option<Arc<Entry>> {
        tmp_tag(&n.app_icon).and_then(|id| self.by_id(id))
    }

    /// Resolves a notification's app identity (`key`, `name`, `icon`, `host`,
    /// and desktop `entry`), matching `Notifications.qml::info()`.
    pub fn info(&self, n: &Notification) -> AppInfo {
        // Fixed, not looked up: an installed "Screenshot" app must not take these over.
        let shot = n.shot_kind();
        if !shot.is_empty() {
            let glyph = match shot {
                "error" => "dialog-error-symbolic",
                "text" => "edit-copy-symbolic",
                _ => "camera-photo-symbolic",
            };
            return AppInfo {
                key: "screenshot".into(),
                name: "Screenshot".into(),
                icon: glyph.into(),
                host: String::new(),
                entry: None,
            };
        }
        // Fixed too: "Color Picker" must not resolve to some installed app's icon.
        if n.color().is_some() {
            return AppInfo {
                key: "color-picker".into(),
                name: "Color Picker".into(),
                icon: "color-select-symbolic".into(),
                host: String::new(),
                entry: None,
            };
        }

        let de = strip_desktop(&n.desktop_entry).to_lowercase();
        let an = n.app_name.as_str();

        if is_browser(n) {
            let host = origin_host(n);
            if !host.is_empty() {
                if let Some(t) = self.tmp_tag_entry(n) {
                    return AppInfo {
                        key: t.id.to_lowercase(),
                        name: t.name.clone(),
                        icon: t.icon.clone(),
                        host,
                        entry: Some(t),
                    };
                }
                let e = self
                    .pwa_for_host(&host)
                    .or_else(|| self.web_app(&host))
                    .or_else(|| host.strip_prefix("www.").and_then(|h| self.web_app(h)));
                if let Some(e) = e {
                    return AppInfo {
                        key: format!("web:{host}"),
                        name: e.name.clone(),
                        icon: e.icon.clone(),
                        host,
                        entry: Some(e),
                    };
                }
                let icon = self
                    .by_id(&de)
                    .filter(|b| !b.icon.is_empty())
                    .map_or_else(|| "google-chrome".into(), |b| b.icon.clone());
                return AppInfo {
                    key: format!("web:{host}"),
                    name: host.clone(),
                    icon,
                    host,
                    entry: None,
                };
            }
        }

        if !de.is_empty()
            && let Some(e) = self.by_id(&de).or_else(|| self.heuristic_lookup(&de))
        {
            return AppInfo {
                key: e.id.to_lowercase(),
                name: e.name.clone(),
                icon: e.icon.clone(),
                host: String::new(),
                entry: Some(e),
            };
        }

        if !an.is_empty() {
            let dashed = collapse_ws_with(&an.to_lowercase(), "-");
            if let Some(e) = self.heuristic_lookup(an).or_else(|| self.heuristic_lookup(&dashed)) {
                return AppInfo {
                    key: e.id.to_lowercase(),
                    name: e.name.clone(),
                    icon: e.icon.clone(),
                    host: String::new(),
                    entry: Some(e),
                };
            }
        }

        // No entry: app_icon (skipping Chromium's ephemeral /tmp/ logos), else
        // the themed-icon form of `n.image` (libnotify's `-i`).
        let mut icon = n.app_icon.strip_prefix("file://").unwrap_or(&n.app_icon).to_string();
        if icon.starts_with("/tmp/") {
            icon.clear();
        }
        if icon.is_empty()
            && let Image::Icon(name) = &n.image
        {
            icon = name.clone();
        }
        let key = if !an.is_empty() {
            an.to_lowercase()
        } else if !de.is_empty() {
            de.clone()
        } else {
            "unknown".to_string()
        };
        let name = if !an.is_empty() {
            an.to_string()
        } else if !de.is_empty() {
            de
        } else {
            "Notification".to_string()
        };
        if icon.is_empty() {
            icon = key.clone();
        }
        AppInfo { key, name, icon, host: String::new(), entry: None }
    }
}

/// Strips a trailing `.desktop` suffix, case-insensitively.
pub fn strip_desktop(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 8 && b[b.len() - 8..].eq_ignore_ascii_case(b".desktop") {
        &s[..b.len() - 8]
    } else {
        s
    }
}

/// Normalizes a host or URL (from `x-kde-origin-name`) to a bare lowercase host.
pub fn normalize_host(s: &str) -> String {
    let lower = s.trim().to_lowercase();
    let mut rest = lower.as_str();
    if let Some((scheme, after)) = rest.split_once("://")
        && !scheme.is_empty()
        && scheme.bytes().all(|b| b.is_ascii_lowercase())
    {
        rest = after;
    }
    if let Some(i) = rest.find(['/', '?', '#']) {
        rest = &rest[..i];
    }
    if let Some((host, port)) = rest.rsplit_once(':')
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
    {
        rest = host;
    }
    rest.to_string()
}

/// The site a browser notification came from: the `x-kde-origin-name` hint,
/// else the fallback first line of the body.
pub fn origin_host(n: &Notification) -> String {
    if let Some(h) = n.hint_str("x-kde-origin-name")
        && !h.is_empty()
    {
        return normalize_host(h);
    }
    match_origin_line(&n.body).map(|(host, _)| host).unwrap_or_default()
}

pub fn is_browser(n: &Notification) -> bool {
    let de = strip_desktop(&n.desktop_entry).to_lowercase();
    if BROWSER_IDS.contains(&de.as_str()) {
        return true;
    }
    let an = n.app_name.to_lowercase();
    BROWSER_NAMES.contains(&an.as_str())
}

/// Body as plain text for the pills: without the fallback origin line, without
/// markup, entities decoded, consecutive newlines collapsed and trimmed.
pub fn plain_body(n: &Notification) -> String {
    let mut b = n.body.as_str();
    // Only on the fallback path: with the hint, a host-shaped first line is the site's own message.
    if is_browser(n)
        && n.hint_str("x-kde-origin-name").is_none_or(|s| s.is_empty())
        && let Some((_, end)) = match_origin_line(b)
    {
        b = &b[end..];
    }
    let b = replace_br_tags(b);
    let b = strip_html_tags(&b);
    let b = b
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let mut out = String::with_capacity(b.len());
    let mut prev_nl = false;
    for ch in b.chars() {
        if ch == '\n' {
            if !prev_nl {
                out.push('\n');
                prev_nl = true;
            }
        } else {
            out.push(ch);
            prev_nl = false;
        }
    }
    out.trim().to_string()
}

/// One-line title: newlines collapsed to spaces, trimmed; empty falls back to `n.app.name`.
pub fn title(n: &Notification) -> String {
    let mut out = String::with_capacity(n.summary.len());
    let mut chars = n.summary.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if ch.is_whitespace() {
            let mut has_nl = ch == '\n';
            let mut end = start + ch.len_utf8();
            while let Some(&(i, c)) = chars.peek() {
                if !c.is_whitespace() {
                    break;
                }
                if c == '\n' {
                    has_nl = true;
                }
                end = i + c.len_utf8();
                chars.next();
            }
            if has_nl {
                out.push(' ');
            } else {
                out.push_str(&n.summary[start..end]);
            }
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() { n.app.name.clone() } else { trimmed.to_string() }
}

// ===== internals =====

pub(crate) fn collapse_ws_with(s: &str, repl: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                out.push_str(repl);
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    out
}

/// Parses `^(?:chrome|brave|msedge)-(.+?)__.*-(?:default|profile_\d+)$` on the
/// lowercased StartupWMClass, returning the host capture.
fn parse_web_app_host(startup_class: &str) -> Option<String> {
    let lower = startup_class.to_lowercase();
    let rest = lower
        .strip_prefix("chrome-")
        .or_else(|| lower.strip_prefix("brave-"))
        .or_else(|| lower.strip_prefix("msedge-"))?;
    let mid = if let Some(m) = rest.strip_suffix("-default") {
        m
    } else if let Some((m, digits)) = rest.rsplit_once("-profile_") {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        m
    } else {
        return None;
    };
    let first_len = mid.chars().next()?.len_utf8();
    let pos = mid[first_len..].find("__")?;
    Some(mid[..first_len + pos].to_string())
}

/// Matches `^/run/user/\d+/([^/]+)/org\.chromium\.Chromium\.scoped_dir\.` after
/// stripping `file://`.
fn tmp_tag(app_icon: &str) -> Option<&str> {
    let p = app_icon.strip_prefix("file://").unwrap_or(app_icon);
    let rest = p.strip_prefix("/run/user/")?;
    let (uid, rest) = rest.split_once('/')?;
    if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (tag, rest) = rest.split_once('/')?;
    if tag.is_empty() || !rest.starts_with("org.chromium.Chromium.scoped_dir.") {
        return None;
    }
    Some(tag)
}

/// Hand-parsed equivalent of QML's `originLine`:
/// `/^\s*([a-z0-9-]+(?:\.[a-z0-9-]+)+)(?::\d+)?\s*(?:\n\s*\n|$)/i`.
/// Returns `(lowercased_host, end_byte_offset)`.
fn match_origin_line(s: &str) -> Option<(String, usize)> {
    let trimmed_start = s.trim_start();
    let host_start = s.len() - trimmed_start.len();
    let host_len = trimmed_start
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'.')
        .count();
    let host_raw = &trimmed_start[..host_len];
    if !host_raw.contains('.') || host_raw.split('.').any(|seg| seg.is_empty()) {
        return None;
    }

    let mut pos = host_start + host_len;
    let after_host = &s[pos..];
    if let Some(after_colon) = after_host.strip_prefix(':') {
        let digits = after_colon.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        pos += 1 + digits;
    }

    let tail = &s[pos..];
    let ws_len = tail.len() - tail.trim_start().len();
    let ws = &tail[..ws_len];
    let end = if ws_len == tail.len() {
        s.len()
    } else {
        let nl_count = ws.bytes().filter(|&b| b == b'\n').count();
        if nl_count < 2 {
            return None;
        }
        let last_nl = ws.rfind('\n')?;
        pos + last_nl + 1
    };

    Some((host_raw.to_ascii_lowercase(), end))
}

/// Replaces `/<br\s*\/?>/gi` with `\n`.
fn replace_br_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(rel) = s[i..].find('<') {
        let open = i + rel;
        out.push_str(&s[i..open]);
        let after = &s[open + 1..];
        if let Some(rest) = after.get(..2).filter(|p| p.eq_ignore_ascii_case("br")).map(|_| &after[2..]) {
            let trimmed = rest.trim_start();
            let ws_len = rest.len() - trimmed.len();
            if let Some(after_slash) = trimmed.strip_prefix('/') {
                if after_slash.starts_with('>') {
                    out.push('\n');
                    i = open + 1 + 2 + ws_len + 2;
                    continue;
                }
            } else if trimmed.starts_with('>') {
                out.push('\n');
                i = open + 1 + 2 + ws_len + 1;
                continue;
            }
        }
        out.push('<');
        i = open + 1;
    }
    out.push_str(&s[i..]);
    out
}

/// Replaces `/<[^>]+>/g` with `""`.
fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find('>') {
            if close == 0 {
                // `<>` does not match `<[^>]+>`.
                out.push_str("<>");
            }
            rest = &after[close + 1..];
        } else {
            out.push_str(&rest[open..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn application_dirs() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut dirs = Vec::new();
    let mut push = |p: PathBuf| {
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    };

    if let Ok(xdg_home) = std::env::var("XDG_DATA_HOME")
        && !xdg_home.is_empty()
    {
        push(PathBuf::from(xdg_home).join("applications"));
    } else if !home.is_empty() {
        push(PathBuf::from(&home).join(".local/share/applications"));
    }

    let xdg_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for d in xdg_dirs.split(':').filter(|d| !d.is_empty()) {
        push(PathBuf::from(d).join("applications"));
    }

    push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    if !home.is_empty() {
        push(PathBuf::from(&home).join(".local/share/flatpak/exports/share/applications"));
    }
    dirs
}

fn scan_dir(root: &Path, dir: &Path, depth: usize, seen: &mut HashSet<String>, out: &mut Vec<Entry>) {
    if depth > 8 {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    items.sort();
    for path in items {
        if path.is_dir() {
            scan_dir(root, &path, depth + 1, seen, out);
            continue;
        }
        if path.extension().is_none_or(|x| x != "desktop") {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let Some(rel_str) = rel.to_str() else {
            continue;
        };
        let Some(stem) = rel_str.strip_suffix(".desktop") else {
            continue;
        };
        let id = stem.replace('/', "-");
        if seen.contains(&id) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Higher-priority entries (even Hidden=true ones) mask lower-priority ones.
        seen.insert(id.clone());
        if let Some(entry) = parse_desktop(id, &text) {
            out.push(entry);
        }
    }
}

fn parse_desktop(id: String, text: &str) -> Option<Entry> {
    let mut in_main = false;
    let mut entry_type = "";
    let mut name = String::new();
    let mut icon = String::new();
    let mut startup_class = String::new();
    let mut exec = String::new();
    let mut no_display = false;
    let mut hidden = false;

    for raw in text.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "Type" => entry_type = v,
            "Name" => name = v.to_string(),
            "Icon" => icon = v.to_string(),
            "StartupWMClass" => startup_class = v.to_string(),
            "Exec" => exec = v.to_string(),
            "NoDisplay" => no_display = v.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = v.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if hidden || entry_type != "Application" {
        return None;
    }

    Some(Entry { id, name, icon, startup_class, exec, no_display })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::Hint;

    fn entry(id: &str, name: &str, icon: &str, wm: &str, exec: &str) -> Entry {
        Entry {
            id: id.into(),
            name: name.into(),
            icon: icon.into(),
            startup_class: wm.into(),
            exec: exec.into(),
            no_display: false,
        }
    }

    fn browser_notif(host_hint: Option<&str>, body: &str) -> Notification {
        let mut n = Notification {
            app_name: "Google Chrome".into(),
            desktop_entry: "google-chrome".into(),
            body: body.into(),
            ..Notification::default()
        };
        if let Some(h) = host_hint {
            n.hints.insert("x-kde-origin-name".into(), Hint::Str(h.into()));
        }
        n
    }

    #[test]
    fn chromium_web_app_by_origin_hint() {
        let idx = Index::from_entries(vec![
            entry("whatsapp", "WhatsApp", "whatsapp-macos", "chrome-web.whatsapp.com__-Default", "chrome --app=https://web.whatsapp.com"),
            entry("google-chrome", "Google Chrome", "google-chrome", "Google-chrome", "google-chrome"),
        ]);
        let n = browser_notif(Some("https://web.whatsapp.com/chat"), "hello");
        let inf = idx.info(&n);
        assert_eq!(inf.key, "web:web.whatsapp.com");
        assert_eq!(inf.name, "WhatsApp");
        assert_eq!(inf.icon, "whatsapp-macos");
        assert_eq!(inf.host, "web.whatsapp.com");
        assert_eq!(inf.entry.as_deref().map(|e| e.id.as_str()), Some("whatsapp"));
    }

    #[test]
    fn web_app_www_fallback_and_nodisplay_skipped() {
        let mut hidden = entry("hidden-yt", "Hidden YT", "hidden", "chrome-youtube.com__-Default", "");
        hidden.no_display = true;
        let idx = Index::from_entries(vec![
            hidden,
            entry("yt", "YouTube", "youtube", "brave-youtube.com__-Profile_1", ""),
            entry("yt2", "YouTube 2", "youtube2", "msedge-youtube.com__-Default", ""),
        ]);
        let n = browser_notif(Some("www.youtube.com"), "new video");
        let inf = idx.info(&n);
        assert_eq!(inf.key, "web:www.youtube.com");
        assert_eq!(inf.name, "YouTube");
        assert_eq!(inf.icon, "youtube");
        assert_eq!(inf.entry.as_deref().map(|e| e.id.as_str()), Some("yt"));
    }

    #[test]
    fn body_origin_fallback_and_plain_body_stripping() {
        let idx = Index::from_entries(vec![
            entry("whatsapp", "WhatsApp", "whatsapp-macos", "chrome-web.whatsapp.com__-Default", ""),
        ]);
        let n = browser_notif(None, "web.whatsapp.com\n\nHi there!");
        let inf = idx.info(&n);
        assert_eq!(inf.key, "web:web.whatsapp.com");
        assert_eq!(inf.host, "web.whatsapp.com");
        assert_eq!(plain_body(&n), "Hi there!");

        // Bare host with no body text at all (title-only notification).
        let bare = browser_notif(None, "  web.whatsapp.com:443  ");
        assert_eq!(origin_host(&bare), "web.whatsapp.com");
        assert_eq!(plain_body(&bare), "");

        // With x-kde-origin-name hint, a host-shaped first line is NOT stripped.
        let with_hint = browser_notif(Some("web.whatsapp.com"), "example.org\n\nKeep me");
        assert_eq!(plain_body(&with_hint), "example.org\nKeep me");

        // Non-browser notifications never strip a host-shaped first line.
        let non_browser = Notification {
            app_name: "Terminal".into(),
            body: "example.org\n\nStill here".into(),
            ..Notification::default()
        };
        assert_eq!(plain_body(&non_browser), "example.org\nStill here");
    }

    #[test]
    fn pwa_matched_by_name_shortest_wins() {
        let mut hidden = entry("teams-hidden", "Teams", "hidden", "", "brave --app-id=000");
        hidden.no_display = true;
        let idx = Index::from_entries(vec![
            hidden,
            entry("teams-long", "Microsoft Teams Work", "teams-work", "", "brave --app-id=111"),
            entry("teams-short", "Microsoft Teams", "teams", "", "brave --app-id=222"),
            entry("not-pwa", "Teams", "nope", "", "teams-for-linux"),
        ]);
        let n = browser_notif(Some("teams.cloud.microsoft"), "Ping");
        let inf = idx.info(&n);
        assert_eq!(inf.key, "web:teams.cloud.microsoft");
        assert_eq!(inf.name, "Microsoft Teams");
        assert_eq!(inf.icon, "teams");
        assert_eq!(inf.entry.as_deref().map(|e| e.id.as_str()), Some("teams-short"));
    }

    #[test]
    fn tmpdir_tag_overrides_host_mapping() {
        let idx = Index::from_entries(vec![
            entry("whatsapp", "WhatsApp", "whatsapp-macos", "chrome-web.whatsapp.com__-Default", ""),
            entry("whatsapp-business", "WhatsApp Business", "whatsapp-business", "brave-web.whatsapp.com__-Business", ""),
        ]);
        let mut n = browser_notif(Some("web.whatsapp.com"), "Client message");
        n.app_icon = "file:///run/user/1000/whatsapp-business/org.chromium.Chromium.scoped_dir.AbC123/logo.png".into();
        let inf = idx.info(&n);
        assert_eq!(inf.key, "whatsapp-business");
        assert_eq!(inf.name, "WhatsApp Business");
        assert_eq!(inf.icon, "whatsapp-business");
        assert_eq!(inf.host, "web.whatsapp.com");
        assert_eq!(inf.entry.as_deref().map(|e| e.id.as_str()), Some("whatsapp-business"));
    }

    #[test]
    fn browser_site_without_web_app_uses_browser_icon() {
        let idx = Index::from_entries(vec![
            entry("brave-browser", "Brave", "brave-desktop", "brave-browser", "brave"),
        ]);
        let mut n = Notification {
            app_name: "Brave".into(),
            desktop_entry: "brave-browser.desktop".into(),
            ..Notification::default()
        };
        n.hints.insert("x-kde-origin-name".into(), Hint::Str("news.ycombinator.com".into()));
        let inf = idx.info(&n);
        assert_eq!(inf.key, "web:news.ycombinator.com");
        assert_eq!(inf.name, "news.ycombinator.com");
        assert_eq!(inf.icon, "brave-desktop");
        assert!(inf.entry.is_none());
    }

    #[test]
    fn desktop_entry_hint_and_heuristic_by_app_name() {
        let idx = Index::from_entries(vec![
            entry("org.gnome.Nautilus", "Files", "org.gnome.Nautilus", "org.gnome.Nautilus", "nautilus"),
            entry("visual-studio-code", "VS Code", "vscode", "Code", "code"),
            entry("com.mitchellh.ghostty", "Ghostty", "ghostty", "GhosttyWM", "ghostty"),
        ]);

        // desktop-entry hint (with .desktop suffix, mixed case)
        let n1 = Notification {
            app_name: "Something Else".into(),
            desktop_entry: "ORG.GNOME.NAUTILUS.desktop".into(),
            ..Notification::default()
        };
        let inf1 = idx.info(&n1);
        assert_eq!(inf1.key, "org.gnome.nautilus");
        assert_eq!(inf1.name, "Files");
        assert_eq!(inf1.icon, "org.gnome.Nautilus");

        // heuristic by app_name with whitespace → dashes
        let n2 = Notification { app_name: "Visual Studio Code".into(), ..Notification::default() };
        let inf2 = idx.info(&n2);
        assert_eq!(inf2.key, "visual-studio-code");
        assert_eq!(inf2.name, "VS Code");

        // heuristic by StartupWMClass
        let n3 = Notification { app_name: "ghosttywm".into(), ..Notification::default() };
        let inf3 = idx.info(&n3);
        assert_eq!(inf3.key, "com.mitchellh.ghostty");
        assert_eq!(inf3.name, "Ghostty");
    }

    #[test]
    fn unknown_app_and_icon_fallbacks() {
        let idx = Index::default();

        // /tmp/ icon skipped, falls back to Image::Icon
        let n1 = Notification {
            app_name: "NotifySend".into(),
            app_icon: "file:///tmp/ephemeral.png".into(),
            image: Image::Icon("dialog-information".into()),
            ..Notification::default()
        };
        let inf1 = idx.info(&n1);
        assert_eq!(inf1.key, "notifysend");
        assert_eq!(inf1.name, "NotifySend");
        assert_eq!(inf1.icon, "dialog-information");
        assert!(inf1.entry.is_none());

        // Completely empty notification
        let inf2 = idx.info(&Notification::default());
        assert_eq!(inf2.key, "unknown");
        assert_eq!(inf2.name, "Notification");
        assert_eq!(inf2.icon, "unknown");
    }

    #[test]
    fn screenshot_and_color_picker_special_cases() {
        // Even if entries with those names exist, the fixed identities win.
        let idx = Index::from_entries(vec![
            entry("screenshot", "Other Shot", "wrong-icon", "", ""),
            entry("color-picker", "Other Picker", "wrong-icon", "", ""),
        ]);

        for (kind, expected_icon) in [
            ("image", "camera-photo-symbolic"),
            ("text", "edit-copy-symbolic"),
            ("error", "dialog-error-symbolic"),
        ] {
            let mut n = Notification { app_name: "Screenshot".into(), ..Notification::default() };
            n.hints.insert("x-lume-shot".into(), Hint::Str(kind.into()));
            let inf = idx.info(&n);
            assert_eq!(inf.key, "screenshot");
            assert_eq!(inf.name, "Screenshot");
            assert_eq!(inf.icon, expected_icon);
            assert!(inf.entry.is_none());
        }

        let mut c = Notification { app_name: "Color Picker".into(), ..Notification::default() };
        c.hints.insert("x-lume-color".into(), Hint::Str("#ff00aa".into()));
        let inf = idx.info(&c);
        assert_eq!(inf.key, "color-picker");
        assert_eq!(inf.name, "Color Picker");
        assert_eq!(inf.icon, "color-select-symbolic");
        assert!(inf.entry.is_none());
    }

    #[test]
    fn plain_body_tags_entities_and_title() {
        let n = Notification {
            summary: "  Line one \n  Line two\n\nLine three  ".into(),
            body: "<b>Hello</b>&nbsp;world!<br>Second<BR />line<br/>&lt;tag&gt; &quot;a&quot; &#39;b&#39; &apos;c&apos; &amp;lt;stay&amp;gt;\n\n\nEnd  ".into(),
            app: AppInfo { name: "Fallback App".into(), ..AppInfo::default() },
            ..Notification::default()
        };
        assert_eq!(
            plain_body(&n),
            "Hello world!\nSecond\nline\n<tag> \"a\" 'b' 'c' &lt;stay&gt;\nEnd"
        );
        assert_eq!(title(&n), "Line one Line two Line three");

        let empty_summary = Notification {
            summary: "  \n  ".into(),
            app: AppInfo { name: "Fallback App".into(), ..AppInfo::default() },
            ..Notification::default()
        };
        assert_eq!(title(&empty_summary), "Fallback App");
    }

    #[test]
    fn parse_desktop_respects_group_type_and_hidden() {
        let txt = "\
[Desktop Entry]
Type=Application
Name=My App
Name[pt_BR]=Meu App
Icon=my-app
StartupWMClass=MyAppWM
Exec=my-app %U
NoDisplay=false

[Desktop Action new-window]
Name=New Window
Exec=my-app --new-window
";
        let e = parse_desktop("my-app".into(), txt).expect("parsed");
        assert_eq!(e.name, "My App");
        assert_eq!(e.icon, "my-app");
        assert_eq!(e.startup_class, "MyAppWM");
        assert_eq!(e.exec, "my-app %U");
        assert!(!e.no_display);

        let hidden = "[Desktop Entry]\nType=Application\nName=X\nHidden=true\n";
        assert!(parse_desktop("x".into(), hidden).is_none());

        let link = "[Desktop Entry]\nType=Link\nName=X\n";
        assert!(parse_desktop("x".into(), link).is_none());
    }
}
