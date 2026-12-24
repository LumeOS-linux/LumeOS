// SPDX-License-Identifier: GPL-3.0-only
//! The installed apps, from their `.desktop` files, for the `app` choices.
//! A window's app id is its `.desktop` file's name, without `.desktop`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use lume_routines::routine::BROWSERS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub icon: String,
}

pub fn is_browser(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    BROWSERS.iter().any(|(b, _)| *b == id)
}

fn dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    let data = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(home).chain(data.split(':').map(PathBuf::from)).map(|d| d.join("applications")).collect()
}

/// Every app shown in a launcher, by name; the first folder wins (the user's over the system's).
pub fn installed() -> Vec<App> {
    let mut seen: BTreeMap<String, Option<App>> = BTreeMap::new();
    for dir in dirs() {
        let Ok(list) = std::fs::read_dir(&dir) else { continue };
        for f in list.flatten() {
            let path = f.path();
            let Some(id) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".desktop")) else { continue };
            if seen.contains_key(id) {
                continue;
            }
            let app = std::fs::read_to_string(&path).ok().and_then(|s| parse(id, &s));
            seen.insert(id.to_string(), app);
        }
    }
    let mut apps: Vec<App> = seen.into_values().flatten().collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

fn parse(id: &str, s: &str) -> Option<App> {
    let mut in_entry = false;
    let (mut name, mut icon, mut app) = (None, String::new(), false);
    for line in s.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Name" => name = Some(v.trim().to_string()),
            "Icon" => icon = v.trim().to_string(),
            "Type" => app = v.trim() == "Application",
            "NoDisplay" | "Hidden" if v.trim() == "true" => return None,
            _ => {}
        }
    }
    (app && name.is_some()).then(|| App { id: id.into(), name: name.unwrap(), icon })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_desktop_file() {
        let s = "[Desktop Entry]\nType=Application\nName=Firefox\nName[pt_BR]=Firefox\nIcon=firefox\n[Desktop Action new]\nName=New Window\n";
        let a = super::parse("firefox", s).unwrap();
        assert_eq!((a.name.as_str(), a.icon.as_str()), ("Firefox", "firefox"));
        assert!(super::parse("x", "[Desktop Entry]\nType=Application\nName=X\nNoDisplay=true\n").is_none());
        assert!(super::is_browser("Firefox"));
    }
}
