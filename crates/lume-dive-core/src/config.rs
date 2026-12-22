// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent configuration for Lume Dive (100% subscription-only AI backends).

use std::fs;
use std::io;
use std::path::Path;

use lume_wm::DiveMode;
use serde::{Deserialize, Serialize};

use crate::gemini::{self, GeminiModel};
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
    /// The Gemini model for one look and one plan, see [`crate::gemini::named`].
    #[serde(default = "default_gemini_model", skip_serializing_if = "Option::is_none")]
    pub gemini_model: Option<String>,
    /// The Gemini model for a task of many steps.
    #[serde(default = "default_gemini_smart_model", skip_serializing_if = "Option::is_none")]
    pub gemini_smart_model: Option<String>,
    /// Dollars a month the Gemini API may cost by Dive's own estimate; `null` is no limit.
    #[serde(default = "default_gemini_month_limit")]
    pub gemini_month_limit: Option<u32>,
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
    Some("gemini-helium:minimal".to_string())
}

#[allow(clippy::unnecessary_wraps)] // the type of the field
const fn default_gemini_month_limit() -> Option<u32> {
    Some(20)
}

fn default_gemini_smart_model() -> Option<String> {
    Some("gemini-4-neon:medium".to_string())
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
            gemini_month_limit: default_gemini_month_limit(),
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
        }
    }
}

impl DiveConfig {
    /// The Gemini model for a turn, or the saved name that Dive does not know.
    pub fn gemini(&self, deep: bool) -> Result<GeminiModel, &str> {
        let (saved, usual) =
            if deep { (&self.gemini_smart_model, gemini::DEEP) } else { (&self.gemini_model, gemini::FAST) };
        match saved.as_deref().filter(|name| !name.trim().is_empty()) {
            Some(name) => gemini::named(name).ok_or(name),
            None => Ok(usual),
        }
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
    fn an_older_config_keeps_its_gemini_names_and_gets_a_limit() {
        let text = r#"{"gemini_model":"gemini-4-hydrogen-low","gemini_smart_model":"gemini-9-high"}"#;
        let old: DiveConfig = serde_json::from_str(text).unwrap();
        assert_eq!(old.gemini(false), Ok(gemini::FAST));
        assert_eq!(old.gemini(true), Err("gemini-9-high"));
        assert_eq!(old.gemini_month_limit, Some(20));
        let saved = serde_json::to_value(&old).unwrap();
        assert_eq!(saved["gemini_model"], "gemini-4-hydrogen-low", "what the user has is not rewritten");
        let new = DiveConfig::default();
        assert_eq!((new.gemini(false), new.gemini(true)), (Ok(gemini::FAST), Ok(gemini::DEEP)));
        let free = DiveConfig { gemini_month_limit: None, ..new };
        let back: DiveConfig = serde_json::from_str(&serde_json::to_string(&free).unwrap()).unwrap();
        assert_eq!(back.gemini_month_limit, None, "no limit stays no limit");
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
