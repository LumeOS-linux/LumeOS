// SPDX-License-Identifier: GPL-3.0-or-later
//! Configuration persistence and secure credential discovery for Plume.
//!
//! Credentials are read from environment variables or existing user key files
//! (`~/.config/plume/*.key`, `~/.config/mt/*.key`, `~/.config/lumeos/*.key`,
//! `~/.config/pyxis-ai/*.key`) and `~/.pyxis-ai/secrets/anthropic-proxy.json`.
//! Secret values are NEVER serialized or printed in Debug output.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths;
use crate::types::{
    EngineSource, LlmProvider, MeetingMode, ProvidersStatus, ReasoningEffort, SttProvider,
};

/// Persistent non-secret user preferences stored at `~/.config/plume/config.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PlumeConfig {
    pub stt_provider: SttProvider,
    pub engine_source: EngineSource,
    pub llm_provider: LlmProvider,
    pub llm_model: String,
    pub llm_effort: ReasoningEffort,
    /// Allow Pyxis engines (Claude, Antigravity, Codex) to invoke the device's configured MCP tools.
    pub mcp_enabled: bool,
    pub mode: MeetingMode,
    /// ISO-639-1 language hint (`"pt"`, `"en"`, `"es"`, `"auto"`).
    pub language: String,
    /// Local Pyxis hub base URL for speech/chat integration.
    pub pyxis_hub_url: String,
    /// Custom vocabulary terms passed to STT providers.
    pub keyterms: Vec<String>,
    /// Maximum minutes of rolling transcript sent as context to the LLM.
    pub transcript_window_minutes: u32,
    /// Maximum characters of transcript context sent to the LLM.
    pub transcript_max_chars: usize,
    /// Paths to attached Markdown playbook / context files.
    pub playbook_paths: Vec<String>,
}

impl Default for PlumeConfig {
    fn default() -> Self {
        Self {
            stt_provider: SttProvider::ElevenLabsRealtime,
            engine_source: EngineSource::Pyxis,
            llm_provider: LlmProvider::PyxisAnthropicProxy,
            llm_model: LlmProvider::PyxisAnthropicProxy.default_model().to_string(),
            llm_effort: ReasoningEffort::Low,
            mcp_enabled: false,
            mode: MeetingMode::General,
            language: "pt".to_string(),
            pyxis_hub_url: "http://127.0.0.1:4747".to_string(),
            keyterms: Vec::new(),
            transcript_window_minutes: 10,
            transcript_max_chars: 14_000,
            playbook_paths: Vec::new(),
        }
    }
}

impl PlumeConfig {
    pub fn load() -> Self {
        let path = paths::config_path();
        match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = paths::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(&tmp, data)?;
        fs::rename(tmp, path)?;
        Ok(())
    }
}

/// Local Pyxis AnthropicProxy connection info read from `~/.pyxis-ai/secrets/anthropic-proxy.json`.
#[derive(Clone, Deserialize)]
pub struct ProxyIdentity {
    pub port: u16,
    pub token: String,
}

impl ProxyIdentity {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl fmt::Debug for ProxyIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyIdentity")
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Resolved API credentials held in memory only.
#[derive(Clone, Default)]
pub struct ResolvedSecrets {
    pub elevenlabs: Option<String>,
    pub anthropic: Option<String>,
    pub pyxis_anthropic_proxy: Option<ProxyIdentity>,
    pub gemini: Option<String>,
    pub openai: Option<String>,
    pub groq: Option<String>,
    pub openrouter: Option<String>,
}

impl fmt::Debug for ResolvedSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedSecrets")
            .field("elevenlabs", &self.elevenlabs.is_some())
            .field("anthropic", &self.anthropic.is_some())
            .field("pyxis_anthropic_proxy", &self.pyxis_anthropic_proxy.is_some())
            .field("gemini", &self.gemini.is_some())
            .field("openai", &self.openai.is_some())
            .field("groq", &self.groq.is_some())
            .field("openrouter", &self.openrouter.is_some())
            .finish()
    }
}

impl ResolvedSecrets {
    pub fn status(&self, pyxis_hub_reachable: bool) -> ProvidersStatus {
        ProvidersStatus {
            elevenlabs: self.elevenlabs.is_some(),
            anthropic: self.anthropic.is_some(),
            pyxis_anthropic_proxy: self.pyxis_anthropic_proxy.is_some(),
            pyxis_antigravity: pyxis_hub_reachable,
            pyxis_codex: pyxis_hub_reachable,
            pyxis_hub: pyxis_hub_reachable,
            gemini: self.gemini.is_some(),
            openai: self.openai.is_some(),
            groq: self.groq.is_some(),
            openrouter: self.openrouter.is_some(),
        }
    }

    /// Picks the best available LLM provider when the configured one lacks credentials.
    pub fn pick_best_llm(
        &self,
        preferred: LlmProvider,
        source: EngineSource,
        pyxis_hub_reachable: bool,
    ) -> LlmProvider {
        if preferred.source() == source && self.has_llm(preferred, pyxis_hub_reachable) {
            return preferred;
        }
        for &candidate in LlmProvider::for_source(source) {
            if self.has_llm(candidate, pyxis_hub_reachable) {
                return candidate;
            }
        }
        for &candidate in LlmProvider::ALL {
            if self.has_llm(candidate, pyxis_hub_reachable) {
                return candidate;
            }
        }
        preferred
    }

    pub fn has_llm(&self, provider: LlmProvider, pyxis_hub_reachable: bool) -> bool {
        match provider {
            LlmProvider::PyxisAnthropicProxy => self.pyxis_anthropic_proxy.is_some(),
            LlmProvider::PyxisAntigravity | LlmProvider::PyxisCodex => pyxis_hub_reachable,
            LlmProvider::Anthropic => self.anthropic.is_some(),
            LlmProvider::Gemini => self.gemini.is_some(),
            LlmProvider::OpenAi => self.openai.is_some(),
            LlmProvider::Groq => self.groq.is_some(),
            LlmProvider::OpenRouter => self.openrouter.is_some(),
        }
    }

    /// Picks the best available STT provider when the configured one lacks credentials.
    pub fn pick_best_stt(&self, preferred: SttProvider, pyxis_hub_reachable: bool) -> SttProvider {
        if self.has_stt(preferred, pyxis_hub_reachable) {
            return preferred;
        }
        for candidate in [
            SttProvider::ElevenLabsRealtime,
            SttProvider::GroqWhisper,
            SttProvider::OpenAiWhisper,
            SttProvider::PyxisDictation,
            SttProvider::ElevenLabsBatch,
        ] {
            if self.has_stt(candidate, pyxis_hub_reachable) {
                return candidate;
            }
        }
        preferred
    }

    pub fn has_stt(&self, provider: SttProvider, pyxis_hub_reachable: bool) -> bool {
        match provider {
            SttProvider::ElevenLabsRealtime | SttProvider::ElevenLabsBatch => {
                self.elevenlabs.is_some()
            }
            SttProvider::GroqWhisper => self.groq.is_some(),
            SttProvider::OpenAiWhisper => self.openai.is_some(),
            SttProvider::PyxisDictation => pyxis_hub_reachable,
        }
    }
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

fn resolve_key(env_var: &str, file_names: &[&str], dirs: &[PathBuf]) -> Option<String> {
    if let Ok(v) = std::env::var(env_var) {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    for dir in dirs {
        for name in file_names {
            if let Some(key) = read_key_file(&dir.join(name), env_var) {
                return Some(key);
            }
        }
    }
    None
}

fn read_pyxis_proxy_identity(home: &Path) -> Option<ProxyIdentity> {
    let path = home.join(".pyxis-ai/secrets/anthropic-proxy.json");
    let raw = fs::read_to_string(path).ok()?;
    let ident: ProxyIdentity = serde_json::from_str(&raw).ok()?;
    if ident.port == 0 || ident.token.trim().is_empty() {
        return None;
    }
    Some(ident)
}

/// Discovers API credentials from environment variables and existing local key files.
pub fn resolve_secrets() -> ResolvedSecrets {
    let home = paths::user_home();
    let cfg_root = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));

    let dirs = vec![
        cfg_root.join("plume"),
        cfg_root.join("lumeos"),
        cfg_root.join("mt"),
        cfg_root.join("pyxis-ai"),
    ];

    ResolvedSecrets {
        elevenlabs: resolve_key("ELEVENLABS_API_KEY", &["elevenlabs.key"], &dirs),
        anthropic: resolve_key("ANTHROPIC_API_KEY", &["anthropic.key", "claude.key"], &dirs),
        pyxis_anthropic_proxy: read_pyxis_proxy_identity(&home),
        gemini: resolve_key("GEMINI_API_KEY", &["gemini.key"], &dirs),
        openai: resolve_key("OPENAI_API_KEY", &["openai.key"], &dirs),
        groq: resolve_key("GROQ_API_KEY", &["groq.key"], &dirs),
        openrouter: resolve_key("OPENROUTER_API_KEY", &["openrouter.key"], &dirs),
    }
}
