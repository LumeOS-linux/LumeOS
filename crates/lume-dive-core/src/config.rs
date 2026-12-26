// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent configuration for Lume Dive (100% subscription-only AI backends).

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use lume_wm::DiveMode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::paths::config_path;
use crate::safety::default_blocked_app_ids;

/// Which text about what goes to the AI the window shows. A text that tells of more gets a higher one, and the user is asked again.
pub const TOLD: u32 = 1;

/// Who listens, talks and decides what to do on screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProvider {
    /// Eleven Realtime: one model hears, answers in its own voice and acts with tools.
    ElevenRealtime,
    /// ElevenLabs Scribe only writes down what was said; Claude decides every step and Dive does
    /// it; the last word is spoken by ElevenLabs TTS when "Voice reply" is on. The OpenAI modes read
    /// as this one, so an older `dive.json` still loads.
    #[default]
    #[serde(alias = "open_ai_br", alias = "open_ai_live")]
    ElevenLabs,
}

impl VoiceProvider {
    pub const fn label(self) -> &'static str {
        match self {
            Self::ElevenRealtime => "Eleven Realtime",
            Self::ElevenLabs => "Scribe + Claude",
        }
    }
}

/// Eleven Realtime models, the default first. Mini acts about 0.5 s after the user stops talking;
/// Max always says what it is about to do first, 3.5 to 4 s before its first action.
pub const REALTIME_MODELS: &[(&str, &str)] =
    &[("Mini", "eleven_realtime_v1_mini"), ("Max", "eleven_realtime_v1_max")];

/// Why Gemini does not answer (`lume-dived/src/model_cli.rs`), for the user.
pub const GEMINI_OFF: &str = "Gemini is off: it can't be kept from running commands on your computer. Claude answers.";

/// Subscription-backed AI engine driven persistently over `stream-json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiveEngine {
    /// Google AI subscription via local `agy` CLI.
    Gemini,
    /// Claude subscription via local `claude` CLI (default).
    #[default]
    Claude,
}

impl DiveEngine {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Gemini => "Gemini",
            Self::Claude => "Claude",
        }
    }

    pub const fn cli_binary(self) -> &'static str {
        match self {
            Self::Gemini => "agy",
            Self::Claude => "claude",
        }
    }

    /// The engine that answers when this one is chosen, and what to tell the user when it is
    /// another one. The choice itself stays as it was saved.
    pub const fn answering(self) -> (Self, Option<&'static str>) {
        match self {
            Self::Gemini => (Self::Claude, Some(GEMINI_OFF)),
            Self::Claude => (Self::Claude, None),
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::Gemini => Self::Claude,
            Self::Claude => Self::Gemini,
        }
    }
}

/// User-defined spoken app alias (e.g. "graphee, grafi" -> "asterly-graphee").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppAlias {
    /// Comma-separated spoken / written names (case-insensitive), e.g. `"graphee, grafi"`.
    pub spoken: String,
    /// Executable or app command to launch, e.g. `"asterly-graphee"`.
    pub command: String,
}

pub fn default_app_aliases() -> Vec<AppAlias> {
    vec![
        AppAlias {
            spoken: "graphee, grafi, graphi, grafe".into(),
            command: "asterly-graphee".into(),
        },
        AppAlias {
            spoken: "pyxis, pixis, píxis".into(),
            command: "asterly-pyxis".into(),
        },
    ]
}

/// The version of what keeps the Dive safe: what it may do, and what stops it. Raise it by hand when
/// that changes, never with the version of the package: the user's yes is to one of these, so after
/// a raise the Dive comes up off and they decide again.
pub const SAFETY_VERSION: u32 = 1;

/// User configuration stored at `~/.config/lumeos/dive.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveConfig {
    /// When the direct Dive asks before it acts.
    #[serde(default, deserialize_with = "asks_or_strictest")]
    pub asks: Asks,
    #[serde(default)]
    pub engine: DiveEngine,
    #[serde(default = "default_mode")]
    pub default_mode: DiveMode,
    /// Optional explicit fast model for Tier 1 direct actions on Gemini (`agy --model`).
    #[serde(default = "default_gemini_model", skip_serializing_if = "Option::is_none")]
    pub gemini_model: Option<String>,
    /// Optional explicit smart model for Tier 2 complex planning on Gemini (`agy --model`).
    #[serde(default = "default_gemini_smart_model", skip_serializing_if = "Option::is_none")]
    pub gemini_smart_model: Option<String>,
    /// Optional explicit fast model for Tier 1 direct actions on Claude (`claude --model`).
    #[serde(default = "default_claude_fast_model", skip_serializing_if = "Option::is_none")]
    pub claude_model: Option<String>,
    /// Optional explicit smart model for Tier 2 complex planning on Claude (`claude --model`).
    #[serde(default = "default_claude_smart_model", skip_serializing_if = "Option::is_none")]
    pub claude_smart_model: Option<String>,
    /// Optional binary overrides if `agy`/`claude` are not on `$PATH`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agy_bin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_bin: Option<String>,
    #[serde(default = "default_effort")]
    pub effort: String,
    /// When true, `claude` loads only `lume-dive` MCP (`--strict-mcp-config`) for fast startup.
    #[serde(default = "default_strict_mcp")]
    pub strict_mcp: bool,
    #[serde(default = "default_max_capture_dim")]
    pub max_capture_dim: u32,
    #[serde(default = "default_jpeg_quality")]
    pub jpeg_quality: u8,
    #[serde(default = "default_blocked_app_ids")]
    pub blocked_app_ids: Vec<String>,
    /// Active voice provider (`eleven_realtime` or `eleven_labs`).
    #[serde(default)]
    pub voice_provider: VoiceProvider,
    /// Eleven Realtime model, one of [`REALTIME_MODELS`].
    #[serde(default = "default_realtime_model")]
    pub realtime_model: String,
    /// ISO-639-1 language code for voice transcription (`"pt"`, `"en"`, `"auto"`).
    #[serde(default = "default_voice_language")]
    pub voice_language: String,
    /// Optional PipeWire microphone node target (`None` or `"default"` = system default mic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device: Option<String>,
    /// Speak final assistant replies aloud via ElevenLabs streaming PCM TTS (`pw-play`).
    #[serde(default)]
    pub voice_reply: bool,
    /// ElevenLabs voice ID: the voice of Eleven Realtime, and of the replies in the Scribe mode
    /// (defaults to Eduardo S. PT-BR).
    #[serde(default = "default_elevenlabs_voice_id")]
    pub elevenlabs_voice_id: String,
    /// ElevenLabs TTS model ID (defaults to `eleven_v4_turbo`).
    #[serde(default = "default_elevenlabs_tts_model")]
    pub elevenlabs_tts_model: String,
    /// Custom spoken app pronunciation aliases (e.g. "graphee, grafi" -> "asterly-graphee").
    #[serde(default = "default_app_aliases")]
    pub app_aliases: Vec<AppAlias>,
    /// Let the voice model ask Claude about a picture of the focused window (`dive_look`). Without
    /// it the voice model only knows the names of buttons and links.
    #[serde(default = "yes")]
    pub share_pictures: bool,
    /// Keep those pictures next to the trace for as long as the trace is kept (14 days).
    #[serde(default = "yes")]
    pub keep_pictures: bool,
    /// The Dive is on. It comes off: only the user turns it on, in the HUD settings ("Control").
    /// Off, it reads and sends nothing (`lume-dived/src/switch.rs`), and `lume-comp` refuses it any
    /// control unless this is `true`.
    #[serde(default)]
    pub enabled: bool,
    /// The [`SAFETY_VERSION`] the user turned it on in. `enabled` counts only for that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_for: Option<u32>,
    /// The [`TOLD`] that the user read and agreed to, before the first picture of the screen went out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<u32>,
    /// The file is there and could not be read whole: the Dive stays off, and nothing is written over it.
    #[serde(skip)]
    pub unreadable: bool,
    /// No setting, and nobody sends it: a picture for a Dive that acts, which shows the private windows as well. The user reads of that
    /// before they let it act.
    #[serde(skip)]
    pub shows_all: bool,
    /// It was on in another safety version, and the user has not decided again yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off_since_update: bool,
}

/// Before what the direct Dive asks the user: to erase, to send, to buy, a line in a terminal, and what nobody can tell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Asks {
    Always,
    /// As always does, and what gives the system a command is not asked about: it is turned down, in a terminal and in whatever has one. The only
    /// one that the window has.
    #[default]
    AlwaysNeverTerminal,
    Never,
}

/// A word that nobody knows here, or no word at all, is the strictest one.
fn asks_or_strictest<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Asks, D::Error> {
    let word = serde_json::Value::deserialize(from)?;
    Ok(serde_json::from_value(word).unwrap_or_default())
}

const fn yes() -> bool {
    true
}

fn default_realtime_model() -> String {
    REALTIME_MODELS[0].1.to_string()
}

fn default_voice_language() -> String {
    "pt".to_string()
}

fn default_elevenlabs_voice_id() -> String {
    // Native Brazilian Portuguese conversational voice ("Eduardo S. - Brazilian Clear & Pro").
    "4J31DrhygVjvFsoj7BsM".to_string()
}

fn default_elevenlabs_tts_model() -> String {
    "eleven_v4_turbo".to_string()
}

const fn default_mode() -> DiveMode {
    DiveMode::Act
}

fn default_effort() -> String {
    "low".to_string()
}

fn default_gemini_model() -> Option<String> {
    Some("gemini-4-hydrogen-low".to_string())
}

fn default_gemini_smart_model() -> Option<String> {
    Some("gemini-4-neon-medium".to_string())
}

fn default_claude_fast_model() -> Option<String> {
    Some("haiku".to_string())
}

fn default_claude_smart_model() -> Option<String> {
    Some("sonnet".to_string())
}

const fn default_strict_mcp() -> bool {
    true
}

const fn default_max_capture_dim() -> u32 {
    1280
}

const fn default_jpeg_quality() -> u8 {
    78
}

impl Default for DiveConfig {
    fn default() -> Self {
        Self {
            asks: Asks::default(),
            engine: DiveEngine::default(),
            default_mode: default_mode(),
            gemini_model: default_gemini_model(),
            gemini_smart_model: default_gemini_smart_model(),
            claude_model: default_claude_fast_model(),
            claude_smart_model: default_claude_smart_model(),
            agy_bin: None,
            claude_bin: None,
            effort: default_effort(),
            strict_mcp: default_strict_mcp(),
            max_capture_dim: default_max_capture_dim(),
            jpeg_quality: default_jpeg_quality(),
            blocked_app_ids: default_blocked_app_ids(),
            voice_provider: VoiceProvider::default(),
            realtime_model: default_realtime_model(),
            voice_language: default_voice_language(),
            mic_device: None,
            voice_reply: false,
            elevenlabs_voice_id: default_elevenlabs_voice_id(),
            elevenlabs_tts_model: default_elevenlabs_tts_model(),
            app_aliases: default_app_aliases(),
            share_pictures: true,
            keep_pictures: true,
            enabled: false,
            enabled_for: None,
            told: None,
            unreadable: false,
            shows_all: false,
            off_since_update: false,
        }
    }
}

impl DiveConfig {
    /// Resolves a spoken/written app name against user-defined `app_aliases`.
    pub fn resolve_alias(&self, raw: &str) -> Option<String> {
        let needle = raw.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        for alias in &self.app_aliases {
            for token in alias.spoken.split(',') {
                if token.trim().to_ascii_lowercase() == needle {
                    let cmd = alias.command.trim();
                    if !cmd.is_empty() {
                        return Some(cmd.to_string());
                    }
                }
            }
        }
        None
    }
}

/// Discovers the user's ElevenLabs API key in memory (never persisted in `dive.json` or logged).
///
/// Checks `ELEVENLABS_API_KEY` env var first, then `elevenlabs.key` in
/// `~/.config/{lumeos,dive,plume,mt,pyxis-ai}/`.
pub fn resolve_elevenlabs_key() -> Option<String> {
    if let Ok(v) = std::env::var("ELEVENLABS_API_KEY") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let cfg_root = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(home).join(".config"));

    for dir_name in ["lumeos", "dive", "plume", "mt", "pyxis-ai"] {
        let path = cfg_root.join(dir_name).join("elevenlabs.key");
        if let Some(key) = read_key_file(&path, "ELEVENLABS_API_KEY") {
            return Some(key);
        }
    }
    None
}

fn read_key_file(path: &Path, env_var: &str) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let prefix = format!("{env_var}=");
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let val = trimmed.strip_prefix(&prefix).unwrap_or(trimmed).trim();
        let unquoted = val.trim_matches(|c| c == '"' || c == '\'').trim();
        if !unquoted.is_empty() {
            return Some(unquoted.to_string());
        }
    }
    None
}

impl DiveConfig {
    /// Loads config from `~/.config/lumeos/dive.json`, falling back to defaults if absent.
    pub fn load() -> Self {
        Self::load_from(&config_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let mut config = match stored(path) {
            // Without a mode the user saved it only looks: to act is a choice of theirs.
            Stored::Read(file, config) if !file.contains_key("default_mode") => Self { default_mode: DiveMode::Guide, ..*config },
            Stored::Read(_, config) => *config,
            Stored::Absent => Self { default_mode: DiveMode::Guide, ..Self::default() },
            Stored::Unreadable => return Self { unreadable: true, default_mode: DiveMode::Guide, ..Self::default() },
        };
        if config.enabled && config.enabled_for != Some(SAFETY_VERSION) {
            config.enabled = false;
            config.off_since_update = true;
        }
        config
    }

    /// Writes an `enabled` of another safety version off, because `lume-comp` reads the file too.
    /// Everything else in it stays, also what this version does not know. Whether it had to.
    pub fn retire_switch(path: &Path) -> io::Result<bool> {
        let Stored::Read(mut file, _) = stored(path) else { return Ok(false) };
        if file.get("enabled") != Some(&json!(true)) || file.get("enabled_for") == Some(&json!(SAFETY_VERSION)) {
            return Ok(false);
        }
        file.insert("enabled".into(), json!(false));
        file.insert("off_since_update".into(), json!(true));
        write_whole(path, &serde_json::to_vec_pretty(&file)?)?;
        Ok(true)
    }

    /// The user's click. The only place that says for which safety version the Dive is on.
    pub fn switch(&mut self, on: bool) {
        self.enabled = on;
        self.off_since_update = false;
        if on {
            self.enabled_for = Some(SAFETY_VERSION);
        }
    }

    /// Saves only the switch and the mode that goes with it. The rest of the file stays as it is.
    pub fn save_switch_to(&self, path: &Path) -> io::Result<()> {
        // `save_to` turns down one that cannot be read.
        let Stored::Read(mut file, _) = stored(path) else { return self.save_to(path) };
        file.insert("enabled".into(), json!(self.enabled));
        file.insert("default_mode".into(), json!(self.default_mode));
        file.remove("off_since_update");
        if let Some(version) = self.enabled_for {
            file.insert("enabled_for".into(), json!(version));
        }
        if let Some(version) = self.told {
            file.insert("told".into(), json!(version));
        }
        write_whole(path, &serde_json::to_vec_pretty(&file)?)
    }

    /// Whether the user agreed to what goes to the AI, as it is told now.
    pub fn is_told(&self) -> bool {
        self.told == Some(TOLD)
    }

    /// Settings that come from elsewhere may turn the Dive off, never on, and nobody else says what the user has read.
    pub fn keep_switch_of(&mut self, own: &Self) {
        self.enabled &= own.enabled;
        self.enabled_for = own.enabled_for;
        self.told = own.told;
        self.off_since_update = own.off_since_update;
        self.unreadable = own.unreadable;
    }

    /// Saves config atomically to `~/.config/lumeos/dive.json`.
    pub fn save(&self) -> io::Result<()> {
        self.save_to(&config_path())
    }

    /// Writes all of it, unless there is something at `path` that cannot be read: that stays as it is. So does whether the user lets the Dive
    /// act, which is no setting (see [`crate::let_act`]).
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        let lets = match stored(path) {
            Stored::Unreadable => return Err(io::Error::new(io::ErrorKind::InvalidData, "the settings file is there and cannot be read")),
            Stored::Read(mut file, _) => file.remove(crate::let_act::FIELD),
            Stored::Absent => None,
        };
        let mut file = serde_json::to_value(self)?;
        if let (Some(lets), Some(file)) = (lets, file.as_object_mut()) {
            file.insert(crate::let_act::FIELD.into(), lets);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_whole(path, &serde_json::to_vec_pretty(&file)?)
    }

    pub fn resolved_bin(&self, engine: DiveEngine) -> String {
        match engine {
            DiveEngine::Gemini => self
                .agy_bin
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| engine.cli_binary().to_string()),
            DiveEngine::Claude => self
                .claude_bin
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| engine.cli_binary().to_string()),
        }
    }
}

/// What there is at the place of the settings file.
pub(crate) enum Stored {
    /// Nothing at all, not even a link that leads nowhere.
    Absent,
    /// Something this version cannot read whole.
    Unreadable,
    /// The file as it is written, and what it says.
    Read(Map<String, Value>, Box<DiveConfig>),
}

pub(crate) fn stored(path: &Path) -> Stored {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) if fs::symlink_metadata(path).is_err_and(|err| err.kind() == io::ErrorKind::NotFound) => return Stored::Absent,
        Err(_) => return Stored::Unreadable,
    };
    match (serde_json::from_str(&text), serde_json::from_str(&text)) {
        (Ok(file), Ok(config)) => Stored::Read(file, Box::new(config)),
        _ => Stored::Unreadable,
    }
}

/// Whoever reads `path` finds the old file or the new one, never half of one, also after a crash.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let mut file = fs::File::create(&tmp)?;
    if let Ok(old) = fs::metadata(path) {
        file.set_permissions(old.permissions())?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `dive.json` with `text` in it, in a folder of its own.
    fn file(name: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lume-dive-core-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dive.json");
        fs::write(&path, text).unwrap();
        path
    }

    fn on_disk(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    const OLD: &str = r#"{"enabled": true, "voice_language": "en", "of_the_future": {"a": [1, 2]}}"#;

    #[test]
    fn on_counts_only_for_the_safety_version_the_user_turned_it_on_in() {
        let next = SAFETY_VERSION + 1;
        for (version, on) in [
            (String::new(), false),
            (format!(r#", "enabled_for": {SAFETY_VERSION}"#), true),
            (format!(r#", "enabled_for": {next}"#), false),
            (r#", "enabled_for": 0"#.into(), false),
            (r#", "enabled_for": null"#.into(), false),
        ] {
            let path = file("counts", &format!(r#"{{"enabled": true{version}}}"#));
            assert_eq!(DiveConfig::load_from(&path).enabled, on, "{version}");
            assert_eq!(DiveConfig::retire_switch(&path).unwrap(), !on, "{version}");
            assert_eq!(on_disk(&path)["enabled"], on, "{version}");
        }
    }

    #[test]
    fn an_old_yes_is_written_off_and_the_rest_of_the_file_stays() {
        let path = file("old", OLD);
        assert!(DiveConfig::retire_switch(&path).unwrap());
        let now = json!({"enabled": false, "off_since_update": true, "voice_language": "en", "of_the_future": {"a": [1, 2]}});
        assert_eq!(on_disk(&path), now);
        assert!(!DiveConfig::retire_switch(&path).unwrap(), "once");
        assert!(DiveConfig::load_from(&path).off_since_update, "the user still reads why");
        // nothing to write off
        for text in ["", "{not json", "[true]", "{}", r#"{"enabled": false}"#, r#"{"enabled": "true"}"#] {
            let path = file("nothing", text);
            assert!(!DiveConfig::retire_switch(&path).unwrap(), "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        assert!(!DiveConfig::retire_switch(Path::new("/dev/null/dive.json")).unwrap());
    }

    /// Nothing the daemon does with its settings touches the file at `path`, and the Dive is off.
    fn assert_left_alone(path: &Path, what: &str) {
        let config = DiveConfig::load_from(path);
        assert!(config.unreadable && !config.enabled && config.default_mode == DiveMode::Guide, "{what}");
        let before = fs::read(path).ok();
        assert!(!DiveConfig::retire_switch(path).unwrap(), "{what}");
        let on = DiveConfig { enabled: true, enabled_for: Some(SAFETY_VERSION), ..DiveConfig::default() };
        assert!(on.save_to(path).is_err() && on.save_switch_to(path).is_err(), "{what}");
        assert_eq!(fs::read(path).ok(), before, "{what}");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_no_default_and_is_left_as_it_is() {
        for text in [
            "",
            "{not json",
            "[true]",
            r#"{"blocked_app_ids": "signal"}"#,
            // these say on, and a part of them could be read
            r#"{"enabled": true, "enabled_for": "1"}"#,
            r#"{"enabled": true, "enabled_for": 1, "max_capture_dim": "x"}"#,
        ] {
            assert_left_alone(&file("broken", text), text);
        }
        let path = file("folder", "");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert_left_alone(&path, "a folder");
        assert!(path.is_dir());
        let path = file("link", "");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/nowhere/dive.json", &path).unwrap();
        assert_left_alone(&path, "a link that leads nowhere");
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        let path = file("locked", r#"{"enabled": true, "enabled_for": 1}"#);
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0)).unwrap();
        if fs::read(&path).is_err() {
            // root reads it all the same
            assert_left_alone(&path, "no permission");
        }
        // no file is another thing: off, and the click makes it
        let path = file("none", "");
        fs::remove_file(&path).unwrap();
        let mut config = DiveConfig::load_from(&path);
        assert!(!config.unreadable && !config.enabled && config.default_mode == DiveMode::Guide);
        config.switch(true);
        config.save_switch_to(&path).unwrap();
        assert!(DiveConfig::load_from(&path).enabled);
    }

    #[test]
    fn the_click_is_kept_with_its_version_and_the_rest_of_the_file_too() {
        let path = file("click", OLD);
        DiveConfig::retire_switch(&path).unwrap();
        let mut config = DiveConfig::load_from(&path);
        config.switch(true);
        config.save_switch_to(&path).unwrap();
        let now = json!({"enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "guide", "voice_language": "en", "of_the_future": {"a": [1, 2]}});
        assert_eq!(on_disk(&path), now);
        let again = DiveConfig::load_from(&path);
        assert!(again.enabled && !again.off_since_update);
        assert_eq!(again.default_mode, DiveMode::Guide, "no mode was saved");
        // one that was saved is the one that comes back
        for mode in ["act", "guide"] {
            let path = file("click-mode", &format!(r#"{{"enabled": true, "default_mode": "{mode}"}}"#));
            DiveConfig::retire_switch(&path).unwrap();
            let mut config = DiveConfig::load_from(&path);
            config.switch(true);
            config.save_switch_to(&path).unwrap();
            assert!(DiveConfig::load_from(&path).enabled);
            assert_eq!(on_disk(&path)["default_mode"], mode);
        }
    }

    #[test]
    fn a_write_that_does_not_finish_leaves_the_file_whole() {
        let path = file("crash", OLD);
        let tmp = path.with_extension("json.tmp");
        // what a crash in the middle leaves behind
        fs::write(&tmp, r#"{"enabled": tr"#).unwrap();
        assert!(!DiveConfig::load_from(&path).enabled);
        assert!(DiveConfig::retire_switch(&path).unwrap());
        assert_eq!(on_disk(&path)["enabled"], false);
        assert!(!tmp.exists());
        // the new file cannot even begin: the old one is not touched
        fs::write(&path, OLD).unwrap();
        fs::create_dir(&tmp).unwrap();
        assert!(DiveConfig::retire_switch(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), OLD);
        assert!(!DiveConfig::load_from(&path).enabled, "and it is off all the same");
    }

    #[test]
    fn a_private_file_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = file("private", OLD);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        DiveConfig::retire_switch(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn the_dive_comes_off_and_a_save_keeps_what_the_user_chose() {
        // R2-D5: a new account, an empty or old file, all mean off
        assert!(!DiveConfig::default().enabled);
        assert_eq!(DiveConfig::default().engine, DiveEngine::Claude, "nobody starts with an engine that is off");
        let saved: DiveConfig = serde_json::from_str(r#"{"engine": "gemini"}"#).unwrap();
        assert_eq!(saved.engine, DiveEngine::Gemini, "a saved choice stays");
        let old: DiveConfig = serde_json::from_str("{}").unwrap();
        assert!(!old.enabled);
        assert_eq!(serde_json::to_value(&old).unwrap()["enabled"], false);
        let on: DiveConfig = serde_json::from_str(r#"{"enabled": true}"#).unwrap();
        assert_eq!(serde_json::to_value(&on).unwrap()["enabled"], true);
    }

    #[test]
    fn an_older_config_with_openai_still_loads() {
        let old = r#"{"voice_provider":"open_ai_br","openai_realtime_model":"gpt-realtime-2.1",
                      "openai_voice":"coral","keep_pictures":false}"#;
        let config: DiveConfig = serde_json::from_str(old).unwrap();
        assert_eq!(config.voice_provider, VoiceProvider::ElevenLabs);
        assert_eq!(config.realtime_model, "eleven_realtime_v1_mini");
        assert!(!config.keep_pictures, "the rest of the file is kept");
        let saved = serde_json::to_string(&config).unwrap();
        assert!(!saved.contains("openai"), "{saved}");
    }
}
