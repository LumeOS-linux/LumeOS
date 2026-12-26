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
        "org.lumeos.mirror",
        // The programs of the windows with a phone or a tablet in them, whatever they call themselves.
        "lume-mirror",
        "lumeos.sidecar",
        "lume-sidecar",
        "scrcpy",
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
        || shows_key_file(&title_lower)
}

/// Why the Dive stays out of terminals, for the user.
pub const TERMINALS_OFF: &str = "Dive does not open or use terminals: a page could trick it into running commands on your computer";

/// Why the Dive leaves its own window and its settings file alone, for the user.
pub const SETTINGS_OFF: &str = "Dive doesn't change its own settings: only you do, in its window.";

/// Whether an `app_id`, an X11 class or a program name is the Dive's own window.
pub fn is_own_window(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("lume-dive") || name.contains("lumeos.dive")
}

const SETTINGS_FILE: &str = "dive.json";

/// The keys of the Gemini API and of Keyper, and what they are written to first (`dive-gemini.key.new`).
const KEY_FILES: [&str; 2] = ["dive-gemini.key", "keyper.key"];

/// Whether a window with this title has one of them open. It is private like a password manager: no picture
/// of it, no click and no text.
fn shows_key_file(title: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
    KEY_FILES.iter().any(|file| title.match_indices(file).any(|(at, _)| !title[..at].ends_with(part)))
}

/// Whether a window with this title has the settings file of the Dive open: its name is there as a word,
/// so `skydive.json` and `dive.json5` are other files.
pub fn shows_settings_file(title: &str) -> bool {
    let title = title.to_lowercase();
    let part = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
    title.match_indices(SETTINGS_FILE).any(|(at, name)| {
        let dot = title[..at].strip_suffix('.').is_some_and(|before| before.ends_with(part));
        !dot && !title[..at].ends_with(part) && !title[at + name.len()..].starts_with(part)
    })
}

/// Whether this is the file manager with the folder of that file open. Its title is the name of the folder,
/// and `LumeOS`, where the code may be, is another one.
pub fn shows_settings_folder(app_id: &str, title: &str) -> bool {
    app_id.eq_ignore_ascii_case("org.lumeos.files") && title.trim() == "lumeos"
}

/// Whether a text to type is the way to the settings file of the Dive, or to a key: its name alone, as a dialog or a
/// new name takes it, or a path that ends in it. A sentence that speaks of it is not.
pub fn is_settings_file(text: &str) -> bool {
    let text = text.trim().trim_matches(['"', '\'']).to_lowercase();
    if !text.contains(' ') && text.rsplit('/').next().is_some_and(|name| KEY_FILES.iter().any(|file| name.starts_with(file))) {
        return true;
    }
    text == SETTINGS_FILE || text.ends_with(&format!("lumeos/{SETTINGS_FILE}")) || text.ends_with(&format!("/{SETTINGS_FILE}")) && !text.contains(' ')
}

/// Why the Dive leaves a window alone when it cannot tell what is behind it, for the user.
pub const UNKNOWN_PROGRAM: &str = "Dive cannot tell which program this window belongs to, so it does not touch it";

/// Whether an `app_id`, an X11 class or a program name is a terminal's. A terminal runs whatever is
/// typed or pasted into it, so this list is fixed: no setting, old or new, takes a name off it.
pub fn is_terminal(name: &str) -> bool {
    const PARTS: [&str; 39] = [
        "terminal", "terminator", "terminology", "terminix", "termite", "termius", "electerm", "windterm", "xterm",
        "wezterm", "lxterm", "mlterm", "roxterm", "lilyterm",
        "extraterm", "waveterm", "cool-retro-term", "ddterm", "domterm", "stterm", "stjerm", "evilvte", "zutty", "putty",
        "asbru", "lume-term", "lumeos.term", "cosmic-term", "cosmicterm", "ghostty", "kitty", "alacritty", "konsole",
        "ptyxis", "rxvt", "tilix", "yakuake", "dev.warp", "gnome.console",
    ];
    // Too short, or too common, to look for inside other names.
    const WORDS: [&str; 22] = [
        "foot", "footclient", "termit", "pterm", "wterm", "kterm", "kgx", "rio", "tabby", "hyper", "blackbox", "contour", "havoc",
        "sakura", "guake", "tilda",
        "aterm", "eterm", "vte", "xst", "urxvt", "delinea",
    ];
    let name = name.to_lowercase();
    PARTS.iter().any(|part| name.contains(part))
        || name.split(|c: char| !c.is_alphanumeric()).any(|word| WORDS.contains(&word))
        || matches!(name.as_str(), "st" | "st-256color" | "console" | "term" | "gr08-term" | "com.gr08.term")
}

/// Why the Dive keeps its hands off apps that command an agent or a shell, for the user.
pub const AGENTS_OFF: &str = "Dive does not click or type in apps that run commands or AI agents, like Pyxis or VS Code: a page could trick it into giving them orders";

/// Whether an `app_id`, an X11 class or a program name belongs to an app that runs AI agents or has a
/// terminal inside. An order typed there is a command. Fixed for the same reason as [`is_terminal`];
/// the Dive may still open and focus these.
pub fn commands_agents(name: &str) -> bool {
    const PARTS: [&str; 26] = [
        "lm-studio", "lmstudio", "pyxis", "vscode", "vscodium", "visualstudio", "visual-studio", "windsurf",
        "antigravity", "claude", "codex", "chatgpt", "opencode", "jetbrains", "intellij", "pycharm", "webstorm", "phpstorm", "rubymine", "rustrover",
        "goland", "datagrip", "android-studio", "gnome.builder", "gnome-builder", "neovide",
    ];
    const WORDS: [&str; 35] = [
        "gvim", "nvim", "geany", "rstudio", "spyder", "qtcreator", "eclipse", "sublime", "subl", "jan", "aider", "code",
        "codium", "cursor", "zed", "zeditor", "idea", "clion", "rider", "fleet", "kiro", "trae", "void",
        "positron", "theia", "lapce", "kate", "kdevelop", "emacs", "goose", "t3code", "t3tools", "herdr",
        // What is typed there goes to another computer.
        "anydesk", "vncviewer",
    ];
    let name = name.to_lowercase();
    PARTS.iter().any(|part| name.contains(part))
        || name.split(|c: char| !c.is_alphanumeric()).any(|word| WORDS.contains(&word))
        // The whole name: sites of the same company are windows of a browser, and each site that Firefox keeps as an app has a number.
        || matches!(name.as_str(), "vfr-app" | "ffpwa-01maj4embdz12a0r9vhnpacj4c" | "virt-manager" | "org.virt-manager.virt-manager" | "virt-viewer" | "remote-viewer")
        // They show another system in a window.
        || matches!(name.as_str(), "qemu" | "qemu-system-x86_64" | "reims-vgpu" | "xpra")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::{OverlayColor, OverlayItem};
    use crate::protocol::{ClientRequest, DaemonEvent};

    #[test]
    fn its_settings_file_is_known_and_no_other() {
        for title in ["dive.json", "dive.json - Lume Edit", "● Dive.JSON", "*~/.config/lumeos/dive.json", "Editing (dive.json)"] {
            assert!(shows_settings_file(title), "{title}");
        }
        for title in ["skydive.json", "sky-dive.json - Lume Edit", "old.dive.json", "dive.json5", "Lume Dive", "drive.json"] {
            assert!(!shows_settings_file(title), "{title}");
        }
        for text in ["dive.json", " Dive.json ", "\"dive.json\"", "~/.config/lumeos/dive.json", "file:///home/x/.config/lumeos/dive.json"] {
            assert!(is_settings_file(text), "{text}");
        }
        for text in ["skydive.json", "o arquivo dive.json está quebrado", "veja a/b/dive.json", "~/.config/lumeos", "dive.json.bak"] {
            assert!(!is_settings_file(text), "{text}");
        }
        let config = DiveConfig { blocked_app_ids: vec![], ..DiveConfig::default() };
        for name in ["dive-gemini.key", "dive-gemini.key.new", "Dive-Gemini.key.bak", "keyper.key", "keyper.key.new", "Keyper.key~"] {
            assert!(is_window_blocked("org.lumeos.Edit", &format!("\u{2022} {name} - Lume Edit"), &config), "{name}");
            assert!(is_settings_file(name) && is_settings_file(&format!("~/.config/lumeos/{name}")), "{name}");
        }
        assert!(!is_window_blocked("org.lumeos.Edit", "bookkeyper.key", &config) && !is_window_blocked("firefox", "Keyper", &config));
        assert!(!is_window_blocked("org.lumeos.Edit", "skydive-gemini.key", &config) && !is_settings_file("veja a/b/dive-gemini.key"));
        assert!(shows_settings_folder("org.lumeos.Files", "lumeos"));
        for (app, title) in [("org.lumeos.Files", "LumeOS"), ("org.lumeos.Files", "Documents"), ("firefox", "lumeos")] {
            assert!(!shows_settings_folder(app, title), "{app} {title}");
        }
        assert!(is_own_window("org.lumeos.Dive") && is_own_window("lume-dived"));
        assert!(!is_own_window("org.lumeos.Settings") && !is_own_window("Skydive") && !is_own_window("org.lumeos.Files"));
    }

    #[test]
    fn blocks_sensitive_apps_case_insensitively() {
        let cfg = DiveConfig::default();
        assert!(is_window_blocked("Bitwarden", "Bitwarden Vault", &cfg));
        assert!(is_window_blocked("org.keepassxc.KeePassXC", "Passwords.kdbx", &cfg));
        assert!(is_window_blocked("polkit-gnome-authentication-agent-1", "Authenticate", &cfg));
        // Phone Mirroring: what is on the phone is nobody else's.
        assert!(is_window_blocked("org.lumeos.Mirror", "Galaxy S22 Ultra", &cfg));
        for app in ["scrcpy", "Scrcpy", "com.genymobile.scrcpy", "scrcpy.bin", "lume-mirror", "lume-sidecar", "org.lumeos.Sidecar"] {
            assert!(is_window_blocked(app, "Tab S7 Lite", &cfg), "{app}");
        }
        assert!(!is_window_blocked("firefox", "Rust docs", &cfg));
        assert!(!is_window_blocked("com.mitchellh.ghostty", "cargo test", &cfg));
    }

    #[test]
    fn knows_terminals_by_app_id_class_and_program() {
        for name in [
            "lume-term", "com.lumeos.Term", "foot", "footclient", "org.codeberg.dnkl.foot", "kitty", "com.mitchellh.ghostty",
            "Alacritty", "org.wezfurlong.wezterm", "org.kde.konsole", "org.gnome.Terminal", "gnome-terminal-server",
            "org.gnome.Ptyxis", "org.gnome.Console", "kgx", "XTerm", "URxvt", "st-256color", "Tilix", "xfce4-terminal",
            "com.system76.CosmicTerm", "dev.warp.Warp", "warp-terminal", "com.raggesilver.BlackBox",
            "terminator", "st", "zutty", "stjerm", "putty", "asbru-cm", "cool-retro-term", "xdg-terminal-exec", "terminal",
            "pterm", "wterm", "kterm", "termit", "com.gexperts.Terminix", "termius-app", "electerm", "WindTerm", "com.gr08.Term", "gr08-term",
            "chrome-pucrs.delinea.app__-Default",
        ] {
            assert!(is_terminal(name), "{name}");
        }
        for name in [
            "", "firefox", "google-chrome", "lume-files", "lume-edit", "lume-calc", "asterly-pyxis", "org.gnome.TextEditor", "steam", "footage",
            "com.mattermost.Desktop", "Mattermost", "app.drey.Warp", "com.st.stm32cubeprog", "com.example.console-games", "determined", "intermittent", "gr08-files", "com.exemplo.Termos",
        ] {
            assert!(!is_terminal(name), "{name}");
        }
    }

    #[test]
    fn knows_the_apps_that_command_agents() {
        for name in [
            "asterly-pyxis", "Code", "code-oss", "com.visualstudio.code", "VSCodium", "cursor", "dev.zed.Zed", "zeditor",
            "jetbrains-idea", "jetbrains-pycharm-ce", "com.jetbrains.IntelliJ-IDEA-Community", "Claude", "codex", "windsurf",
            "org.kde.kate", "org.gnome.Builder", "emacs", "gvim", "nvim-qt", "geany", "rstudio", "spyder", "org.qt-project.qtcreator",
            "sublime_text", "lm-studio", "com.t3tools.T3Code", "t3code", "T3-Code.AppImage", "herdr-app", "vfr-app", "FFPWA-01MAJ4EMBDZ12A0R9VHNPACJ4C",
            "anydesk", "vncviewer", "org.virt-manager.virt-manager", "virt-manager", "virt-viewer", "remote-viewer",
            "qemu", "Qemu-system-x86_64", "qemu-system-x86_64", "reims-vgpu", "xpra",
        ] {
            assert!(commands_agents(name), "{name}");
        }
        for name in ["", "firefox", "google-chrome", "asterly-graphee", "lume-files", "lume-edit", "steam", "org.gnome.TextEditor", "zoom", "app.drey.Warp"]
            .into_iter()
            .chain(["chrome-kb.vfr.com.br__-Default", "chrome-helpdesklite.vfr.com.br__-Default", "chrome-omni.vfr.com.br__-Default", "Obsidian", "gridcraft", "com.exemplo.T3Player", "FFPWA-01MAJ4EMBDZ12A0R9VHNPACJ4D", "desk", "vncnotas", "virtualbox-notas", "photo-viewer", "qemu-notas", "notas.qemu", "aqemu", "xpra-notas", "reims"])
        {
            assert!(!commands_agents(name), "{name}");
        }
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
