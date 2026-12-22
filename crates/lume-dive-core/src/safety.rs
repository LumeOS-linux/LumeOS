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

/// Why the Dive stays out of terminals, for the user.
pub const TERMINALS_OFF: &str = "Dive does not open or use terminals: a page could trick it into running commands on your computer";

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
    const WORDS: [&str; 21] = [
        "foot", "footclient", "termit", "pterm", "wterm", "kterm", "kgx", "rio", "tabby", "hyper", "blackbox", "contour", "havoc",
        "sakura", "guake", "tilda",
        "aterm", "eterm", "vte", "xst", "urxvt",
    ];
    let name = name.to_lowercase();
    PARTS.iter().any(|part| name.contains(part))
        || name.split(|c: char| !c.is_alphanumeric()).any(|word| WORDS.contains(&word))
        || matches!(name.as_str(), "st" | "st-256color" | "console" | "term")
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
    const WORDS: [&str; 30] = [
        "gvim", "nvim", "geany", "rstudio", "spyder", "qtcreator", "eclipse", "sublime", "subl", "jan", "aider", "code",
        "codium", "cursor", "zed", "zeditor", "idea", "clion", "rider", "fleet", "kiro", "trae", "void",
        "positron", "theia", "lapce", "kate", "kdevelop", "emacs", "goose",
    ];
    let name = name.to_lowercase();
    PARTS.iter().any(|part| name.contains(part))
        || name.split(|c: char| !c.is_alphanumeric()).any(|word| WORDS.contains(&word))
}

/// Why the Dive keeps its hands off file managers and file dialogs, for the user and for the model:
/// there it would reach any file, the one with its own permissions too.
pub const FILES_OFF: &str = "Dive doesn't handle files yet.";

/// The same for its own window and settings.
pub const SETTINGS_OFF: &str = "Dive doesn't change its own settings: only you do, in its window.";

/// Whether an `app_id`, an X11 class or a program name is the Dive's own window.
pub fn is_own_window(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("lume-dive") || name.contains("lumeos.dive")
}

/// Whether an `app_id`, an X11 class or a program name is a file manager or a file dialog. Where it
/// will be after the next key cannot be told, so it is all of it and not only some folders. Fixed
/// for the same reason as [`is_terminal`]; the Dive may still open, focus and scroll these.
pub fn manages_files(name: &str) -> bool {
    const PARTS: [&str; 16] = [
        "lume-files", "lumeos.files", "xdg-desktop-portal", "nautilus", "gnome.files", "kde.dolphin",
        "thunar", "pcmanfm", "cosmic-files", "cosmicfiles", "doublecmd", "krusader", "spacefm", "worker-fm", "filezilla", "zenity",
    ];
    // "files" and "chooser" are what these call themselves, also the older com.gr08.Files.Chooser.
    const WORDS: [&str; 9] = ["files", "chooser", "filechooser", "nemo", "caja", "dolphin", "kdialog", "peony", "xfe"];
    let name = name.to_lowercase();
    PARTS.iter().any(|part| name.contains(part)) || name.split(|c: char| !c.is_alphanumeric()).any(|word| WORDS.contains(&word))
}

/// Why the Dive leaves a dialog of an app alone, for the user and for the model: whether it is one
/// that opens or saves files cannot always be told.
pub const DIALOGS_OFF: &str = "Dive doesn't use the dialogs of an app yet: some of them open and save files.";

/// Whether a key combination opens, saves or pastes. What the clipboard holds cannot be told, and it
/// may be files.
pub fn handles_files(keys: &[String]) -> bool {
    let keys: Vec<String> = keys.iter().flat_map(|k| k.split('+')).map(|k| k.trim().to_lowercase()).collect();
    let held = |name: &str| keys.iter().any(|k| k.starts_with(name));
    let has = |names: &[&str]| keys.iter().any(|k| names.contains(&k.as_str()));
    let command = ["ctrl", "control", "super", "meta", "cmd", "win", "logo"].iter().any(|name| held(name));
    command && has(&["s", "o", "v"])
        || held("shift") && has(&["insert", "kp_insert"])
        || has(&["save", "open", "paste", "xf86save", "xf86open", "xf86paste"])
}

/// Whether a text to type is the address of a file or a folder of this computer.
pub fn names_files(text: &str) -> bool {
    text.trim_start().to_lowercase().starts_with("file:")
}

/// Whether a title or a text to type names the settings file of the Dive or its folder.
pub fn names_settings(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("dive.json") || text.contains(".config/lumeos")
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
    fn knows_terminals_by_app_id_class_and_program() {
        for name in [
            "lume-term", "com.lumeos.Term", "foot", "footclient", "org.codeberg.dnkl.foot", "kitty", "com.mitchellh.ghostty",
            "Alacritty", "org.wezfurlong.wezterm", "org.kde.konsole", "org.gnome.Terminal", "gnome-terminal-server",
            "org.gnome.Ptyxis", "org.gnome.Console", "kgx", "XTerm", "URxvt", "st-256color", "Tilix", "xfce4-terminal",
            "com.system76.CosmicTerm", "dev.warp.Warp", "warp-terminal", "com.raggesilver.BlackBox",
            "terminator", "st", "zutty", "stjerm", "putty", "asbru-cm", "cool-retro-term", "xdg-terminal-exec", "terminal",
            "pterm", "wterm", "kterm", "termit", "com.gexperts.Terminix", "termius-app", "electerm", "WindTerm",
        ] {
            assert!(is_terminal(name), "{name}");
        }
        for name in [
            "", "firefox", "google-chrome", "lume-files", "lume-edit", "lume-calc", "asterly-pyxis", "org.gnome.TextEditor", "steam", "footage",
            "com.mattermost.Desktop", "Mattermost", "app.drey.Warp", "com.st.stm32cubeprog", "com.example.console-games", "determined", "intermittent",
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
            "sublime_text", "lm-studio",
        ] {
            assert!(commands_agents(name), "{name}");
        }
        for name in ["", "firefox", "google-chrome", "asterly-graphee", "lume-files", "lume-edit", "steam", "org.gnome.TextEditor", "zoom", "app.drey.Warp"] {
            assert!(!commands_agents(name), "{name}");
        }
    }

    #[test]
    fn knows_where_it_could_reach_its_own_settings() {
        for name in [
            "org.lumeos.Files", "org.lumeos.Files.Chooser", "lume-files", "org.gnome.Nautilus", "org.kde.dolphin",
            "dolphin", "Thunar", "nemo", "pcmanfm-qt", "com.system76.CosmicFiles", "xdg-desktop-portal-gtk", "caja",
            "com.gr08.Files", "com.gr08.Files.Chooser", "gr08-files", "xdg-desktop-portal-cosmic",
        ] {
            assert!(manages_files(name), "{name}");
        }
        for name in ["", "firefox", "lume-edit", "org.lumeos.Edit", "org.lumeos.Settings", "lume-settings", "steam", "asterly-graphee", "profiles"] {
            assert!(!manages_files(name), "{name}");
        }
        assert!(is_own_window("org.lumeos.Dive") && is_own_window("lume-dived") && !is_own_window("org.lumeos.Files"));
        // what the user reads names no file and no folder
        for said in [FILES_OFF, SETTINGS_OFF, DIALOGS_OFF] {
            assert!(!["/", ".json", "config", "lumeos"].iter().any(|part| said.contains(part)), "{said}");
        }
        for text in ["dive.json - Lume Edit", "● Dive.JSON", "~/.config/lumeos", "/home/x/.config/lumeos/dive.json"] {
            assert!(names_settings(text), "{text}");
        }
        assert!(!names_settings("LumeOS - Mozilla Firefox") && !names_settings("drive.json.txt"));
    }

    #[test]
    fn knows_the_keys_that_open_save_and_paste() {
        let keys = |keys: &str| keys.split(' ').map(String::from).collect::<Vec<_>>();
        for combo in ["ctrl s", "ctrl+s", "Control_L Shift_L S", "ctrl shift s", "ctrl o", "ctrl v", "shift Insert", "XF86Save", "super v"] {
            assert!(handles_files(&keys(combo)), "{combo}");
        }
        for combo in ["s", "shift s", "ctrl a", "ctrl c", "ctrl t", "Return", "Insert", "ctrl z", "alt v"] {
            assert!(!handles_files(&keys(combo)), "{combo}");
        }
        assert!(names_files(" FILE:///home") && !names_files("profile: x"));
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
