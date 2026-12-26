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

/// Why any other app is turned down.
pub(crate) const NOT_ON_THE_LIST: &str = "is not an app the Dive may open";
/// And a name that would do for several.
pub(crate) const MORE_THAN_ONE: &str = "it may be more than one app, and which one is for the user to say: ask them";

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

/// What people call an app of [`known`], and no name of a program: one that calls itself so is not trusted, see [`is_known`]. In small letters and without accents. A browser without its name says not which, and a terminal stays out.
fn by_its_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "editor de texto" | "text editor" => "lume-edit",
        "arquivos" => "lume-files",
        "ajustes" | "configuracoes" => "lume-settings",
        "calculadora" => "lume-calc",
        "visualizador" => "lume-viewer",
        "monitor do sistema" => "lume-monitor",
        "google chrome" => "chrome",
        _ => return None,
    })
}

fn without_article(name: &str) -> &str {
    ["o ", "a ", "os ", "as ", "the "].iter().find_map(|article| name.strip_prefix(article)).unwrap_or(name)
}

/// Whether `bin` is a program that this names, and so no terminal in disguise.
pub(crate) fn is_known(bin: &str) -> bool {
    known(bin.rsplit('/').next().unwrap_or_default()).is_some()
}

/// Whether people call an app this, so that who opens it means no file. In small letters and without accents.
pub(crate) fn is_an_app(name: &str) -> bool {
    const SAID: [&str; 3] = ["terminal", "navegador", "bloco de notas"];
    known(name).is_some() || by_its_name(name).is_some() || SAID.contains(&name)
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

/// What the user chose for a name: by the way they wrote it, and then without accents and articles. What else is in a name stays: «C++» is not «C#».
pub(crate) fn alias_of(config: &DiveConfig, name: &str) -> Option<String> {
    let plain = |name: &str| {
        let bare: String = name.chars().filter(|c| !('\u{300}'..='\u{36f}').contains(c)).collect();
        without_article(&crate::router::fold_accents(&bare).split_whitespace().collect::<Vec<_>>().join(" ")).to_string()
    };
    config.resolve_alias(name).or_else(|| {
        let wanted = plain(name);
        let is_it = |spoken: &str| !wanted.is_empty() && plain(spoken) == wanted;
        config.app_aliases.iter().find(|a| !a.command.trim().is_empty() && a.spoken.split(',').any(is_it)).map(|a| a.command.trim().to_string())
    })
}

/// The user's alias, by what they say or by the command they wrote for it.
fn alias_command(config: &DiveConfig, name: &str) -> Option<String> {
    alias_of(config, name).or_else(|| {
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
    let said = crate::router::normalize_pt(name);
    let said = without_article(&said);
    if is_terminal(name) || is_terminal(said) || alias.as_deref().is_some_and(|cmd| cmd.split_whitespace().any(program)) {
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
    if ["navegador", "browser"].contains(&said) {
        return Err(format!("'{name}' {NOT_ON_THE_LIST}: {MORE_THAN_ONE}"));
    }
    let (bins, takes_url) = known(&lower).or_else(|| known(said)).or_else(|| known(by_its_name(said)?)).ok_or_else(|| {
        format!("'{name}' {NOT_ON_THE_LIST}: the Lume apps, a browser, or an alias the user saved")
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
            "org.gnome.TextEditor", "code", "kitty", "ghostty", "Navegador", "o navegador", "browser", "Bloco de notas", "Editor de texto do GNOME", "Editor de Fotos",
        ] {
            let refused = plan(Some(app), Some("https://a.b"), &[], &cfg, &yes);
            assert!(refused.is_err(), "{app}: {refused:?}");
            assert!(plan(Some(app), None, &[], &cfg, &yes).is_err(), "{app}");
        }
        // One that may be several is not guessed.
        for (app, asks) in [("Navegador", true), ("o navegador", true), ("Bloco de notas", false)] {
            assert_eq!(plan(Some(app), None, &[], &cfg, &yes).unwrap_err().contains(MORE_THAN_ONE), asks, "{app}");
        }
        // «Text Editor» is what people call ours, and that takes no address.
        assert_eq!(plan(Some("Text Editor"), None, &[], &cfg, &yes).unwrap().bin, "lume-edit");
        assert!(plan(Some("Text Editor"), Some("https://a.b"), &[], &cfg, &yes).is_err());
        // the Lume apps open, without an address
        assert_eq!(plan(Some("lume-viewer"), None, &[], &cfg, &yes).unwrap().bin, "lume-viewer");
        assert!(plan(Some("files"), Some("https://a.b"), &[], &cfg, &yes).is_err());
    }

    #[test]
    fn an_app_of_the_list_opens_by_the_name_that_people_give_it() {
        let cfg = DiveConfig::default();
        for (name, bin) in [
            ("Editor de texto", "lume-edit"), ("Text Editor", "lume-edit"), ("Arquivos", "lume-files"), ("Ajustes", "lume-settings"), ("Configurações", "lume-settings"),
            ("configuracoes", "lume-settings"), ("CALCULADORA", "lume-calc"), ("editor de Texto", "lume-edit"), ("a calculadora", "lume-calc"), ("os arquivos", "lume-files"), ("O Editor", "lume-edit"), ("as configurações", "lume-settings"), ("Visualizador", "lume-viewer"), ("Monitor do Sistema", "lume-monitor"),
        ] {
            assert_eq!(plan(Some(name), None, &[], &cfg, &yes), Ok(Launch { bin: bin.into(), args: vec![] }), "{name}");
            assert!(plan(Some(name), Some("https://a.b"), &[], &cfg, &yes).is_err(), "{name}: with an address");
            // A program that calls itself so is none of them.
            assert!(!is_known(&format!("/opt/{}", crate::router::normalize_pt(name))), "{name}");
        }
        for out in ["terminal", "navegador", "bloco de notas"] {
            assert_eq!(by_its_name(out), None, "{out}");
        }
        assert_eq!(plan(Some("Google Chrome"), Some("https://a.b"), &[], &cfg, &yes), plan(Some("chrome"), Some("https://a.b"), &[], &cfg, &yes));
        // What the user calls something else goes first.
        let own = DiveConfig { app_aliases: vec![AppAlias { spoken: "calculadora".into(), command: "qalculate".into() }], ..DiveConfig::default() };
        assert_eq!(plan(Some("Calculadora"), None, &[], &own, &yes).unwrap().bin, "qalculate");
    }

    /// The model writes the name in its own way, and it is the same one.
    #[test]
    fn what_the_user_chose_for_a_name_goes_first_however_it_is_written() {
        let alias = |spoken: &str, command: &str| AppAlias { spoken: spoken.into(), command: command.into() };
        let cfg = DiveConfig {
            app_aliases: vec![
                alias("calculadora", "qalculate"), alias("Configurações, o painel", "painel"), alias("navegador", "vivaldi"), alias("preto", "ghostty"),
                alias("arquivos", "nautilus"), alias("os arquivos", "dolphin"), alias("c++", "clion"), alias(" , ", "nada"),
            ],
            ..DiveConfig::default()
        };
        for (name, bin) in [
            ("a calculadora", "qalculate"), ("A  Calculadora", "qalculate"), ("configuracoes", "painel"), ("as configurac\u{327}o\u{303}es", "painel"), ("painel", "painel"),
            ("o navegador", "vivaldi"), ("Navegador", "vivaldi"), ("Arquivos", "nautilus"), ("os arquivos", "dolphin"), ("o C++", "clion"),
        ] {
            assert_eq!(plan(Some(name), None, &[], &cfg, &yes), Ok(Launch { bin: bin.into(), args: vec![] }), "{name}");
        }
        for black in ["preto", "o preto", "O Preto"] {
            assert_eq!(plan(Some(black), None, &[], &cfg, &yes), Err(TERMINALS_OFF.to_string()), "{black}");
        }
        // Another name, and none at all.
        for other in ["c#", "a calculadora nova", "\u{301}", "o "] {
            assert_eq!(alias_of(&cfg, other), None, "{other:?}");
        }
    }

    #[test]
    fn no_terminal_opens_not_even_by_alias() {
        let mut cfg = DiveConfig::default();
        cfg.app_aliases = vec![
            AppAlias { spoken: "preto".into(), command: "ghostty".into() },
            AppAlias { spoken: "caminho".into(), command: "/usr/bin/foot".into() },
        ];
        for app in ["terminal", "Terminal", "o terminal", "lume-term", "term", "foot", "kitty", "preto", "ghostty", "caminho", "/usr/bin/foot"] {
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
