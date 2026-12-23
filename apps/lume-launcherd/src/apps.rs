//! Apps mode: the installed .desktop entries plus the shell's own synthetic
//! entries (Settings), filtered and ranked by match tier + frequency.
//!
//! The ranking is the launcher's `_appResults`, tier for tier:
//!   120 exact name · 100 name prefix · 85 a later word starts with it ·
//!   80 initials · 70 name substring · 50 generic name · 40 keywords ·
//!   20 comment · 10 fuzzy name (no frequency boost on that last one).

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use crate::usage::Usage;
use crate::util::{collate, fold, freq_boost, initials, subseq, word_starts};
use crate::windows::Program;

/// A surface of the shell with no .desktop (the Settings panel). The shell
/// registers its list; the default is the one it shipped with.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ShellEntry {
    pub name: String,
    #[serde(default)]
    pub sub: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub app_icon: String,
    #[serde(default)]
    pub section: String,
    #[serde(default)]
    pub keywords: Vec<String>,
}

fn default_shell_entries() -> Vec<ShellEntry> {
    let keywords = [
        "settings", "preferences", "config", "control panel", "system", "shell", "lume",
        "appearance", "theme", "accent", "wallpaper", "window decorations", "displays",
        "monitor", "sound", "volume", "keyboard", "mouse", "touchpad", "wifi", "wi-fi",
        "network", "bluetooth", "storage", "power", "battery", "date", "time", "shortcuts",
        "keybinds", "multitasking", "applications", "default apps", "notifications", "about",
    ];
    vec![ShellEntry {
        name: "Settings".into(),
        sub: "Shell and desktop settings".into(),
        icon: "settings".into(),
        app_icon: "lume-settings".into(),
        section: String::new(),
        keywords: keywords.iter().map(|s| s.to_string()).collect(),
    }]
}

/// Hidden .desktop ids: the same list the shell's Apps service hides.
const HIDDEN_IDS: &[&str] =
    &["avahi-discover", "bssh", "bvnc", "org.cachyos.KernelManager", "org.cachyos.scx-manager"];

struct Cand {
    ukey: String,
    id: String,
    name: String,
    generic: String,
    comment: String,
    icon: String,
    categories: Vec<String>,
    wm_class: String,
    desktop_file: String,
    name_f: String,
    generic_f: String,
    comment_f: String,
    kw_f: String,
    shell: Option<ShellEntry>,
}

impl Cand {
    /// The name the row's icon is looked up by.
    fn icon_name(&self) -> &str {
        match &self.shell {
            Some(e) => &e.app_icon,
            None => &self.icon,
        }
    }

    /// `icon_files`: icon name -> PNG file (see icons.rs). It is not part of
    /// the key: the shell keeps its own name -> file table and re-resolves the
    /// rows when that changes.
    fn row(&self, icon_files: &HashMap<String, String>) -> Value {
        let mut v = if let Some(e) = &self.shell {
            json!({
                "kind": "shell",
                "key": format!("shell:{}|{}|{}|{}", e.name, e.sub, e.icon, e.app_icon),
                "name": e.name, "sub": e.sub, "icon": e.icon, "iconName": e.app_icon,
                "iconUrls": [], "section": e.section,
            })
        } else {
            let sub = if self.generic.is_empty() { &self.comment } else { &self.generic };
            json!({
                "kind": "app",
                // Everything the row paints is in the key (the icon name too: the
                // row resolves it lazily, and a reused delegate would keep the old one).
                "key": format!("app:{}|{}|{}|{}", self.id, self.name, sub, self.icon),
                "name": self.name,
                "sub": sub,
                "iconName": self.icon,
                "id": self.id,
                "categories": self.categories,
                "wmClass": self.wm_class,
                "desktopFile": self.desktop_file,
            })
        };
        if let Some(f) = icon_files.get(self.icon_name()) {
            v["iconFile"] = json!(f);
        }
        v
    }
}

pub struct Apps {
    cands: Vec<Cand>,
    shell_entries: Vec<ShellEntry>,
    stamp: Vec<(PathBuf, Option<SystemTime>)>,
    checked: Instant,
    /// Counts the scans: an icon pass made for an older one is out of date.
    generation: u64,
    icon_files: HashMap<String, String>,
}

/// `applications` directories in precedence order (the first id found wins).
fn app_dirs() -> Vec<PathBuf> {
    let home = crate::util::home();
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{home}/.local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut out = vec![PathBuf::from(data_home).join("applications")];
    let mut seen: HashSet<PathBuf> = out.iter().cloned().collect();
    for d in data_dirs.split(':').filter(|d| !d.is_empty()) {
        let p = PathBuf::from(d).join("applications");
        if seen.insert(p.clone()) {
            out.push(p);
        }
    }
    out
}

/// Locale suffixes to try for a localized key, most specific first
/// ("pt_BR@x" -> pt_BR@x, pt_BR, pt@x, pt).
fn locale_candidates() -> Vec<String> {
    let raw = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    let (base, modifier) = match raw.split_once('@') {
        Some((b, m)) => (b, Some(m)),
        None => (raw.as_str(), None),
    };
    let base = base.split('.').next().unwrap_or("");
    if base.is_empty() || base == "C" || base == "POSIX" {
        return Vec::new();
    }
    let lang = base.split('_').next().unwrap_or(base);
    let mut out = Vec::new();
    if base != lang {
        if let Some(m) = modifier {
            out.push(format!("{base}@{m}"));
        }
        out.push(base.to_string());
    }
    if let Some(m) = modifier {
        out.push(format!("{lang}@{m}"));
    }
    out.push(lang.to_string());
    out
}

/// Values are kept as written (escapes such as "\\n" included): that is what
/// the shell's own reader does, and the row key is a fingerprint of them.
fn unescape(v: &str) -> String {
    v.to_string()
}

fn current_desktops() -> Vec<String> {
    let mut out: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    if out.is_empty() && std::env::var_os("LUME_COMP_SOCK").is_some() {
        out.push("LumeOS".to_string());
    }
    out
}

/// Freedesktop Desktop Entry Spec `OnlyShowIn` / `NotShowIn` filter.
fn visible_in_desktops(only_show_in: &str, not_show_in: &str, desktops: &[String]) -> bool {
    let matches_any = |list: &str| {
        list.split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .any(|entry| desktops.iter().any(|d| d.eq_ignore_ascii_case(entry)))
    };
    let has_only = only_show_in.split(';').any(|s| !s.trim().is_empty());
    if has_only && !matches_any(only_show_in) {
        return false;
    }
    if matches_any(not_show_in) {
        return false;
    }
    true
}

/// The `[Desktop Entry]` group of one file, or None when it is not an app to list.
fn parse_entry(path: &Path, id: &str, locales: &[String]) -> Option<Cand> {
    let desktops = current_desktops();
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_group = false;
    let mut plain: std::collections::HashMap<&str, &str> = Default::default();
    // key -> (rank in `locales`, value): the most specific translation wins
    let mut local: std::collections::HashMap<&str, (usize, &str)> = Default::default();
    for line in text.lines() {
        let line = line.trim_end();
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            continue;
        }
        if !in_group || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim_start());
        if let Some((base, loc)) = k.strip_suffix(']').and_then(|k| k.split_once('[')) {
            if let Some(rank) = locales.iter().position(|l| l == loc) {
                if local.get(base).map_or(true, |(r, _)| rank < *r) {
                    local.insert(base, (rank, v));
                }
            }
        } else {
            plain.entry(k).or_insert(v);
        }
    }
    let get = |k: &str| plain.get(k).copied().unwrap_or("");
    let loc = |k: &str| unescape(local.get(k).map(|(_, v)| *v).unwrap_or_else(|| get(k)));
    if get("Type") != "Application"
        || get("Hidden") == "true"
        || get("NoDisplay") == "true"
        || !visible_in_desktops(get("OnlyShowIn"), get("NotShowIn"), &desktops)
    {
        return None;
    }
    let name = loc("Name");
    if name.is_empty() {
        return None;
    }
    let kw = loc("Keywords").split(';').filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    let generic = loc("GenericName");
    let comment = loc("Comment");
    let categories: Vec<String> = get("Categories")
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let wm_class = unescape(get("StartupWMClass"));
    let desktop_file = path.to_string_lossy().into_owned();
    Some(Cand {
        ukey: id.to_string(),
        id: id.to_string(),
        name_f: fold(&name),
        generic_f: fold(&generic),
        comment_f: fold(&comment),
        kw_f: fold(&kw),
        name,
        generic,
        comment,
        icon: unescape(get("Icon")),
        categories,
        wm_class,
        desktop_file,
        shell: None,
    })
}

fn walk(dir: &Path, rel: &str, found: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if path.is_dir() {
            walk(&path, &format!("{rel}{name}-"), found);
        } else if let Some(stem) = name.strip_suffix(".desktop") {
            found.push((format!("{rel}{stem}"), path));
        }
    }
}

impl Apps {
    pub fn new() -> Self {
        let mut a = Apps {
            cands: Vec::new(),
            shell_entries: default_shell_entries(),
            stamp: Vec::new(),
            checked: Instant::now(),
            generation: 0,
            icon_files: HashMap::new(),
        };
        a.scan();
        a
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The icon names the rows carry, each once (absolute paths left out: the
    /// shell loads those files itself).
    pub fn icon_names(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.cands
            .iter()
            .map(Cand::icon_name)
            .filter(|n| !n.is_empty() && !n.contains('/') && seen.insert(n.to_string()))
            .map(String::from)
            .collect()
    }

    pub fn set_icon_files(&mut self, files: HashMap<String, String>) -> bool {
        if self.icon_files == files {
            return false;
        }
        self.icon_files = files;
        true
    }

    pub fn icon_file_count(&self) -> usize {
        self.icon_files.len()
    }

    pub fn set_shell_entries(&mut self, entries: Vec<ShellEntry>) {
        self.shell_entries = entries;
        self.scan();
    }

    fn stamps() -> Vec<(PathBuf, Option<SystemTime>)> {
        app_dirs()
            .into_iter()
            .map(|d| {
                let m = std::fs::metadata(&d).and_then(|m| m.modified()).ok();
                (d, m)
            })
            .collect()
    }

    /// Re-reads the entries when an `applications` directory changed (an app
    /// installed or removed). Checked at most every two seconds.
    pub fn refresh(&mut self) {
        if self.checked.elapsed().as_secs_f64() < 2.0 {
            return;
        }
        self.checked = Instant::now();
        if Self::stamps() != self.stamp {
            self.scan();
        }
    }

    fn scan(&mut self) {
        let locales = locale_candidates();
        let mut seen: HashSet<String> = HashSet::new();
        let mut cands = Vec::new();
        for dir in app_dirs() {
            let mut found = Vec::new();
            walk(&dir, "", &mut found);
            found.sort();
            for (id, path) in found {
                // The first directory that has an id owns it, also when its
                // entry is hidden: that is how a user hides a system app.
                if !seen.insert(id.clone()) {
                    continue;
                }
                if HIDDEN_IDS.contains(&id.as_str()) {
                    continue;
                }
                if let Some(c) = parse_entry(&path, &id, &locales) {
                    cands.push(c);
                }
            }
        }
        for sh in &self.shell_entries {
            let kw = sh.keywords.join(" ");
            cands.push(Cand {
                ukey: format!("shell:{}", sh.name),
                id: String::new(),
                name: sh.name.clone(),
                generic: String::new(),
                comment: sh.sub.clone(),
                icon: String::new(),
                categories: vec!["Settings".into()],
                wm_class: String::new(),
                desktop_file: String::new(),
                name_f: fold(&sh.name),
                generic_f: String::new(),
                comment_f: fold(&sh.sub),
                kw_f: fold(&kw),
                shell: Some(sh.clone()),
            });
        }
        self.cands = cands;
        self.stamp = Self::stamps();
        self.generation += 1;
    }

    pub fn count(&self) -> usize {
        self.cands.len()
    }

    /// The program whose windows are of `class`: the one whose entry says so,
    /// or that has it for an id.
    pub fn of_class(&self, class: &str) -> Option<Program> {
        if class.is_empty() {
            return None;
        }
        let says = |c: &&Cand| c.wm_class.eq_ignore_ascii_case(class);
        let is = |c: &&Cand| c.id.eq_ignore_ascii_case(class);
        let c = self.cands.iter().find(is).or_else(|| self.cands.iter().find(says))?;
        Some(Program { name: c.name.clone(), icon_file: self.icon_files.get(c.icon_name()).cloned() })
    }

    pub fn results(&self, query: &str, usage: &Usage) -> Vec<Value> {
        let q = fold(query.trim());
        let boost: Vec<f64> =
            self.cands.iter().map(|c| freq_boost(usage.weight("apps", &c.ukey))).collect();
        let by_name = |a: &usize, b: &usize| collate(&self.cands[*a].name, &self.cands[*b].name);

        if q.is_empty() {
            // The apps you use, strongest first, then the rest A-Z.
            let mut idx: Vec<usize> = (0..self.cands.len()).collect();
            idx.sort_by(|a, b| {
                boost[*b].partial_cmp(&boost[*a]).unwrap().then_with(|| by_name(a, b))
            });
            return idx.into_iter().map(|i| self.cands[i].row(&self.icon_files)).collect();
        }

        let qlen = q.chars().count();
        let mut scored: Vec<(usize, f64)> = Vec::new();
        for (i, c) in self.cands.iter().enumerate() {
            let name = c.name_f.as_str();
            let score = if name == q {
                120.0
            } else if name.starts_with(&q) {
                100.0
            } else if qlen >= 2 && word_starts(name, &q) {
                85.0
            } else if qlen >= 2 && initials(name).starts_with(&q) {
                80.0
            } else if name.contains(&q) {
                70.0
            } else if c.generic_f.contains(&q) {
                50.0
            } else if c.kw_f.contains(&q) {
                40.0
            } else if c.comment_f.contains(&q) {
                20.0
            } else if qlen >= 3 && subseq(&q, name) {
                10.0
            } else {
                continue;
            };
            // A fuzzy hit gets a hundredth of the boost: an app opened a lot
            // must not ride a loose match over real hits.
            let s = if score == 10.0 { 10.0 + boost[i] / 100.0 } else { score + boost[i] };
            scored.push((i, s));
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap().then_with(|| by_name(&a.0, &b.0)));
        scored.into_iter().map(|(i, _)| self.cands[i].row(&self.icon_files)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_s_class_is_a_program_s_id_or_what_its_entry_says() {
        let cand = |id: &str, name: &str, wm_class: &str| Cand {
            ukey: id.into(), id: id.into(), name: name.into(), generic: String::new(), comment: String::new(),
            icon: format!("{id}-icon"), categories: Vec::new(), wm_class: wm_class.into(), desktop_file: String::new(),
            name_f: String::new(), generic_f: String::new(), comment_f: String::new(), kw_f: String::new(), shell: None,
        };
        let apps = Apps {
            cands: vec![
                cand("a.web.app", "A web app", "firefox"),
                cand("firefox", "Firefox", "firefox"),
                cand("code-oss", "Code", "Code"),
            ],
            shell_entries: Vec::new(),
            stamp: Vec::new(),
            checked: Instant::now(),
            generation: 0,
            icon_files: HashMap::from([("firefox-icon".into(), "/f.png".into())]),
        };
        let of = |class: &str| apps.of_class(class).map(|p| (p.name, p.icon_file));
        assert_eq!(of("Firefox"), Some(("Firefox".into(), Some("/f.png".into()))));
        assert_eq!(of("code"), Some(("Code".into(), None)));
        // An entry that says none is not every window's without a class.
        assert_eq!(of(""), None);
        assert_eq!(of("another"), None);
    }

    #[test]
    fn visible_in_desktops_respects_not_show_in_and_only_show_in() {
        let lume = vec!["LumeOS".to_string()];
        let hypr = vec!["Hyprland".to_string()];

        assert!(!visible_in_desktops("", "LumeOS;", &lume));
        assert!(visible_in_desktops("", "LumeOS;", &hypr));
        assert!(visible_in_desktops("LumeOS;GNOME;", "", &lume));
        assert!(!visible_in_desktops("KDE;", "", &lume));
        assert!(visible_in_desktops("", "", &lume));
    }
}
