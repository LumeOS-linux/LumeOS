// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent configuration for Lume Dive (100% subscription-only AI backends).

use std::fs;
use std::io;
use std::path::Path;

use lume_wm::DiveMode;
use serde::{Deserialize, Serialize};

use crate::paths::config_path;
use crate::safety::default_blocked_app_ids;

/// Voice conversation provider (STT + TTS / full-duplex audio).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceProvider {
    /// OpenAI Realtime (`gpt-realtime-2.1`) for fast listening + tools + vision,
    /// paired with native Brazilian Portuguese ElevenLabs (`eleven_v4_turbo`) studio voice!
    OpenAiBr,
    /// OpenAI Realtime API (`gpt-realtime-2.1`) native full-duplex audio + vision + tools.
    OpenAiLive,
    /// ElevenLabs Scribe v2 Realtime STT + Eleven v4 Turbo streaming TTS.
    #[default]
    ElevenLabs,
}

impl VoiceProvider {
    pub const fn label(self) -> &'static str {
        match self {
            Self::OpenAiBr => "OpenAI + BR",
            Self::OpenAiLive => "OpenAI Live",
            Self::ElevenLabs => "ElevenLabs",
        }
    }
}

/// Subscription-backed AI engine driven persistently over `stream-json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiveEngine {
    /// Google AI subscription via local `agy` CLI (default).
    #[default]
    Gemini,
    /// Claude subscription via local `claude` CLI.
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
    /// Active voice provider (`open_ai_live` or `eleven_labs`).
    #[serde(default = "default_voice_provider")]
    pub voice_provider: VoiceProvider,
    /// OpenAI Realtime Live model (`gpt-realtime-2.1` or `gpt-realtime-2.1-mini`).
    #[serde(default = "default_openai_realtime_model")]
    pub openai_realtime_model: String,
    /// OpenAI Realtime Live voice (`marin`, `cedar`, `coral`, `sage`, `verse`, `ash`).
    #[serde(default = "default_openai_voice")]
    pub openai_voice: String,
    /// ISO-639-1 language code for voice transcription (`"pt"`, `"en"`, `"auto"`).
    #[serde(default = "default_voice_language")]
    pub voice_language: String,
    /// Optional PipeWire microphone node target (`None` or `"default"` = system default mic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device: Option<String>,
    /// Speak final assistant replies aloud via ElevenLabs streaming PCM TTS (`pw-play`).
    #[serde(default)]
    pub voice_reply: bool,
    /// ElevenLabs voice ID used when `voice_reply` is enabled (defaults to Eduardo S. PT-BR).
    #[serde(default = "default_elevenlabs_voice_id")]
    pub elevenlabs_voice_id: String,
    /// ElevenLabs TTS model ID (defaults to `eleven_v4_turbo`).
    #[serde(default = "default_elevenlabs_tts_model")]
    pub elevenlabs_tts_model: String,
    /// Custom spoken app pronunciation aliases (e.g. "graphee, grafi" -> "asterly-graphee").
    #[serde(default = "default_app_aliases")]
    pub app_aliases: Vec<AppAlias>,
}

fn default_voice_provider() -> VoiceProvider {
    if resolve_openai_key().is_some() && resolve_elevenlabs_key().is_some() {
        VoiceProvider::OpenAiBr
    } else if resolve_openai_key().is_some() {
        VoiceProvider::OpenAiLive
    } else {
        VoiceProvider::ElevenLabs
    }
}

fn default_openai_realtime_model() -> String {
    "gpt-realtime-2.1".to_string()
}

fn default_openai_voice() -> String {
    "coral".to_string()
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
            engine: DiveEngine::Gemini,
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
            voice_provider: default_voice_provider(),
            openai_realtime_model: default_openai_realtime_model(),
            openai_voice: default_openai_voice(),
            voice_language: default_voice_language(),
            mic_device: None,
            voice_reply: false,
            elevenlabs_voice_id: default_elevenlabs_voice_id(),
            elevenlabs_tts_model: default_elevenlabs_tts_model(),
            app_aliases: default_app_aliases(),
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

/// Discovers an optional OpenAI API key in memory (never persisted in `dive.json` or logged)
/// for OpenAI Realtime Live voice (`gpt-live-1.2`).
pub fn resolve_openai_key() -> Option<String> {
    if let Ok(v) = std::env::var("OPENAI_API_KEY") {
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
        let path = cfg_root.join(dir_name).join("openai.key");
        if let Some(key) = read_key_file(&path, "OPENAI_API_KEY") {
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
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, path)?;
        Ok(())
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
