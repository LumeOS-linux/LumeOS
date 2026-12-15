// SPDX-License-Identifier: GPL-3.0-or-later
//! Session persistence: formatted Markdown export and automatic JSON snapshots.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, Utc};
use plume_core::paths;
use plume_core::types::{
    ChatRole, ChatTurn, LlmProvider, MeetingMode, SttProvider, SummaryNote, TranscriptEntry,
};
use serde::{Deserialize, Serialize};

/// Snapshot metadata + content written to `<session_id>.md` and `<session_id>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session_id: String,
    pub mode: MeetingMode,
    pub language: String,
    pub llm_provider: LlmProvider,
    pub llm_model: String,
    pub stt_provider: SttProvider,
    pub transcript: Vec<TranscriptEntry>,
    pub turns: Vec<ChatTurn>,
    #[serde(default)]
    pub summary: SummaryNote,
}

/// Formats a session as clean Markdown with metadata, timestamped transcript, and Q&A history.
pub fn format_session_markdown(record: &SessionRecord) -> String {
    let mut out = String::new();
    let now = Local::now().format("%Y-%m-%d %H:%M:%S %Z");

    let _ = writeln!(out, "# Plume Meeting Session — {}", record.session_id);
    let _ = writeln!(out);
    let _ = writeln!(out, "- **Exported**: {now}");
    let _ = writeln!(out, "- **Mode**: {}", record.mode.label());
    let _ = writeln!(out, "- **Language**: {}", record.language);
    let _ = writeln!(
        out,
        "- **LLM**: {} (`{}`)",
        record.llm_provider.label(),
        record.llm_model
    );
    let _ = writeln!(out, "- **STT**: {}", record.stt_provider.label());
    let _ = writeln!(out);

    let has_summary = !record.summary.key_decisions.is_empty()
        || !record.summary.action_items.is_empty()
        || !record.summary.followup_email.trim().is_empty();
    if has_summary {
        let _ = writeln!(out, "## Summary");
        let _ = writeln!(out);
        if !record.summary.key_decisions.is_empty() {
            let _ = writeln!(out, "### Key Decisions");
            let _ = writeln!(out);
            for decision in &record.summary.key_decisions {
                let _ = writeln!(out, "- {}", decision.trim());
            }
            let _ = writeln!(out);
        }
        if !record.summary.action_items.is_empty() {
            let _ = writeln!(out, "### Action Items");
            let _ = writeln!(out);
            for item in &record.summary.action_items {
                let check = if item.done { "x" } else { " " };
                let _ = writeln!(out, "- [{check}] {}", item.text.trim());
            }
            let _ = writeln!(out);
        }
        if !record.summary.followup_email.trim().is_empty() {
            let _ = writeln!(out, "### Follow-up Email Draft");
            let _ = writeln!(out);
            let _ = writeln!(out, "{}", record.summary.followup_email.trim());
            let _ = writeln!(out);
        }
    }

    let _ = writeln!(out, "## Transcript");
    let _ = writeln!(out);
    if record.transcript.is_empty() {
        let _ = writeln!(out, "_No transcript recorded._");
    } else {
        for entry in &record.transcript {
            let ts = format_timestamp_hms(entry.ts_ms);
            let _ = writeln!(
                out,
                "- `[{ts}]` **{}**: {}",
                entry.channel.label(),
                entry.text.trim()
            );
        }
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "## Copilot Q&A");
    let _ = writeln!(out);
    if record.turns.is_empty() {
        let _ = writeln!(out, "_No copilot exchanges recorded._");
    } else {
        for turn in &record.turns {
            match turn.role {
                ChatRole::User => {
                    let screen = if turn.has_screen { " _(with screen)_" } else { "" };
                    let _ = writeln!(out, "### You{screen}");
                    let _ = writeln!(out);
                    let _ = writeln!(out, "{}", turn.text.trim());
                    let _ = writeln!(out);
                }
                ChatRole::Assistant => {
                    let _ = writeln!(out, "### Plume");
                    let _ = writeln!(out);
                    let _ = writeln!(out, "{}", turn.text.trim());
                    if let Some(note) = &turn.note {
                        let _ = writeln!(out);
                        let _ = writeln!(out, "> _{note}_");
                    }
                    let _ = writeln!(out);
                }
            }
        }
    }

    out
}

fn format_timestamp_hms(ts_ms: u64) -> String {
    let millis = i64::try_from(ts_ms).unwrap_or(0);
    match DateTime::<Utc>::from_timestamp_millis(millis) {
        Some(dt) => dt.with_timezone(&Local).format("%H:%M:%S").to_string(),
        None => "00:00:00".to_string(),
    }
}

fn sanitize_session_id(session_id: &str) -> String {
    let cleaned: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "session".to_string()
    } else {
        cleaned
    }
}

/// Exports the session to `~/.local/share/plume/sessions/<session_id>.md` (and saves JSON snapshot).
pub fn export_session(record: &SessionRecord) -> std::io::Result<PathBuf> {
    export_session_to_dir(&paths::sessions_dir(), record)
}

/// Exports the session Markdown and JSON snapshot into `dir`, returning the `.md` path.
pub fn export_session_to_dir(dir: &Path, record: &SessionRecord) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let safe_id = sanitize_session_id(&record.session_id);
    let md_path = dir.join(format!("{safe_id}.md"));
    let md_tmp = dir.join(format!("{safe_id}.md.tmp"));

    let markdown = format_session_markdown(record);
    fs::write(&md_tmp, markdown)?;
    fs::rename(md_tmp, &md_path)?;

    let _ = save_snapshot_to_dir(dir, record);
    Ok(md_path)
}

/// Auto-saves a JSON snapshot to `~/.local/share/plume/sessions/<session_id>.json`.
pub fn save_snapshot(record: &SessionRecord) -> std::io::Result<PathBuf> {
    save_snapshot_to_dir(&paths::sessions_dir(), record)
}

/// Atomically writes `<session_id>.json` inside `dir`.
pub fn save_snapshot_to_dir(dir: &Path, record: &SessionRecord) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let safe_id = sanitize_session_id(&record.session_id);
    let json_path = dir.join(format!("{safe_id}.json"));
    let tmp_path = dir.join(format!("{safe_id}.json.tmp"));

    let data = serde_json::to_string_pretty(record)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp_path, data)?;
    fs::rename(tmp_path, &json_path)?;
    Ok(json_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plume_core::types::{ActionItem, SpeakerChannel};

    #[test]
    fn formats_and_exports_markdown_session() {
        let record = SessionRecord {
            session_id: "20261214-210000".to_string(),
            mode: MeetingMode::Technical,
            language: "en".to_string(),
            llm_provider: LlmProvider::Anthropic,
            llm_model: "claude-sonnet-4-6".to_string(),
            stt_provider: SttProvider::ElevenLabsRealtime,
            transcript: vec![
                TranscriptEntry {
                    id: 1,
                    ts_ms: 1_765_746_000_000,
                    channel: SpeakerChannel::Call,
                    text: "How does the cache invalidation work?".to_string(),
                },
                TranscriptEntry {
                    id: 2,
                    ts_ms: 1_765_746_015_000,
                    channel: SpeakerChannel::Me,
                    text: "We use versioned keys with a 5 minute TTL.".to_string(),
                },
            ],
            turns: vec![
                ChatTurn {
                    id: 1,
                    role: ChatRole::User,
                    text: "Explain the trade-offs".to_string(),
                    has_screen: true,
                    streaming: false,
                    failed: false,
                    note: None,
                },
                ChatTurn {
                    id: 2,
                    role: ChatRole::Assistant,
                    text: "- **Low latency**: reads stay lock-free.\n- **Stale window**: up to 5m.".to_string(),
                    has_screen: false,
                    streaming: false,
                    failed: false,
                    note: Some("Interrupted".to_string()),
                },
            ],
            summary: SummaryNote {
                key_decisions: vec!["Keep 5-minute TTL on versioned cache keys".to_string()],
                action_items: vec![
                    ActionItem {
                        id: 1,
                        text: "Alice: Document invalidation SLA".to_string(),
                        done: true,
                    },
                    ActionItem {
                        id: 2,
                        text: "Bob: Add cache hit-rate metrics".to_string(),
                        done: false,
                    },
                ],
                followup_email: "Subject: Cache Architecture Recap\n\nHi team, thanks for joining."
                    .to_string(),
                updated_ms: 1_765_746_100_000,
                generating: false,
            },
        };

        let md = format_session_markdown(&record);
        assert!(md.contains("# Plume Meeting Session — 20261214-210000"));
        assert!(md.contains("## Summary"));
        assert!(md.contains("### Key Decisions"));
        assert!(md.contains("- Keep 5-minute TTL on versioned cache keys"));
        assert!(md.contains("### Action Items"));
        assert!(md.contains("- [x] Alice: Document invalidation SLA"));
        assert!(md.contains("- [ ] Bob: Add cache hit-rate metrics"));
        assert!(md.contains("### Follow-up Email Draft"));
        assert!(md.contains("Subject: Cache Architecture Recap"));
        assert!(md.contains("**Call**: How does the cache invalidation work?"));
        assert!(md.contains("**You**: We use versioned keys with a 5 minute TTL."));
        assert!(md.contains("### You _(with screen)_"));
        assert!(md.contains("### Plume"));
        assert!(md.contains("> _Interrupted_"));

        let tmp_dir = std::env::temp_dir().join(format!(
            "plumed-store-test-{}",
            std::process::id()
        ));
        let md_path = export_session_to_dir(&tmp_dir, &record).expect("export");
        assert!(md_path.exists());
        assert!(tmp_dir.join("20261214-210000.json").exists());
        let saved = fs::read_to_string(&md_path).expect("read back");
        assert!(saved.contains("How does the cache invalidation work?"));
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
