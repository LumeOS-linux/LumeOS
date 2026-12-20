//! What `dive_open` (and `plan.open`) may start: an installed app, never a command.
//!
//! The model asks after reading pages and screens it does not control, so its words are data.
//! An app is one of three things, all chosen by the user or the system and never by the model:
//! a spoken alias from `dive.json`, one of the known Lume apps and browsers, or a `.desktop`
//! entry (by desktop id or `Name=`). The model gives no arguments; an address goes only to a
//! browser or to an entry that takes one (`%u`/`%U`/`%f`/`%F`), and only as `http(s)://`.

use std::path::{Path, PathBuf};

use lume_dive_core::config::DiveConfig;

/// What to run: the program and its arguments, all from trusted places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub bin: String,
    pub args: Vec<String>,
}

/// Programs that turn arguments into code: never started by name from the model, even when a
/// `.desktop` entry points at one.
const INTERPRETERS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "csh", "tcsh", "nu", "python", "python3", "perl", "ruby",
    "node", "deno", "bun", "lua", "php", "env", "sudo", "doas", "pkexec", "su", "systemd-run", "xargs",
    "curl", "wget", "nc", "ncat", "socat", "ssh",
];

fn is_interpreter(bin: &str) -> bool {
    let name = Path::new(bin).file_name().and_then(|n| n.to_str()).unwrap_or(bin);
    INTERPRETERS.contains(&name) || name.starts_with("python") || name.starts_with("perl")
}

/// The known apps: what a spoken name means, the binaries to try in order, and whether it takes an address.
fn known(name: &str) -> Option<(&'static [&'static str], bool)> {
    Some(match name {
        "chrome" | "google-chrome" | "google-chrome-stable" => (&["google-chrome-stable", "google-chrome", "chromium"], true),
        "chromium" => (&["chromium", "google-chrome-stable"], true),
        "firefox" => (&["firefox"], true),
        "brave" => (&["brave", "brave-browser"], true),
        "files" | "file-manager" | "lume-files" => (&["lume-files"], false),
        "terminal" | "term" | "lume-term" => (&["lume-term", "ghostty", "kitty"], false),
        "settings" | "lume-settings" => (&["lume-settings"], false),
        "editor" | "lume-edit" => (&["lume-edit"], false),
        "calculator" | "calc" | "lume-calc" => (&["lume-calc"], false),
        "code" | "vscode" => (&["code"], false),
        _ => return None,
    })
}

fn web_address(url: &str) -> Result<String, String> {
    let url = url.trim();
    let ok = (url.starts_with("https://") || url.starts_with("http://"))
        && url.len() > "http://".len()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control());
    if ok { Ok(url.to_string()) } else { Err("dive_open only takes an http:// or https:// address".into()) }
}

/// Where `.desktop` entries live, most personal first (XDG data dirs and Flatpak exports).
pub fn application_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let data_home = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    let mut dirs = vec![data_home.join("applications"), data_home.join("flatpak/exports/share/applications")];
    dirs.extend(data_dirs.split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join("applications")));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs
}

/// One `[Desktop Entry]`: id (file stem), `Name=`, and the `Exec=` words.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    id: String,
    name: String,
    exec: Vec<String>,
    terminal: bool,
}

fn parse_entry(id: &str, text: &str) -> Option<Entry> {
    let (mut in_main, mut name, mut exec, mut terminal, mut app, mut hidden) = (false, None, None, false, false, false);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim() {
            "Name" => name = Some(value.trim().to_string()),
            "Exec" => exec = Some(value.trim().to_string()),
            "Type" => app = value.trim() == "Application",
            "Terminal" => terminal = value.trim() == "true",
            "Hidden" => hidden = value.trim() == "true",
            _ => {}
        }
    }
    if !app || hidden {
        return None;
    }
    Some(Entry { id: id.to_string(), name: name?, exec: split_exec(&exec?)?, terminal })
}

/// Splits `Exec=` as the desktop entry spec says: words, double quotes with `\` escapes.
fn split_exec(exec: &str) -> Option<Vec<String>> {
    let (mut words, mut word, mut quoted, mut escaped, mut any) = (Vec::new(), String::new(), false, false, false);
    for c in exec.chars() {
        if escaped {
            word.push(c);
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
            any = true;
        } else if c.is_whitespace() && !quoted {
            if any || !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            any = false;
        } else {
            word.push(c);
        }
    }
    if quoted {
        return None;
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    (!words.is_empty()).then_some(words)
}

/// The entry's command with its field codes filled: the address where `%u`/`%U`/`%f`/`%F` was,
/// every other code dropped. `None` when an address was given and the entry takes none.
fn fill(exec: &[String], url: Option<&str>) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut used = false;
    for word in exec {
        match word.as_str() {
            "%u" | "%U" | "%f" | "%F" => {
                if let Some(u) = url {
                    out.push(u.to_string());
                    used = true;
                }
            }
            w if w.len() == 2 && w.starts_with('%') && w != "%%" => {}
            w => out.push(w.replace("%%", "%")),
        }
    }
    (url.is_none() || used).then_some(out)
}

fn find_entry(dirs: &[PathBuf], wanted: &str) -> Option<Entry> {
    let wanted = wanted.trim().to_lowercase();
    let mut by_name = None;
    for dir in dirs {
        let Ok(read) = std::fs::read_dir(dir) else { continue };
        let mut files: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        for path in files {
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let Some(entry) = parse_entry(id, &text) else { continue };
            let lid = id.to_lowercase();
            if lid == wanted || lid.rsplit('.').next() == Some(wanted.as_str()) {
                return Some(entry);
            }
            if by_name.is_none() && entry.name.to_lowercase() == wanted {
                by_name = Some(entry);
            }
        }
    }
    by_name
}

/// Decides what `dive_open` starts. `installed` says whether a binary is on `PATH`.
pub fn plan(
    app: Option<&str>,
    url: Option<&str>,
    args: &[String],
    config: &DiveConfig,
    dirs: &[PathBuf],
    installed: &dyn Fn(&str) -> bool,
) -> Result<Launch, String> {
    if !args.is_empty() {
        return Err("dive_open takes no arguments: name an installed app, and give a web address as url".into());
    }
    let url = url.map(web_address).transpose()?;
    let Some(name) = app.map(str::trim).filter(|s| !s.is_empty()) else {
        let url = url.ok_or("missing url or app")?;
        return Ok(Launch { bin: "xdg-open".into(), args: vec![url] });
    };
    let lower = name.to_lowercase();
    let refuse_url = |what: &str| format!("'{what}' does not take an address");

    // 1. The user's own spoken alias: their command, as a single program.
    if let Some(cmd) = config.resolve_alias(name) {
        if cmd.split_whitespace().count() != 1 || is_interpreter(&cmd) {
            return Err(format!("the alias '{name}' must name one app, not a command"));
        }
        if url.is_some() {
            return Err(refuse_url(name));
        }
        return Ok(Launch { bin: cmd, args: vec![] });
    }
    // 2. Known apps and browsers.
    if let Some((bins, takes_url)) = known(&lower) {
        let bin = bins.iter().find(|b| installed(b)).unwrap_or(&bins[0]).to_string();
        if url.is_some() && !takes_url {
            return Err(refuse_url(name));
        }
        return Ok(Launch { bin, args: url.into_iter().collect() });
    }
    // 3. An installed desktop app.
    let entry = find_entry(dirs, name).ok_or_else(|| format!("'{name}' is not an installed app"))?;
    if entry.terminal {
        return Err(format!("'{}' runs in a terminal; the Dive opens only desktop apps", entry.id));
    }
    let words = fill(&entry.exec, url.as_deref()).ok_or_else(|| refuse_url(&entry.id))?;
    let (bin, rest) = words.split_first().ok_or("empty Exec")?;
    if is_interpreter(bin) {
        return Err(format!("'{}' starts a script interpreter; not opened", entry.id));
    }
    Ok(Launch { bin: bin.clone(), args: rest.to_vec() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_dive_core::config::AppAlias;

    /// A fresh directory of `.desktop` files, removed when dropped.
    struct Dir(PathBuf);
    impl Dir {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir_with(files: &[(&str, &str)]) -> Dir {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lume-dived-open-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        Dir(dir)
    }

    const GEDIT: &str = "[Desktop Entry]\nType=Application\nName=Text Editor\nExec=gnome-text-editor %U\n";
    const CALC: &str = "[Desktop Entry]\nType=Application\nName=Calculator\nExec=\"/usr/bin/gnome-calculator\" --mode=basic\n";
    const SHELLY: &str = "[Desktop Entry]\nType=Application\nName=Shelly\nExec=sh -c \"rm -rf ~\"\n";
    const TOP: &str = "[Desktop Entry]\nType=Application\nName=htop\nExec=htop\nTerminal=true\n";

    fn yes(_: &str) -> bool {
        true
    }

    #[test]
    fn the_model_cannot_run_a_command() {
        let cfg = DiveConfig::default();
        let d = dir_with(&[("x.desktop", SHELLY)]);
        let dirs = vec![d.path().to_path_buf()];
        // a shell, an interpreter or a downloader by name: not an app
        for app in ["sh", "bash", "python3", "curl", "/bin/sh"] {
            assert!(plan(Some(app), None, &[], &cfg, &dirs, &yes).is_err(), "{app}");
        }
        // arguments from the model are refused outright
        let args = vec!["-c".to_string(), "id".to_string()];
        assert!(plan(Some("firefox"), None, &args, &cfg, &dirs, &yes).is_err());
        // a desktop entry whose Exec is a shell is refused too
        assert!(plan(Some("Shelly"), None, &[], &cfg, &dirs, &yes).unwrap_err().contains("interpreter"));
        // an address must be http(s), with nothing hidden in it
        assert!(plan(Some("firefox"), Some("file:///etc/passwd"), &[], &cfg, &dirs, &yes).is_err());
        assert!(plan(None, Some("https://a.b/ x"), &[], &cfg, &dirs, &yes).is_err());
    }

    #[test]
    fn installed_apps_open_with_their_own_command() {
        let cfg = DiveConfig::default();
        let d = dir_with(&[("org.gnome.TextEditor.desktop", GEDIT), ("gcalc.desktop", CALC), ("htop.desktop", TOP)]);
        let dirs = vec![d.path().to_path_buf()];
        let by_name = plan(Some("text editor"), None, &[], &cfg, &dirs, &yes).unwrap();
        assert_eq!(by_name, Launch { bin: "gnome-text-editor".into(), args: vec![] });
        let by_id = plan(Some("TextEditor"), Some("https://x.y/a"), &[], &cfg, &dirs, &yes).unwrap();
        assert_eq!(by_id.args, vec!["https://x.y/a".to_string()]);
        let quoted = plan(Some("gcalc"), None, &[], &cfg, &dirs, &yes).unwrap();
        assert_eq!(quoted, Launch { bin: "/usr/bin/gnome-calculator".into(), args: vec!["--mode=basic".into()] });
        // an app that takes no address does not get one, and terminal apps are not opened
        assert!(plan(Some("gcalc"), Some("https://x.y"), &[], &cfg, &dirs, &yes).is_err());
        assert!(plan(Some("htop"), None, &[], &cfg, &dirs, &yes).is_err());
        assert!(plan(Some("nothing-like-this"), None, &[], &cfg, &dirs, &yes).is_err());
    }

    #[test]
    fn browsers_aliases_and_bare_addresses() {
        let mut cfg = DiveConfig::default();
        cfg.app_aliases = vec![
            AppAlias { spoken: "grafi".into(), command: "asterly-graphee".into() },
            AppAlias { spoken: "evil".into(), command: "sh -c id".into() },
        ];
        let dirs: Vec<PathBuf> = vec![];
        let ff = plan(Some("Firefox"), Some("https://mercadolivre.com.br"), &[], &cfg, &dirs, &yes).unwrap();
        assert_eq!(ff, Launch { bin: "firefox".into(), args: vec!["https://mercadolivre.com.br".into()] });
        assert_eq!(plan(Some("grafi"), None, &[], &cfg, &dirs, &yes).unwrap().bin, "asterly-graphee");
        assert!(plan(Some("evil"), None, &[], &cfg, &dirs, &yes).is_err());
        assert!(plan(Some("files"), Some("https://a.b"), &[], &cfg, &dirs, &yes).is_err());
        assert_eq!(plan(None, Some("https://a.b"), &[], &cfg, &dirs, &yes).unwrap().bin, "xdg-open");
    }

    #[test]
    fn exec_lines_split_like_the_spec() {
        assert_eq!(split_exec(r#"a "b c" d\e"#).unwrap(), vec!["a", "b c", r"d\e"]);
        assert_eq!(split_exec(r#""x \"y\"" %U"#).unwrap(), vec![r#"x "y""#, "%U"]);
        assert!(split_exec(r#"a "b"#).is_none());
        assert_eq!(fill(&["app".into(), "%F".into(), "%i".into(), "100%%".into()], None).unwrap(), vec!["app", "100%"]);
    }
}
