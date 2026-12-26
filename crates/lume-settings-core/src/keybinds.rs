//! Settings → Shortcuts: read-only parser for ~/.config/hypr/config/keybinds.lua
//! and opening the file in the user's default editor (`xdg-open`).

use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bind {
    pub keys: String,
    pub action: String,
    pub flags: String,
    pub repeating: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindGroup {
    pub title: String,
    pub binds: Vec<Bind>,
}

pub fn path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/hypr/config/keybinds.lua")
}

/// Between two shortcuts of one action, in [`Bind::keys`].
pub const OR: &str = " or ";

/// What `lume-comp`'s shortcuts depend on that is not `lume-comp`'s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Here {
    /// Super+Tab opens the Desktop Overview, not the switcher.
    pub super_tab_overview: bool,
    pub plume: bool,
    pub dive: bool,
}

impl Here {
    /// This user's.
    pub fn now() -> Here {
        let store = Store::open(crate::store::default_path());
        Here {
            super_tab_overview: store.get("super_tab_action").and_then(|v| v.as_str()) == Some("overview"),
            plume: installed("plume"),
            dive: installed("lume-dive"),
        }
    }
}

/// Whether `lume-comp` would find the program: in `~/.local/bin`, or on the
/// path.
fn installed(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    home.into_iter().chain(std::env::split_paths(&path)).any(|dir| {
        std::fs::metadata(dir.join(program)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// Native `lume-comp` default keyboard shortcuts (matching `lume-comp/src/lume/keybinds.rs`).
pub fn lume_comp_defaults() -> Vec<BindGroup> {
    lume_comp_binds(Here::default())
}

/// The shortcuts of `lume-comp`, each action once with all its keys.
pub fn lume_comp_binds(here: Here) -> Vec<BindGroup> {
    let bind = |keys: &str, action: &str, repeating: bool| Bind {
        keys: keys.to_string(),
        action: action.to_string(),
        flags: if repeating { "repeating = true".to_string() } else { String::new() },
        repeating,
    };
    let mut groups = vec![
        BindGroup {
            title: "WINDOW MANAGEMENT".to_string(),
            binds: vec![
                bind("Super + Q or Alt + F4", "Close focused window", false),
                bind("Super + R", "Toggle maximize", false),
                bind("Super + M", "Minimize focused window", false),
                bind("Super + F", "Toggle fullscreen", false),
                bind("Super + T or Super + Alt + Space", "Toggle floating window", false),
                bind("Super + V", "Toggle split orientation", false),
                bind("Super + Alt + T", "Toggle auto-tiling", false),
                bind("Super + Y", "Pin window on all workspaces", false),
                bind("Super + U", "Toggle window tabs (stack)", false),
                bind("Super + Alt + J / L", "Previous / next tab in stack", false),
                bind("Super + I / J / K / L or Super + Arrows", "Focus window (up / left / down / right)", false),
                bind("Super + Shift + I / J / K / L or Super + Shift + Arrows", "Move window (up / left / down / right), past the edge to the next display", true),
                bind("Super + - / +", "Resize window height (shrink / grow)", true),
                bind("Super + Shift + - / +", "Resize window width (shrink / grow)", true),
                bind("Alt + Space", "Open window actions menu", false),
                bind("Alt + Tab", "Focus next window", false),
                bind("Alt + Shift + Tab", "Focus previous window", false),
                bind("Super + Shift + M", "Show minimized windows", false),
            ],
        },
        BindGroup {
            title: "WORKSPACES".to_string(),
            binds: vec![
                bind("Super + 1..9", "Switch to workspace", false),
                bind("Super + Shift + 1..9", "Move window to workspace (follow)", false),
                bind("Super + Alt + 1..9", "Move window to workspace (stay)", false),
                bind(
                    "Super + Ctrl + Left / Right",
                    "Switch to previous / next workspace (also Up / Down with a vertical layout; around with wraparound along the layout)",
                    false,
                ),
                bind("Super + Ctrl + Shift + Left / Right", "Move window to previous / next workspace", false),
            ],
        },
        BindGroup {
            title: "APPLICATIONS & SHELL".to_string(),
            binds: vec![
                bind("Super + Space", "Toggle Launcher", false),
                bind("Super + G", "Toggle Launchpad", false),
                bind("Super + Return", "Open Terminal", false),
                bind("Super + Shift + Return", "Open Terminal (tmux)", false),
                bind("Super + Shift + F", "Open tmux sessionizer", false),
                bind("Super + E", "Open Files", false),
                bind("Super + C", "Open Calculator", false),
                bind("Super + Alt + ,", "Open Settings", false),
                bind("Super + ,", "Toggle Voice Dictation", false),
                bind("Super + .", "Toggle Emoji Picker", false),
                bind("Super + N", "Toggle Notifications", false),
                bind("Super + X", "Power Menu", false),
                bind("Super + B", "Display Mode", false),
                bind("Super + W", "Toggle focused window opaque", false),
                bind("Super + Shift + V", "Toggle Clipboard History", false),
                bind("Super + Shift + T", "Toggle Light / Dark Theme", false),
                bind("Super + Shift + Escape", "Open btop", false),
                bind("Ctrl + Shift + Escape", "Toggle System Monitor", false),
                bind("Super + Alt + F", "Toggle FPS Monitor", false),
                bind("Super + Alt + K", "Cast Screen", false),
                bind("Super + Alt + P", "Open Pyxis", false),
                bind("Super + Alt + M", "Mirror phone screen", false),
                bind("Super + Shift + N", "Lock session", false),
                bind("Super + Shift + E", "Exit LumeOS session", false),
            ],
        },
        BindGroup {
            title: "UTILITIES".to_string(),
            binds: vec![
                bind("Super + Shift + S or Print", "Screenshot (region)", false),
                bind("Super + Shift + X", "Annotate screenshot", false),
                bind("Super + Ctrl + S", "Annotate clipboard image", false),
                bind("Super + Alt + S", "OCR text from region", false),
                bind("Super + Shift + C", "Color picker", false),
                bind("Super + Shift + G", "Record screen region", false),
                bind("Super + H", "Click with the keyboard: labels", false),
                bind("Super + Shift + H", "Click with the keyboard: grid", false),
                bind("Super + Alt + H", "Move the pointer with the keyboard", false),
                bind("Super + Alt + -", "Zoom out", true),
                bind("Super + Alt + +", "Zoom in", true),
            ],
        },
        BindGroup {
            title: "HARDWARE CONTROLS".to_string(),
            binds: vec![
                bind("XF86AudioRaiseVolume", "Volume up", true),
                bind("XF86AudioLowerVolume", "Volume down", true),
                bind("XF86AudioMute", "Mute audio", false),
                bind("XF86AudioMicMute", "Mute microphone", false),
                bind("XF86MonBrightnessUp", "Brightness up", true),
                bind("XF86MonBrightnessDown", "Brightness down", true),
                bind("XF86AudioPlay", "Play / pause media", false),
                bind("XF86AudioNext", "Next media track", false),
                bind("XF86AudioPrev", "Previous media track", false),
            ],
        },
    ];
    let overview = "Toggle Desktop Overview";
    let mut to = |title: &str, binds: Vec<Bind>| {
        if let Some(g) = groups.iter_mut().find(|g| g.title == title) {
            g.binds.extend(binds);
        }
    };
    to(
        "WORKSPACES",
        if here.super_tab_overview {
            vec![bind("Super + Tab or Super + Shift + Tab or Super + Alt + O", overview, false)]
        } else {
            vec![
                bind("Super + Tab", "Switch windows", false),
                bind("Super + Shift + Tab", "Switch windows, backwards", false),
                bind("Super + Alt + O", overview, false),
            ]
        },
    );
    if here.plume {
        to(
            "APPLICATIONS & SHELL",
            vec![
                bind("Super + Shift + Space", "Show or hide Plume", false),
                bind("Super + Alt + A", "Plume: What should I say?", false),
                bind("Super + Alt + E", "Plume: Explain screen", false),
                bind("Super + Alt + G", "Plume: Ghost mode (clicks pass through)", false),
                bind("Super + Alt + R", "Plume: Start or stop listening", false),
            ],
        );
    }
    if here.dive {
        to("APPLICATIONS & SHELL", vec![bind("Super + Alt + D", "Toggle Dive", false), bind("Super + Alt + V", "Talk to Dive", false)]);
    }
    groups
}

/// Reads shortcuts for the active compositor: native `lume-comp` defaults on
/// `lume-comp`, or `~/.config/hypr/config/keybinds.lua` on Hyprland.
pub fn read() -> Vec<BindGroup> {
    if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp {
        return lume_comp_binds(Here::now());
    }
    std::fs::read_to_string(path()).map(|raw| parse(&raw)).unwrap_or_default()
}

/// Opens `~/.config/hypr/config/keybinds.lua` with `xdg-open`, as the QML does.
pub fn open_in_editor() -> std::io::Result<()> {
    let p = path();
    if lume_wm::lume_comp::try_exec_command("xdg-open", [p.as_os_str()]).handled() { return Ok(()); }
    let status = Command::new("xdg-open")
        .arg(p)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() { Ok(()) } else { Err(std::io::Error::other(format!("xdg-open: {status}"))) }
}

/// Human-readable label for an `hl.dsp.<action>` dispatcher name.
pub fn pretty_action(action: &str) -> String {
    if action == "exec_cmd" {
        return "run command".to_string();
    }
    let mut parts = action.split('.');
    if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) {
        return format!("{} {a}", b.replace('_', " "));
    }
    action.replace('_', " ")
}

/// Parses `keybinds.lua` into groups of binds (matching ShortcutsPage.qml).
pub fn parse(raw: &str) -> Vec<BindGroup> {
    let mut groups: Vec<BindGroup> = Vec::new();
    for line in raw.lines() {
        if let Some(title) = parse_section_header(line) {
            groups.push(BindGroup { title: title.to_string(), binds: Vec::new() });
            continue;
        }
        if line.trim_start().starts_with("--") {
            continue;
        }

        // Action is either an `hl.dsp.*` dispatcher or the bind's own
        // `description = "..."` option. Function binds without a description
        // have nothing to show and are skipped.
        let Some((raw_keys, dsp)) = parse_bind_call(line) else { continue };
        let desc = parse_description(line);
        let action = match (desc, dsp) {
            (Some(d), _) => d.to_string(),
            (None, Some(d)) => pretty_action(d),
            (None, None) => continue,
        };

        if groups.is_empty() {
            groups.push(BindGroup { title: "Other".to_string(), binds: Vec::new() });
        }

        let keys = format_keys(raw_keys);
        let flags = parse_flags(line);
        let repeating = flags.contains("repeating");

        groups.last_mut().unwrap().binds.push(Bind { keys, action, flags, repeating });
    }
    groups
}

/// Filters non-empty groups by case-insensitive substring match on keys or action.
pub fn filter<'a>(groups: &'a [BindGroup], query: &str) -> Vec<(&'a str, Vec<&'a Bind>)> {
    let q = query.trim().to_lowercase();
    let mut out = Vec::new();
    for g in groups {
        if g.binds.is_empty() {
            continue;
        }
        let binds: Vec<&Bind> = if q.is_empty() {
            g.binds.iter().collect()
        } else {
            g.binds
                .iter()
                .filter(|b| b.keys.to_lowercase().contains(&q) || b.action.to_lowercase().contains(&q))
                .collect()
        };
        if !binds.is_empty() {
            out.push((g.title.as_str(), binds));
        }
    }
    out
}

/// Matches `^[-]{2,}\s+([A-Za-z].*?)\s+[-]{2,}\s*$`.
fn parse_section_header(line: &str) -> Option<&str> {
    let s = line.trim_end();
    let lead = s.bytes().take_while(|&b| b == b'-').count();
    let trail = s.bytes().rev().take_while(|&b| b == b'-').count();
    if lead < 2 || trail < 2 || lead + trail >= s.len() {
        return None;
    }
    let middle = &s[lead..s.len() - trail];
    if !middle.starts_with(char::is_whitespace) || !middle.ends_with(char::is_whitespace) {
        return None;
    }
    let title = middle.trim();
    if title.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()) { Some(title) } else { None }
}

/// Matches `hl\.bind\(\s*(.+?),\s*(?:hl\.dsp\.([a-zA-Z_][\w.]*))?`.
fn parse_bind_call(line: &str) -> Option<(&str, Option<&str>)> {
    let idx = line.find("hl.bind(")?;
    let after = line[idx + "hl.bind(".len()..].trim_start();
    // Lazy `.+?` requires at least one character before the comma.
    let first_char_len = after.chars().next()?.len_utf8();
    let comma = first_char_len + after[first_char_len..].find(',')?;
    let keys = &after[..comma];
    let rest = after[comma + 1..].trim_start();
    let dsp = rest.strip_prefix("hl.dsp.").and_then(|s| {
        let mut bytes = s.bytes();
        let first = bytes.next()?;
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return None;
        }
        let len = 1 + bytes.take_while(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.').count();
        Some(&s[..len])
    });
    Some((keys, dsp))
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Finds the byte range and value of the first `\bdesc(?:ription)?\s*=\s*"([^"]*)"`.
fn find_description(s: &str) -> Option<(usize, usize, &str)> {
    let bytes = s.as_bytes();
    let mut pos = 0;
    while let Some(rel) = s[pos..].find("desc") {
        let start = pos + rel;
        let word_before = start > 0 && is_word_byte(bytes[start - 1]);
        pos = start + 4;
        if word_before {
            continue;
        }
        let mut cur = start + 4;
        if s[cur..].starts_with("ription") {
            cur += "ription".len();
        }
        let ws1 = s[cur..].len() - s[cur..].trim_start().len();
        cur += ws1;
        if !s[cur..].starts_with('=') {
            continue;
        }
        cur += 1;
        let ws2 = s[cur..].len() - s[cur..].trim_start().len();
        cur += ws2;
        if !s[cur..].starts_with('"') {
            continue;
        }
        cur += 1;
        let Some(end_rel) = s[cur..].find('"') else { continue };
        let val = &s[cur..cur + end_rel];
        return Some((start, cur + end_rel + 1, val));
    }
    None
}

fn parse_description(line: &str) -> Option<&str> {
    find_description(line).map(|(_, _, val)| val)
}

/// Matches `,\s*\{\s*([^}]*)\s*\}\s*\)\s*$` and strips `desc(?:ription)? = "..."`.
fn parse_flags(line: &str) -> String {
    let s = line.trim_end();
    let Some(s) = s.strip_suffix(')') else { return String::new() };
    let s = s.trim_end();
    let Some(s) = s.strip_suffix('}') else { return String::new() };
    let Some(open) = s.rfind('{') else { return String::new() };
    let inner = &s[open + 1..];
    if inner.contains('}') {
        return String::new();
    }
    if !s[..open].trim_end().ends_with(',') {
        return String::new();
    }

    let inner = inner.trim();
    let stripped = match find_description(inner) {
        Some((mut start, end, _)) => {
            // Match optional `,?\s*` preceding `desc(?:ription)?`.
            let prefix = inner[..start].trim_end();
            if let Some(before_comma) = prefix.strip_suffix(',') {
                start = before_comma.len();
            } else {
                start = prefix.len();
            }
            let mut out = String::with_capacity(inner.len());
            out.push_str(&inner[..start]);
            out.push_str(&inner[end..]);
            out
        }
        None => inner.to_string(),
    };

    let t = stripped.trim_start();
    let t = t.strip_prefix(',').unwrap_or(t);
    t.trim().to_string()
}

fn replace_whole_word(s: &str, needle: &str, replacement: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    let mut pos = 0;
    while let Some(rel) = s[pos..].find(needle) {
        let start = pos + rel;
        let end = start + needle.len();
        let before_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        let after_ok = end == bytes.len() || !is_word_byte(bytes[end]);
        if before_ok && after_ok {
            out.push_str(&s[last..start]);
            out.push_str(replacement);
            last = end;
            pos = end;
        } else {
            pos = start + 1;
        }
    }
    out.push_str(&s[last..]);
    out
}

/// Normalizes a Lua keybind expression into a display string (matches ShortcutsPage.qml).
fn format_keys(raw: &str) -> String {
    let s = raw.replace("mainMod", "SUPER");

    // Strip Lua concatenation `..` and any following whitespace.
    let mut no_concat = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(i) = rest.find("..") {
        no_concat.push_str(&rest[..i]);
        rest = rest[i + 2..].trim_start();
    }
    no_concat.push_str(rest);

    // Strip quotes and normalize `+` spacing.
    let mut plus_norm = String::with_capacity(no_concat.len());
    let mut chars = no_concat.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' || c == '\'' {
            continue;
        }
        if c == '+' {
            while plus_norm.ends_with(char::is_whitespace) {
                plus_norm.pop();
            }
            plus_norm.push_str(" + ");
            while chars.peek().is_some_and(|ch| ch.is_whitespace()) {
                chars.next();
            }
        } else {
            plus_norm.push(c);
        }
    }

    // Collapse runs of whitespace and trim.
    let collapsed = plus_norm.split_whitespace().collect::<Vec<_>>().join(" ");

    let s = replace_whole_word(&collapsed, "SUPER", "Super");
    let s = replace_whole_word(&s, "SHIFT", "Shift");
    let s = replace_whole_word(&s, "ALT", "Alt");
    let s = replace_whole_word(&s, "CONTROL", "Ctrl");
    replace_whole_word(&s, "key", "1..0")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"local mainMod = "SUPER"
local launchPrefix = ""

---------------------------
---- WINDOW MANAGEMENT ----
---------------------------

hl.bind(mainMod .. " + Escape",      hl.dsp.exec_cmd("hyprctl kill"))
hl.bind(mainMod .. " + Q",           hl.dsp.window.close())
hl.bind(mainMod .. " + ALT + Space", FloatToggle) -- skipped: function without description
hl.bind(mainMod .. " + Y",           Pinned.toggle, { description = "Pin window on every workspace" })
hl.bind(mainMod .. " + D",           hl.dsp.window.fullscreen({ mode = 1 }))
-- hl.bind(mainMod .. " + ALT + C",  hl.dsp.exec_cmd("sessionMenu toggle"))
hl.bind("ALT + Tab",                 hl.dsp.global("lume:switcher-next"), { description = "Window switcher (hold Alt, Tab steps)" })
hl.bind("ALT + Alt_L",               hl.dsp.global("lume:switcher-commit"), { release = true, transparent = true, description = "Window switcher: switch on Alt release" })
hl.bind(mainMod .. " + SHIFT + Up",  FocusRaise.move("u"), { repeating = true, description = "Move window up (floating: step)" })
hl.bind(mainMod .. " + O",           hl.dsp.window.resize({ x = 0, y = -20, relative = true }), { repeating = true })
hl.bind(mainMod .. " + CONTROL + SHIFT + J", hl.dsp.window.move({ into_group = "l" }))

---------------------------
---- HARDWARE CONTROLS ----
---------------------------

hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("wpctl set-volume -l 1 @DEFAULT_AUDIO_SINK@ 5%+"), { locked = true, repeating = true })
hl.bind("XF86AudioPlay",        hl.dsp.exec_cmd("media-key play"), { locked = true })

--------------------
---- WORKSPACES ----
--------------------

for i = 1, 10 do
    local key = i % 10
    hl.bind(mainMod .. " + " .. key,         hl.dsp.focus({ workspace = i }))
    hl.bind(mainMod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i, follow = true }))
    hl.bind(mainMod .. " + CONTROL + " .. key, within(hl.dsp.focus({ workspace = i + 10 })))
end
hl.bind(mainMod .. " + A", hl.dsp.workspace.toggle_special())

-----------------------
---- NOTIFICATIONS ----
-----------------------

hl.bind(mainMod .. " + N", hl.dsp.global("lume:notifcenter-toggle")) -- trailing comment
hl.bind("SUPER + SHIFT + D", function() IILITE.toggle_link() end)
hl.bind("switch:on:Lid Switch", hl.dsp.dpms({ action = "off", monitor = "eDP-1" }), { locked = true })
"#;

    #[test]
    fn parses_real_keybinds_format() {
        let groups = parse(SAMPLE);
        let titles: Vec<&str> = groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, ["WINDOW MANAGEMENT", "HARDWARE CONTROLS", "WORKSPACES", "NOTIFICATIONS"]);

        let wm = &groups[0].binds;
        assert_eq!(wm.len(), 9);
        assert_eq!(
            wm[0],
            Bind { keys: "Super + Escape".into(), action: "run command".into(), flags: String::new(), repeating: false }
        );
        assert_eq!(wm[1].keys, "Super + Q");
        assert_eq!(wm[1].action, "close window");
        assert_eq!(wm[2].keys, "Super + Y");
        assert_eq!(wm[2].action, "Pin window on every workspace");
        assert_eq!(wm[2].flags, "");
        assert!(!wm[2].repeating);
        assert_eq!(wm[3].keys, "Super + D");
        assert_eq!(wm[3].action, "fullscreen window");
        assert_eq!(wm[4].keys, "Alt + Tab");
        assert_eq!(wm[4].action, "Window switcher (hold Alt, Tab steps)");
        assert_eq!(wm[5].keys, "Alt + Alt_L");
        assert_eq!(wm[5].flags, "release = true, transparent = true");
        assert!(!wm[5].repeating);
        assert_eq!(wm[6].keys, "Super + Shift + Up");
        assert_eq!(wm[6].action, "Move window up (floating: step)");
        assert_eq!(wm[6].flags, "repeating = true");
        assert!(wm[6].repeating);
        assert_eq!(wm[7].keys, "Super + O");
        assert_eq!(wm[7].action, "resize window");
        assert!(wm[7].repeating);
        assert_eq!(wm[8].keys, "Super + Ctrl + Shift + J");
        assert_eq!(wm[8].action, "move window");

        let hw = &groups[1].binds;
        assert_eq!(hw.len(), 2);
        assert!(hw[0].repeating);
        assert_eq!(hw[0].flags, "locked = true, repeating = true");
        assert!(!hw[1].repeating);
        assert_eq!(hw[1].flags, "locked = true");

        let ws = &groups[2].binds;
        assert_eq!(ws.len(), 3);
        assert_eq!(ws[0].keys, "Super + 1..0");
        assert_eq!(ws[0].action, "focus");
        assert_eq!(ws[1].keys, "Super + Shift + 1..0");
        assert_eq!(ws[1].action, "move window");
        assert_eq!(ws[2].keys, "Super + A");
        assert_eq!(ws[2].action, "toggle special workspace");

        let notif = &groups[3].binds;
        assert_eq!(notif.len(), 2);
        assert_eq!(notif[0].keys, "Super + N");
        assert_eq!(notif[0].action, "global");
        assert_eq!(notif[1].keys, "switch:on:Lid Switch");
        assert_eq!(notif[1].action, "dpms");
        assert!(!notif[1].repeating);
    }

    #[test]
    fn fallback_group_and_desc_edge_cases() {
        let src = r#"
hl.bind("SUPER + K", CustomFn, { desc = "non-repeating action" })
hl.bind("SUPER + J", CustomFn, { description = "desc first", repeating = true })
---- EMPTY SECTION ----
-- nothing here
"#;
        let groups = parse(src);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].title, "Other");
        assert_eq!(groups[0].binds.len(), 2);
        assert_eq!(groups[0].binds[0].action, "non-repeating action");
        assert_eq!(groups[0].binds[0].flags, "");
        assert!(!groups[0].binds[0].repeating);
        assert_eq!(groups[0].binds[1].action, "desc first");
        assert_eq!(groups[0].binds[1].flags, "repeating = true");
        assert!(groups[0].binds[1].repeating);
        assert!(groups[1].binds.is_empty());

        // Empty sections are omitted by filter.
        let filtered = filter(&groups, "");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "Other");
    }

    #[test]
    fn filters_by_keys_and_action_case_insensitively() {
        let groups = parse(SAMPLE);
        let by_key = filter(&groups, "xf86audio");
        assert_eq!(by_key.len(), 1);
        assert_eq!(by_key[0].0, "HARDWARE CONTROLS");
        assert_eq!(by_key[0].1.len(), 2);

        let by_action = filter(&groups, "SPECIAL");
        assert_eq!(by_action.len(), 1);
        assert_eq!(by_action[0].0, "WORKSPACES");
        assert_eq!(by_action[0].1.len(), 1);
        assert_eq!(by_action[0].1[0].keys, "Super + A");

        assert!(filter(&groups, "definitely-not-a-bind").is_empty());
    }

    #[test]
    fn pretty_action_formatting() {
        assert_eq!(pretty_action("exec_cmd"), "run command");
        assert_eq!(pretty_action("window.close"), "close window");
        assert_eq!(pretty_action("workspace.toggle_special"), "toggle special workspace");
        assert_eq!(pretty_action("global"), "global");
    }

    #[test]
    fn lume_comp_defaults_are_populated() {
        let groups = lume_comp_defaults();
        assert_eq!(groups.len(), 5);
        assert!(groups.iter().all(|g| !g.binds.is_empty()));
        assert!(groups.iter().any(|g| g.binds.iter().any(|b| b.keys == "Super + Space")));
        let mut actions = std::collections::HashSet::new();
        let mut keys = std::collections::HashSet::new();
        for b in groups.iter().flat_map(|g| &g.binds) {
            assert!(actions.insert(b.action.to_lowercase()), "duplicate action: {}", b.action);
            assert!(keys.insert(b.keys.to_lowercase()), "duplicate keys: {}", b.keys);
        }
    }

    /// The combinations of a line as `lume-comp` writes them. Not those it has as a family (arrows, digits, Tab).
    fn as_lume_comp(keys: &str) -> Vec<String> {
        let mut all = Vec::new();
        for one in keys.split(" or ") {
            let (mods, last) = one.rsplit_once(" + ").map_or(("", one), |(mods, last)| (mods, last));
            let last = last.replace(" / ", "/");
            if last.contains("..") || ["Arrows", "Left/Right", "Tab", "-/+", "I/J/K/L"].contains(&last.as_str()) {
                continue;
            }
            for key in last.split('/').filter(|key| !key.is_empty()) {
                let key = match key {
                    "," => "Comma",
                    "." => "Period",
                    "-" => "Minus",
                    "+" => "Equal",
                    key => key,
                };
                all.push(if mods.is_empty() { key.to_string() } else { format!("{}+{key}", mods.replace(' ', "")) });
            }
        }
        all
    }

    /// Every shortcut shown is one that the lume-comp of `LUME_COMP_DIR` has. Without that nothing is compared.
    #[test]
    fn what_is_shown_is_what_lume_comp_has() {
        assert_eq!(as_lume_comp("Super + Alt + J / L"), ["Super+Alt+J", "Super+Alt+L"]);
        assert!(as_lume_comp("Super + I / J / K / L or Super + - / +").is_empty());
        assert_eq!(as_lume_comp("Super + Alt + +"), ["Super+Alt+Equal"]);
        let Some(dir) = std::env::var_os("LUME_COMP_DIR") else {
            eprintln!("Skipping: no LUME_COMP_DIR, nothing compared");
            return;
        };
        let file = std::path::Path::new(&dir).join("src/lume/shortcuts.rs");
        let source = std::fs::read_to_string(&file).unwrap();
        let start = source.find("pub static TABLE").expect("the table");
        let table = &source[start..start + source[start..].find("\n];").expect("its end")];
        let groups = lume_comp_binds(Here { super_tab_overview: false, plume: true, dive: true });
        let shown = groups.iter().flat_map(|group| &group.binds).flat_map(|bind| as_lume_comp(&bind.keys).into_iter().map(|keys| (keys, bind.action.clone())));
        let shown = shown.collect::<Vec<_>>();
        assert!(shown.len() > 40, "{}", shown.len());
        let missing = shown.iter().filter(|(keys, _)| !table.contains(&format!("\"{keys}\""))).collect::<Vec<_>>();
        assert!(missing.is_empty(), "lume-comp has none of {missing:?}");
    }

    #[test]
    fn lume_comp_binds_follow_what_is_here() {
        for n in 0..8 {
            let here = Here { super_tab_overview: n & 1 != 0, plume: n & 2 != 0, dive: n & 4 != 0 };
            let binds: Vec<Bind> = lume_comp_binds(here).into_iter().flat_map(|g| g.binds).collect();
            // No key does two things, and no action is told twice.
            let mut keys = std::collections::HashSet::new();
            let mut actions = std::collections::HashSet::new();
            for b in &binds {
                assert!(actions.insert(b.action.as_str()), "duplicate action: {}", b.action);
                for k in b.keys.split(OR) {
                    assert!(keys.insert(k), "duplicate keys: {k}");
                }
            }
            let does = |keys: &str| binds.iter().find(|b| b.keys.split(OR).any(|k| k == keys)).map(|b| b.action.as_str());
            let overview = Some("Toggle Desktop Overview");
            assert_eq!(does("Super + Alt + O"), overview);
            assert_eq!(does("Super + Tab"), if here.super_tab_overview { overview } else { Some("Switch windows") });
            assert_eq!(does("Super + Shift + Space").is_some(), here.plume);
            assert_eq!(does("Super + Alt + D").is_some(), here.dive);
        }
    }

    #[test]
    fn lume_comp_maximizes_on_super_r_and_leaves_super_d_free() {
        // lume-comp's match_key: Super+R toggles maximize; Super+D does nothing.
        let binds: Vec<Bind> = lume_comp_defaults().into_iter().flat_map(|g| g.binds).collect();
        let keys_of = |action: &str| binds.iter().find(|b| b.action == action).map(|b| b.keys.as_str());
        assert_eq!(keys_of("Toggle maximize"), Some("Super + R"));
        assert!(binds.iter().all(|b| b.keys != "Super + D"));
    }

    #[test]
    fn lume_comp_resizes_on_plus_and_minus() {
        // lume-comp's match_key: Super + -/+ for the height, with Shift for the width; O and P are free.
        let binds: Vec<Bind> = lume_comp_defaults().into_iter().flat_map(|g| g.binds).collect();
        let keys_of = |action: &str| binds.iter().find(|b| b.action == action).map(|b| b.keys.as_str());
        assert_eq!(keys_of("Resize window height (shrink / grow)"), Some("Super + - / +"));
        assert_eq!(keys_of("Resize window width (shrink / grow)"), Some("Super + Shift + - / +"));
        assert!(binds.iter().filter(|b| b.keys.contains("- / +")).all(|b| b.repeating));
        assert!(binds.iter().all(|b| !b.keys.contains("O / P")));
    }
}
