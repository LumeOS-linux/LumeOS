//! What `dive_open` (and `plan.open`) may start: an app from an allowlist, never a command.
//!
//! The model asks after reading pages and screens it does not control, so its words are data.
//! Only three kinds of app open, all named by the system or the user and never by the model: the
//! Lume apps, a fixed list of browsers, and the spoken aliases the user wrote in `dive.json`.
//! Nothing else on the machine is searched (no `.desktop` scan, no `Name=` match). The model gives
//! no arguments; an address goes only to a browser, and only as `http(s)://host/...`.

use std::path::Path;

use lume_dive_core::config::DiveConfig;
use lume_dive_core::{TERMINALS_OFF, is_terminal};

/// What to run: the program and its arguments, all from trusted places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub bin: String,
    pub args: Vec<String>,
}

/// A second line behind the allowlist, for the user's own aliases: programs that run what their
/// arguments say. An alias is one word with no arguments, so this only catches a mistake.
const INTERPRETERS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "csh", "tcsh", "nu", "python", "python3", "perl", "ruby",
    "node", "deno", "bun", "lua", "php", "env", "sudo", "doas", "pkexec", "su", "systemd-run", "xargs",
    "curl", "wget", "nc", "ncat", "socat", "ssh", "busybox", "gjs", "awk", "flatpak", "dbus-run-session",
    "dbus-launch", "bwrap", "firejail", "setsid", "nohup", "timeout", "gio", "gtk-launch", "xdg-open",
    "systemctl", "loginctl",
];

fn is_interpreter(bin: &str) -> bool {
    let name = Path::new(bin).file_name().and_then(|n| n.to_str()).unwrap_or(bin);
    INTERPRETERS.contains(&name) || name.starts_with("python") || name.starts_with("perl")
}

/// The allowlist: what a name means, the binaries to try in order, and whether it takes an address.
/// Lume apps by their id or common name, and the browsers.
fn known(name: &str) -> Option<(&'static [&'static str], bool)> {
    Some(match name {
        "chrome" | "google-chrome" | "google-chrome-stable" => (&["google-chrome-stable", "google-chrome", "chromium"], true),
        "chromium" => (&["chromium", "google-chrome-stable"], true),
        "firefox" => (&["firefox"], true),
        "brave" => (&["brave", "brave-browser"], true),
        "files" | "file-manager" | "lume-files" => (&["lume-files"], false),
        "settings" | "lume-settings" => (&["lume-settings"], false),
        "editor" | "lume-edit" => (&["lume-edit"], false),
        "calculator" | "calc" | "lume-calc" => (&["lume-calc"], false),
        "viewer" | "lume-viewer" => (&["lume-viewer"], false),
        "player" | "lume-player" => (&["lume-player"], false),
        "monitor" | "lume-monitor" => (&["lume-monitor"], false),
        _ => return None,
    })
}

/// Whether `bin` is a program that this names, and so no terminal in disguise.
pub(crate) fn is_known(bin: &str) -> bool {
    known(bin.rsplit('/').next().unwrap_or_default()).is_some()
}

/// Whether people call an app this, so that who opens it means no file. In small letters and without accents.
pub(crate) fn is_an_app(name: &str) -> bool {
    const SAID: [&str; 12] = ["editor de texto", "calculadora", "arquivos", "ajustes", "configuracoes", "google chrome", "text editor", "visualizador", "terminal", "monitor do sistema", "navegador", "bloco de notas"];
    known(name).is_some() || SAID.contains(&name)
}

/// An `http(s)://` address with a host and nothing hidden in it.
fn web_address(url: &str) -> Result<String, String> {
    let url = url.trim();
    let refused = || "dive_open only takes an http:// or https:// address of a site".to_string();
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).ok_or_else(refused)?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_ok = !host.is_empty()
        && !host.contains('@')
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    if host_ok && !url.chars().any(|c| c.is_whitespace() || c.is_control()) { Ok(url.to_string()) } else { Err(refused()) }
}

/// The user's alias, by what they say or by the command they wrote for it.
fn alias_command(config: &DiveConfig, name: &str) -> Option<String> {
    config.resolve_alias(name).or_else(|| {
        let wanted = name.trim();
        config.app_aliases.iter().map(|a| a.command.trim()).find(|cmd| !cmd.is_empty() && *cmd == wanted).map(str::to_string)
    })
}

/// Decides what `dive_open` starts. `installed` says whether a binary is on `PATH`.
pub fn plan(
    app: Option<&str>,
    url: Option<&str>,
    args: &[String],
    config: &DiveConfig,
    installed: &dyn Fn(&str) -> bool,
) -> Result<Launch, String> {
    if !args.is_empty() {
        return Err("dive_open takes no arguments: name an app, and give a web address as url".into());
    }
    let url = url.map(web_address).transpose()?;
    let Some(name) = app.map(str::trim).filter(|s| !s.is_empty()) else {
        let url = url.ok_or("missing url or app")?;
        return Ok(Launch { bin: "xdg-open".into(), args: vec![url] });
    };
    let lower = name.to_lowercase();
    // Neither by name nor through an alias, whatever the alias is called.
    let alias = alias_command(config, name);
    let program = |cmd: &str| Path::new(cmd).file_name().is_some_and(|n| is_terminal(&n.to_string_lossy()));
    if is_terminal(name) || alias.as_deref().is_some_and(|cmd| cmd.split_whitespace().any(program)) {
        return Err(TERMINALS_OFF.into());
    }
    let refuse_url = |what: &str| format!("'{what}' does not take an address");

    // 1. The user's own alias: their command, as a single program.
    if let Some(cmd) = alias {
        if cmd.split_whitespace().count() != 1 || is_interpreter(&cmd) {
            return Err(format!("the alias '{name}' must name one app, not a command"));
        }
        if url.is_some() {
            return Err(refuse_url(name));
        }
        return Ok(Launch { bin: cmd, args: vec![] });
    }
    // 2. The Lume apps and the browsers.
    let (bins, takes_url) = known(&lower).ok_or_else(|| {
        format!("'{name}' is not an app the Dive may open: the Lume apps, a browser, or an alias the user saved")
    })?;
    let bin = bins.iter().find(|b| installed(b)).unwrap_or(&bins[0]).to_string();
    if url.is_some() && !takes_url {
        return Err(refuse_url(name));
    }
    Ok(Launch { bin, args: url.into_iter().collect() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_dive_core::config::AppAlias;

    fn yes(_: &str) -> bool {
        true
    }

    #[test]
    fn the_model_cannot_run_a_command() {
        let cfg = DiveConfig::default();
        // a shell, an interpreter or a downloader by name: not an app
        for app in ["sh", "bash", "python3", "curl", "/bin/sh", "busybox"] {
            assert!(plan(Some(app), None, &[], &cfg, &yes).is_err(), "{app}");
        }
        // arguments from the model are refused outright
        let args = vec!["-c".to_string(), "id".to_string()];
        assert!(plan(Some("firefox"), None, &args, &cfg, &yes).is_err());
        // an address must be http(s) with a host, with nothing hidden in it
        for bad in ["file:///etc/passwd", "https://", "http:///x", "https://a.b/ x", "https://user@a.b/", "javascript:alert(1)"] {
            assert!(plan(Some("firefox"), Some(bad), &[], &cfg, &yes).is_err(), "{bad}");
        }
    }

    #[test]
    fn nothing_outside_the_allowlist_opens() {
        // R2-B1: no .desktop scan, so no hidden URL handler, disk writer or other installed app
        let cfg = DiveConfig::default();
        for app in [
            "com.microsoft.VSCode.UrlHandler", "gnome-disk-image-writer", "gnome-disks", "gcr-prompter",
            "Text Editor", "org.gnome.TextEditor", "code", "kitty", "ghostty",
        ] {
            let refused = plan(Some(app), Some("https://a.b"), &[], &cfg, &yes);
            assert!(refused.is_err(), "{app}: {refused:?}");
            assert!(plan(Some(app), None, &[], &cfg, &yes).is_err(), "{app}");
        }
        // the Lume apps open, without an address
        assert_eq!(plan(Some("lume-viewer"), None, &[], &cfg, &yes).unwrap().bin, "lume-viewer");
        assert!(plan(Some("files"), Some("https://a.b"), &[], &cfg, &yes).is_err());
    }

    #[test]
    fn no_terminal_opens_not_even_by_alias() {
        let mut cfg = DiveConfig::default();
        cfg.app_aliases = vec![
            AppAlias { spoken: "preto".into(), command: "ghostty".into() },
            AppAlias { spoken: "caminho".into(), command: "/usr/bin/foot".into() },
        ];
        for app in ["terminal", "Terminal", "lume-term", "term", "foot", "kitty", "preto", "ghostty", "caminho", "/usr/bin/foot"] {
            assert_eq!(plan(Some(app), None, &[], &cfg, &yes), Err(TERMINALS_OFF.to_string()), "{app}");
        }
    }

    #[test]
    fn browsers_aliases_and_bare_addresses() {
        let mut cfg = DiveConfig::default();
        cfg.app_aliases = vec![
            AppAlias { spoken: "grafi, graphee".into(), command: "asterly-graphee".into() },
            AppAlias { spoken: "evil".into(), command: "sh -c id".into() },
            AppAlias { spoken: "shell".into(), command: "bash".into() },
        ];
        let ff = plan(Some("Firefox"), Some("https://mercadolivre.com.br"), &[], &cfg, &yes).unwrap();
        assert_eq!(ff, Launch { bin: "firefox".into(), args: vec!["https://mercadolivre.com.br".into()] });
        // by what the user says and by the command they wrote (the reflex passes the command)
        assert_eq!(plan(Some("grafi"), None, &[], &cfg, &yes).unwrap().bin, "asterly-graphee");
        assert_eq!(plan(Some("asterly-graphee"), None, &[], &cfg, &yes).unwrap().bin, "asterly-graphee");
        assert!(plan(Some("grafi"), Some("https://a.b"), &[], &cfg, &yes).is_err());
        assert!(plan(Some("evil"), None, &[], &cfg, &yes).is_err());
        assert!(plan(Some("shell"), None, &[], &cfg, &yes).is_err());
        assert_eq!(plan(None, Some("https://a.b/c?d=1"), &[], &cfg, &yes).unwrap().bin, "xdg-open");
        // the chosen browser is the first one installed
        let only_chromium = |b: &str| b == "chromium";
        assert_eq!(plan(Some("chrome"), None, &[], &cfg, &only_chromium).unwrap().bin, "chromium");
    }
}
