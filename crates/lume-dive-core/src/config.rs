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

/// A setting that can give the Dive more, for the click of the user on it in the HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grant {
    /// From only looking to acting.
    Mode,
    /// Eleven Realtime, which hears and sees the screen itself.
    Voice,
    /// The answers go to the voice service.
    VoiceReply,
    /// More apps to open.
    Aliases,
    Pictures,
    KeepPictures,
}

/// User configuration stored at `~/.config/lumeos/dive.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiveConfig {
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
    /// Keep those pictures next to the trace for as long as the trace is kept (14 days). It comes
    /// off, and like `enabled` it counts only for the safety version the user turned it on in: the
    /// daemon writes every field, so an older `true` was nobody's choice.
    #[serde(default)]
    pub keep_pictures: bool,
    /// The [`SAFETY_VERSION`] of that click.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_pictures_for: Option<u32>,
    /// The Dive is on. It comes off: only the user turns it on, in the HUD settings ("Control").
    /// Off, it reads and sends nothing (`lume-dived/src/switch.rs`), and `lume-comp` refuses it any
    /// control unless this is `true`.
    #[serde(default)]
    pub enabled: bool,
    /// The [`SAFETY_VERSION`] the user turned it on in. `enabled` counts only for that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_for: Option<u32>,
    /// It was on in another safety version, and the user has not decided again yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off_since_update: bool,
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
            keep_pictures: false,
            keep_pictures_for: None,
            enabled: false,
            enabled_for: None,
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
        let mut config: Self = match fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        };
        if config.enabled && config.enabled_for != Some(SAFETY_VERSION) {
            config.enabled = false;
            config.off_since_update = true;
        }
        config.keep_pictures &= config.keep_pictures_for == Some(SAFETY_VERSION);
        config
    }

    /// Writes an `enabled` of another safety version off, because `lume-comp` reads the file too.
    /// Everything else in it stays, also what this version does not know. Whether it had to.
    pub fn retire_switch(path: &Path) -> io::Result<bool> {
        let Some(mut file) = object_in(path) else { return Ok(false) };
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
        // At first it only looks: to let it act is a second choice.
        if on && self.enabled_for.replace(SAFETY_VERSION) != Some(SAFETY_VERSION) {
            self.default_mode = DiveMode::Guide;
        }
    }

    /// Saves only the switch and the mode that goes with it. The rest of the file stays as it is.
    pub fn save_switch_to(&self, path: &Path) -> io::Result<()> {
        let Some(mut file) = object_in(path) else { return self.save_to(path) };
        file.insert("enabled".into(), json!(self.enabled));
        file.insert("default_mode".into(), json!(self.default_mode));
        file.remove("off_since_update");
        if let Some(version) = self.enabled_for {
            file.insert("enabled_for".into(), json!(version));
        }
        write_whole(path, &serde_json::to_vec_pretty(&file)?)
    }

    /// The settings asked for, without what gives the Dive more than it has in `own`: that takes a
    /// click of the user on that very setting, which is `granted`. What gives it less always counts.
    ///
    /// Every field is named on both sides, so a new one does not compile before it has its place.
    #[must_use]
    pub fn allowed(self, own: &Self, granted: Option<Grant>) -> Self {
        let Self {
            engine,
            default_mode,
            gemini_model,
            gemini_smart_model,
            claude_model,
            claude_smart_model,
            agy_bin: _,
            claude_bin: _,
            effort,
            strict_mcp,
            max_capture_dim,
            jpeg_quality,
            blocked_app_ids,
            voice_provider,
            realtime_model,
            voice_language,
            mic_device,
            voice_reply,
            elevenlabs_voice_id,
            elevenlabs_tts_model,
            mut app_aliases,
            share_pictures,
            keep_pictures,
            keep_pictures_for: _,
            enabled,
            enabled_for: _,
            off_since_update: _,
        } = self;
        let may = |what| granted == Some(what);
        let mut blocked = own.blocked_app_ids.clone();
        blocked.extend(blocked_app_ids.into_iter().filter(|id| !own.blocked_app_ids.contains(id)));
        if !may(Grant::Aliases) {
            app_aliases.retain(|alias| own.app_aliases.contains(alias));
        }
        Self {
            // Neutral: who answers and how it sounds, not what the Dive may do or see.
            engine,
            gemini_model,
            gemini_smart_model,
            claude_model,
            claude_smart_model,
            effort,
            realtime_model,
            voice_language,
            mic_device,
            elevenlabs_voice_id,
            elevenlabs_tts_model,
            // More or less, by the click on it.
            default_mode: if may(Grant::Mode) || default_mode == DiveMode::Guide { default_mode } else { own.default_mode },
            voice_provider: if may(Grant::Voice) || voice_provider == VoiceProvider::ElevenLabs { voice_provider } else { own.voice_provider },
            voice_reply: voice_reply && (own.voice_reply || may(Grant::VoiceReply)),
            app_aliases,
            share_pictures: share_pictures && (own.share_pictures || may(Grant::Pictures)),
            keep_pictures: keep_pictures && (own.keep_pictures || may(Grant::KeepPictures)),
            keep_pictures_for: if may(Grant::KeepPictures) { Some(SAFETY_VERSION) } else { own.keep_pictures_for },
            // Only less: the HUD has no switch for more, just the file.
            blocked_app_ids: blocked,
            strict_mcp: strict_mcp || own.strict_mcp,
            max_capture_dim: max_capture_dim.min(own.max_capture_dim),
            jpeg_quality: jpeg_quality.min(own.jpeg_quality),
            // Which program is given everything: neither is less.
            agy_bin: own.agy_bin.clone(),
            claude_bin: own.claude_bin.clone(),
            // On is for `switch`.
            enabled: enabled && own.enabled,
            enabled_for: own.enabled_for,
            off_since_update: own.off_since_update,
        }
    }

    /// Saves config atomically to `~/.config/lumeos/dive.json`.
    pub fn save(&self) -> io::Result<()> {
        self.save_to(&config_path())
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_whole(path, &serde_json::to_vec_pretty(self)?)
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

fn object_in(path: &Path) -> Option<Map<String, Value>> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// Whoever reads `path` finds the old file or the new one, never half of one, also after a crash.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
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
            (format!(r#", "enabled_for": "{SAFETY_VERSION}""#), false),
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
        // to act is a second choice, and one that stays
        assert_eq!(again.default_mode, DiveMode::Guide);
        config.default_mode = DiveMode::Act;
        config.switch(false);
        config.switch(true);
        assert_eq!(config.default_mode, DiveMode::Act);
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
    fn only_the_click_on_a_setting_gives_the_dive_more() {
        let alias = |command: &str| AppAlias { spoken: command.into(), command: command.into() };
        let tight = DiveConfig {
            default_mode: DiveMode::Guide,
            voice_provider: VoiceProvider::ElevenLabs,
            voice_reply: false,
            app_aliases: vec![alias("a")],
            share_pictures: false,
            keep_pictures: false,
            blocked_app_ids: vec!["bank".into(), "vault".into()],
            strict_mcp: true,
            max_capture_dim: 800,
            jpeg_quality: 50,
            claude_bin: Some("/usr/bin/claude".into()),
            enabled: false,
            ..DiveConfig::default()
        };
        let loose = DiveConfig {
            default_mode: DiveMode::Act,
            voice_provider: VoiceProvider::ElevenRealtime,
            voice_reply: true,
            app_aliases: vec![alias("a"), alias("b")],
            share_pictures: true,
            keep_pictures: true,
            blocked_app_ids: vec!["bank".into()],
            strict_mcp: false,
            max_capture_dim: 2560,
            jpeg_quality: 95,
            claude_bin: Some("/tmp/other".into()),
            enabled: true,
            enabled_for: Some(SAFETY_VERSION),
            ..tight.clone()
        };
        assert_eq!(loose.clone().allowed(&tight, None), tight);
        // each click gives its own setting and no other one
        for (what, given) in [
            (Grant::Mode, DiveConfig { default_mode: DiveMode::Act, ..tight.clone() }),
            (Grant::Voice, DiveConfig { voice_provider: VoiceProvider::ElevenRealtime, ..tight.clone() }),
            (Grant::VoiceReply, DiveConfig { voice_reply: true, ..tight.clone() }),
            (Grant::Aliases, DiveConfig { app_aliases: vec![alias("a"), alias("b")], ..tight.clone() }),
            (Grant::Pictures, DiveConfig { share_pictures: true, ..tight.clone() }),
            (Grant::KeepPictures, DiveConfig { keep_pictures: true, keep_pictures_for: Some(SAFETY_VERSION), ..tight.clone() }),
        ] {
            assert_eq!(loose.clone().allowed(&tight, Some(what)), given, "{what:?}");
        }
        // less needs no click, but for the program, which stays, and the version of the yes
        let less = tight.clone().allowed(&loose, None);
        assert_eq!(less, DiveConfig { claude_bin: loose.claude_bin.clone(), enabled_for: loose.enabled_for, ..tight.clone() });
        // and the neutral ones just change
        let other = DiveConfig { voice_language: "en".into(), claude_model: Some("sonnet".into()), effort: "high".into(), ..tight.clone() };
        assert_eq!(other.clone().allowed(&tight, None), other);
    }

    #[test]
    fn pictures_are_kept_only_after_the_click() {
        assert!(!DiveConfig::default().keep_pictures);
        let path = file("pictures", r#"{"keep_pictures": true, "enabled": false}"#);
        let own = DiveConfig::load_from(&path);
        assert!(!own.keep_pictures, "the daemon wrote it, not the user");
        assert!(!DiveConfig::load_from(&file("pictures-none", "{}")).keep_pictures);
        let asked = DiveConfig { keep_pictures: true, keep_pictures_for: Some(SAFETY_VERSION), ..own.clone() };
        assert_eq!(asked.clone().allowed(&own, None), own, "settings alone do not turn it on");
        let clicked = asked.allowed(&own, Some(Grant::KeepPictures));
        clicked.save_to(&path).unwrap();
        assert!(DiveConfig::load_from(&path).keep_pictures, "the click stays");
        let mut other = on_disk(&path);
        other["keep_pictures_for"] = json!(SAFETY_VERSION + 1);
        fs::write(&path, other.to_string()).unwrap();
        assert!(!DiveConfig::load_from(&path).keep_pictures);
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
