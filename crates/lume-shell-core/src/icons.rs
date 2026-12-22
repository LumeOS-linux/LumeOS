//! App icons: a window's class to an icon file, the way the QML bar finds
//! them (Workspaces.qml `iconCandidates`): the shell's overrides, Chromium
//! PWAs' own PNGs, then the desktop entries, then the class as an icon name.
//! Names are looked up in the shell's icon theme (`QS_ICON_THEME`) and the
//! themes it inherits, down to hicolor and pixmaps.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

fn home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// Classes whose own icon is wrong or missing: class (lowercase) to a theme
/// icon name. The same table as the QML bar's `classIconOverrides`.
const OVERRIDES: &[(&str, &str)] = &[
    ("discord", "discord"),
    ("vesktop", "discord"),
    ("webcord", "discord"),
    ("legcord", "discord"),
    ("armcord", "discord"),
    ("dev.vencord.vesktop", "discord"),
    ("com.discordapp.discord", "discord"),
    ("chrome-mfhpbolkhgobaabcbabdlnhidbjpoogc-default", "discord"),
    ("chrome-hnpfjngllnobngcgfapefoaidbinmjnm-default", "whatsapp-macos"),
    ("brave-hnpfjngllnobngcgfapefoaidbinmjnm-default", "whatsapp-macos"),
    ("chrome-web.whatsapp.com__-default", "whatsapp-macos"),
    ("brave-web.whatsapp.com__-default", "whatsapp-macos"),
    ("brave-web.whatsapp.com__-business", "whatsapp-business"),
    ("chrome-web.whatsapp.com__-business", "whatsapp-business"),
    ("com.rtosta.zapzap", "whatsapp-macos"),
    ("zapzap", "whatsapp-macos"),
    ("chrome-ompifgpmddkgmclendfeacglnodjjndh-default", "teams"),
    ("brave-ompifgpmddkgmclendfeacglnodjjndh-default", "teams"),
    ("chrome-teams.microsoft.com__v2_-default", "teams"),
    ("chrome-teams.cloud.microsoft__-default", "teams"),
    ("chrome-open.spotify.com__-default", "spotify"),
    ("chrome-music.youtube.com__-default", "youtube-music-desktop-app"),
    ("chrome-eoficlgicibekocmfdomjbfnjmehnhcd-default", "ms-outlook"),
    ("brave-eoficlgicibekocmfdomjbfnjmehnhcd-default", "ms-outlook"),
    ("chrome-outlook.office.com__mail_-default", "ms-outlook"),
    ("brave-outlook.cloud.microsoft__mail_-default", "outlook-macos"),
    ("chrome-outlook.cloud.microsoft__mail_-default", "outlook-macos"),
    ("prospect-mail", "outlook-macos"),
    ("mailspring", "mail-macos"),
    ("chrome-gebejlfcapfmdmpganmfklamphjmlkgi-default", "tailscale"),
    ("brave-ohlipdgeofmpeofcnoipdclefkfjhlcm-default", "ms-excel"),
    ("chrome-excel.cloud.microsoft__-default", "ms-excel"),
    ("chrome-word.cloud.microsoft__-default", "ms-word"),
    ("chrome-powerpoint.cloud.microsoft__-default", "ms-powerpoint"),
    ("chrome-drive.google.com__-default", "google-drive"),
    ("chrome-gemini.google.com__-default", "bard"),
    ("chrome-www.crunchyroll.com__-default", "crunchyroll"),
    ("chrome-www.netflix.com__-default", "netflix"),
    ("chrome-www.primevideo.com__-default", "primevideo"),
    ("chrome-www.disneyplus.com__-default", "disneyplus"),
    ("chrome-ntfy.sh__app-default", "ntfy"),
    ("chrome-vault.bitwarden.com__-default", "bitwarden"),
    ("code", "vscode"),
    ("electron", "electron"),
    ("com.anthropic.claude", "claude-desktop"),
    ("claude", "claude-desktop"),
    ("com-projectlibre1-main-main", "projectlibre"),
    ("onlyoffice", "onlyoffice-desktopeditors"),
    ("figcraft", "ai.storyteller.figcraft"),
    ("org.quickshell", "lume-settings"),
];

/// `for_class`'s answers, by class.
static CACHE: OnceLock<Mutex<HashMap<String, Option<PathBuf>>>> = OnceLock::new();

/// The icon file for a window class (cached; `None` when nothing fits).
pub fn for_class(class: &str) -> Option<PathBuf> {
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(class) {
        return hit.clone();
    }
    let found = resolve(class);
    if let Ok(mut c) = cache.lock() {
        c.insert(class.to_string(), found.clone());
    }
    found
}

/// Forgets the classes `for_class` found nothing for, to look for them
/// again (an app installed since).
pub fn forget_misses() {
    if let Some(Ok(mut c)) = CACHE.get().map(|c| c.lock()) {
        c.retain(|_, hit| hit.is_some());
    }
}

fn resolve(class: &str) -> Option<PathBuf> {
    let lower = class.to_lowercase();
    if let Some((_, name)) = OVERRIDES.iter().find(|(c, _)| *c == lower)
        && let Some(p) = lookup(name)
    {
        return Some(p);
    }
    if let Some(p) = pwa(&lower) {
        return Some(p);
    }
    if let Some(p) = lookup(class) {
        return Some(p);
    }
    if let Some(Entry { icon, .. }) = entries().get(&lower) {
        if icon.starts_with('/') {
            return Some(PathBuf::from(icon));
        }
        if let Some(p) = lookup(icon) {
            return Some(p);
        }
    }
    lookup(&lower).or_else(|| lookup("application-x-executable"))
}

/// Chromium PWAs (`chrome-<id>-default`): their PNGs in the user's hicolor.
fn pwa(lower: &str) -> Option<PathBuf> {
    let mut parts = lower.splitn(3, '-');
    let browser = parts.next()?;
    let id = parts.next()?;
    let profile = parts.next()?;
    if !matches!(browser, "brave" | "chrome")
        || !id.chars().all(|c| c.is_ascii_alphanumeric())
        || !(profile == "default" || profile.starts_with("profile_"))
    {
        return None;
    }
    let mut p = profile.to_string();
    p[..1].make_ascii_uppercase();
    let name = format!("{browser}-{id}-{p}");
    ["256x256", "512x512", "128x128", "48x48", "32x32"]
        .iter()
        .map(|s| PathBuf::from(format!("{}/.local/share/icons/hicolor/{s}/apps/{name}.png", home())))
        .find(|p| p.exists())
}

/// The name an app gives itself in its desktop entry, by class or app id.
pub fn app_name(class: &str) -> Option<&'static str> {
    entries().get(&class.to_lowercase()).map(|e| e.name.as_str()).filter(|n| !n.is_empty())
}

/// Whether one of `programs` (names of executables, one maybe cut at 15
/// characters by the kernel) is what the app `class` runs: by its desktop
/// entry, or by the last part of its id.
pub fn is_program_of(class: &str, programs: &[&str]) -> bool {
    let class = class.to_lowercase();
    let last = class.rsplit('.').next().unwrap_or(&class);
    let entry = entries().get(&class);
    let runs = [Some(class.as_str()), Some(last), entry.and_then(|e| e.exec.as_deref()), entry.and_then(|e| e.wm.as_deref())];
    let same = |name: &str, program: &str| {
        !program.is_empty() && (name == program || (program.len() == 15 && name.starts_with(program)))
    };
    programs.iter().map(|p| p.to_lowercase()).any(|p| runs.iter().flatten().any(|name| same(name, &p)))
}

/// The program of an `Exec=` line, lowercase: past `env`, its variables and
/// the path.
fn program(exec: &str) -> Option<String> {
    let mut words = exec.split_ascii_whitespace().map(|w| w.trim_matches('"'));
    let word = words.find(|w| !w.contains('=') && w.rsplit('/').next() != Some("env"))?;
    Some(word.rsplit('/').next()?.to_lowercase()).filter(|w| !w.is_empty())
}

#[derive(Debug, Clone)]
struct Entry {
    icon: String,
    name: String,
    exec: Option<String>,
    wm: Option<String>,
}

/// Desktop entries: StartupWMClass, the file id and its last dotted part
/// (all lowercase) to the entry's Icon and Name.
fn entries() -> &'static HashMap<String, Entry> {
    static ENTRIES: OnceLock<HashMap<String, Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        let mut out = HashMap::new();
        let mut dirs = vec![format!("{}/.local/share/applications", home())];
        let data = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        dirs.extend(data.split(':').filter(|d| !d.is_empty()).map(|d| format!("{d}/applications")));
        dirs.push("/var/lib/flatpak/exports/share/applications".into());
        dirs.push(format!("{}/.local/share/flatpak/exports/share/applications", home()));
        // Earlier directories win: insert in reverse.
        for dir in dirs.iter().rev() {
            let Ok(read) = std::fs::read_dir(dir) else { continue };
            for e in read.flatten() {
                let path = e.path();
                if path.extension().is_none_or(|x| x != "desktop") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else { continue };
                let (mut icon, mut wm, mut name, mut exec) = (None, None, String::new(), None);
                let mut in_main = false;
                for line in text.lines() {
                    let line = line.trim();
                    if line.starts_with('[') {
                        in_main = line == "[Desktop Entry]";
                        continue;
                    }
                    if !in_main {
                        continue;
                    }
                    if let Some(v) = line.strip_prefix("Icon=") {
                        icon = Some(v.trim().to_string());
                    } else if let Some(v) = line.strip_prefix("StartupWMClass=") {
                        wm = Some(v.trim().to_lowercase());
                    } else if let Some(v) = line.strip_prefix("Name=") {
                        name = v.trim().to_string();
                    } else if let Some(v) = line.strip_prefix("Exec=") {
                        exec = program(v);
                    }
                }
                let Some(icon) = icon.filter(|i| !i.is_empty()) else { continue };
                let entry = Entry { icon, name, exec, wm: wm.clone() };
                let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
                let last = stem.rsplit('.').next().unwrap_or(&stem).to_string();
                out.insert(last, entry.clone());
                out.insert(stem, entry.clone());
                if let Some(wm) = wm {
                    out.insert(wm, entry);
                }
            }
        }
        out
    })
}

/// A theme's directories, largest first (scalable counts as largest).
struct Theme {
    root: Vec<PathBuf>,
    dirs: Vec<String>,
    inherits: Vec<String>,
}

fn icon_roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from(format!("{}/.local/share/icons", home())), PathBuf::from(format!("{}/.icons", home()))];
    let data = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    roots.extend(data.split(':').filter(|d| !d.is_empty()).map(|d| PathBuf::from(format!("{d}/icons"))));
    roots
}

fn load_theme(name: &str) -> Option<Theme> {
    let root: Vec<PathBuf> = icon_roots().into_iter().map(|r| r.join(name)).filter(|p| p.is_dir()).collect();
    let index = root.iter().find_map(|r| std::fs::read_to_string(r.join("index.theme")).ok())?;
    let mut dirs: Vec<(i32, String)> = Vec::new();
    let mut inherits = Vec::new();
    let mut section = String::new();
    let mut sizes: HashMap<String, i32> = HashMap::new();
    let mut listed: Vec<String> = Vec::new();
    for line in index.lines() {
        let line = line.trim();
        if let Some(s) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = s.to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match (section.as_str(), k.trim()) {
            ("Icon Theme", "Directories") | ("Icon Theme", "ScaledDirectories") => {
                listed.extend(v.split(',').map(|d| d.trim().to_string()).filter(|d| !d.is_empty()))
            }
            ("Icon Theme", "Inherits") => inherits = v.split(',').map(|d| d.trim().to_string()).collect(),
            (dir, "Size") => {
                if let Ok(n) = v.trim().parse() {
                    sizes.entry(dir.to_string()).or_insert(n);
                }
            }
            (dir, "Type") if v.trim() == "Scalable" => {
                sizes.insert(dir.to_string(), 4096);
            }
            _ => {}
        }
    }
    for d in listed {
        let size = sizes.get(&d).copied().unwrap_or(0);
        // Bars want ~21-48 px: scalable first, then the closest above 48.
        let rank = if size >= 4096 { 0 } else if size >= 48 { 1000 + (size - 48) } else { 5000 - size };
        dirs.push((rank, d));
    }
    dirs.sort();
    dirs.dedup_by(|a, b| a.1 == b.1);
    Some(Theme { root, dirs: dirs.into_iter().map(|(_, d)| d).collect(), inherits })
}

fn theme_chain() -> &'static Vec<Theme> {
    static CHAIN: OnceLock<Vec<Theme>> = OnceLock::new();
    CHAIN.get_or_init(|| {
        let first = std::env::var("QS_ICON_THEME").ok().filter(|t| !t.is_empty()).unwrap_or_else(|| "lume-tahoe-dark".into());
        let mut names = vec![first];
        let mut out: Vec<Theme> = Vec::new();
        let mut seen = Vec::new();
        while let Some(name) = (!names.is_empty()).then(|| names.remove(0)) {
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            if let Some(t) = load_theme(&name) {
                names.extend(t.inherits.iter().cloned());
                out.push(t);
            }
        }
        if !seen.iter().any(|n| n == "hicolor")
            && let Some(t) = load_theme("hicolor")
        {
            out.push(t);
        }
        out
    })
}

/// A themed icon name to its file.
pub fn lookup(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') {
        return (name.starts_with('/') && Path::new(name).exists()).then(|| PathBuf::from(name));
    }
    for theme in theme_chain() {
        for dir in &theme.dirs {
            for root in &theme.root {
                for ext in ["svg", "png"] {
                    let p = root.join(dir).join(format!("{name}.{ext}"));
                    if p.exists() {
                        return Some(p);
                    }
                }
            }
        }
    }
    ["svg", "png", "xpm"]
        .iter()
        .map(|ext| PathBuf::from(format!("/usr/share/pixmaps/{name}.{ext}")))
        .find(|p| p.exists() && p.extension().is_some_and(|e| e != "xpm"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_common_icons() {
        // Needs the machine's icon themes; prints rather than asserts.
        for c in ["firefox", "com.mitchellh.ghostty", "chrome-web.whatsapp.com__-Default", "org.gnome.Nautilus"] {
            println!("{c} -> {:?}", super::for_class(c));
        }
    }
}
