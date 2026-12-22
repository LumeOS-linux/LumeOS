// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent configuration for Lume Dive (100% subscription-only AI backends).

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use lume_wm::DiveMode;
use serde::{Deserialize, Serialize};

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
    /// The one switch of everything spoken: microphone, transcription and spoken replies. It comes
    /// off, and while it is off the Dive works only by text: the HUD offers no voice and
    /// `lume-dived` refuses it. No screen changes it. The voice settings below are kept as they are.
    #[serde(default)]
    pub voice_enabled: bool,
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
    /// The Dive may control the desktop. It comes off: only the user turns it on, in the HUD
    /// settings ("Control"), and `lume-comp` refuses it any control unless this is `true`.
    #[serde(default)]
    pub enabled: bool,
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
            voice_enabled: false,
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
        }
    }
}

impl DiveConfig {
    /// Whether final replies are read aloud.
    pub const fn speaks(&self) -> bool {
        self.voice_enabled && self.voice_reply
    }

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
        match fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Saves config atomically to `~/.config/lumeos/dive.json`.
    pub fn save(&self) -> io::Result<()> {
        self.save_to(&config_path())
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        static SAVES: AtomicU32 = AtomicU32::new(0);
        if let Some(parent) = path.parent() {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        // Of its own for every save, so two at once never write into each other's.
        let name = format!(".dive.json.{}.{}.tmp", std::process::id(), SAVES.fetch_add(1, Ordering::Relaxed));
        let tmp = path.with_file_name(name);
        let _ = fs::remove_file(&tmp);
        let written = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
            .and_then(|()| fs::rename(&tmp, path));
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn voice_is_off_in_an_older_config_and_a_save_keeps_its_settings() {
        let old = r#"{
            "engine": "claude", "voice_provider": "eleven_realtime", "voice_reply": true,
            "realtime_model": "eleven_realtime_v1_max", "voice_language": "en", "mic_device": "usb-mic",
            "elevenlabs_voice_id": "a-voice", "elevenlabs_tts_model": "eleven_v4", "enabled": true
        }"#;
        let dir = std::env::temp_dir().join(format!("lume-dive-core-test-{}", std::process::id()));
        let path = dir.join("dive.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, old).unwrap();
        let config = DiveConfig::load_from(&path);
        assert!(!config.voice_enabled && !config.speaks(), "voice stays off until it is asked for");
        config.save_to(&path).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600, "only the user reads it, whatever it was before");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "nothing is left behind");
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let _ = fs::remove_dir_all(&dir);
        let before: serde_json::Value = serde_json::from_str(old).unwrap();
        for (key, value) in before.as_object().unwrap() {
            assert_eq!(&saved[key], value, "{key}");
        }
        assert_eq!(saved["voice_enabled"], false);
        let on: DiveConfig = serde_json::from_str(r#"{"voice_enabled": true, "voice_reply": true}"#).unwrap();
        assert!(on.speaks());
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
