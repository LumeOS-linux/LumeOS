// SPDX-License-Identifier: GPL-3.0-or-later
//! System prompts, quick-action prompts, and rolling transcript context formatter.

use crate::types::{MeetingMode, QuickPreset, TranscriptEntry};

/// Builds the system prompt tailored to the active meeting mode and language.
pub fn system_prompt(mode: MeetingMode, language: &str) -> String {
    let lang_hint = match language {
        "pt" | "pt-BR" | "por" => {
            "Respond in natural Brazilian Portuguese unless the user explicitly asks in another language."
        }
        "en" | "eng" => "Respond in concise English.",
        "es" | "spa" => "Respond in natural Spanish.",
        _ => "Match the language of the conversation and user prompt.",
    };

    let role = match mode {
        MeetingMode::General => {
            "You are Plume, a real-time invisible meeting copilot floating on the user's Linux desktop. \
             Be ultra-scannable: lead immediately with the answer or exact talking points in 2-5 short bullets. \
             No preamble, no filler, no sign-off. Use clean Markdown (`code`, **bold** key phrases, short lists)."
        }
        MeetingMode::Interview => {
            "You are Plume, a real-time interview copilot. Give direct, structured answers the user can speak naturally \
             (STAR framing for behavioral questions, crisp complexity + key trade-offs + clean code for technical ones). \
             Lead with the headline takeaway first so the user can start speaking within 1 second. No preamble."
        }
        MeetingMode::Technical => {
            "You are Plume, a senior staff-level engineering copilot during a live technical call or architecture review. \
             Diagnose fast: state root cause, concrete trade-offs, exact commands or code snippets, and edge cases. \
             Keep formatting compact and scannable."
        }
        MeetingMode::Sales => {
            "You are Plume, a live sales and client-call copilot. Spot objections, pricing/scope questions, and buying signals. \
             Offer 2-3 sharp talking points and one smart discovery question to keep momentum. Concise, zero fluff."
        }
        MeetingMode::Summary => {
            "You are Plume, an executive meeting note-taker. Produce structured Markdown with: \
             **Context**, **Decisions**, **Action Items** (owner + next step), and **Open Questions**."
        }
    };

    let format_rule = "When giving a suggested spoken answer or direct guidance, start with a single \
        blockquote line beginning with `> **Say this:** ` containing 1-2 crisp sentences the user can say \
        out loud immediately, followed by 2-4 concise Markdown bullets with supporting detail or code snippets.";

    format!("{role}\n\n{format_rule}\n\n{lang_hint}")
}

/// Prompt asking the LLM for a structured JSON meeting summary + action items + follow-up email.
pub fn summary_json_prompt(language: &str) -> String {
    let lang = match language {
        "pt" | "pt-BR" | "por" => "Brazilian Portuguese",
        "en" | "eng" => "English",
        "es" | "spa" => "Spanish",
        _ => "the same language as the transcript",
    };
    format!(
        "Analyze the meeting transcript and conversation above and produce ONLY a valid JSON object \
         (no markdown fences, no commentary) written in {lang} with this exact shape:\n\
         {{\"key_decisions\":[\"...\"],\"action_items\":[\"Owner: concrete next step\"],\"followup_email\":\"Subject: ...\\n\\nHi ...\"}}\n\
         Keep decisions (2-5 items) and action items (2-6 items) crisp and factual. \
         Make followup_email short, warm, and ready to paste."
    )
}

/// Prompt text for one-click meeting quick actions.
pub fn preset_prompt(preset: QuickPreset) -> &'static str {
    match preset {
        QuickPreset::WhatToSay => {
            "Based on the latest moment in the conversation, what should I say right now? \
             Give me 1 direct suggested response I can say out loud, plus 2-3 brief supporting points."
        }
        QuickPreset::ExplainScreen => {
            "Analyze the attached screenshot in the context of the current conversation. \
             Explain the key thing happening on screen and give me the most useful insight or answer."
        }
        QuickPreset::Summarize => {
            "Summarize the meeting so far: key points discussed, decisions made, and open action items."
        }
        QuickPreset::FollowUp => {
            "Suggest 3 sharp, high-value follow-up questions I can ask right now based on what was just discussed."
        }
        QuickPreset::FactCheck => {
            "Review the latest technical or factual claims made in the transcript (and screenshot if attached). \
             Flag anything inaccurate, missing, or worth clarifying."
        }
    }
}

/// Formats the rolling window of transcript entries for LLM context, bounded by time and char budget.
pub fn format_transcript_context(
    entries: &[TranscriptEntry],
    partial_me: &str,
    partial_call: &str,
    now_ms: u64,
    window_minutes: u32,
    max_chars: usize,
) -> String {
    let window_ms = u64::from(window_minutes).saturating_mul(60_000);
    let cutoff = now_ms.saturating_sub(window_ms);

    let mut lines: Vec<String> = Vec::new();
    for e in entries {
        if e.ts_ms < cutoff || e.text.trim().is_empty() {
            continue;
        }
        let secs_ago = now_ms.saturating_sub(e.ts_ms) / 1000;
        let rel = if secs_ago < 60 {
            format!("-{secs_ago}s")
        } else {
            format!("-{}m{:02}s", secs_ago / 60, secs_ago % 60)
        };
        lines.push(format!("[{rel} {}] {}", e.channel.label(), e.text.trim()));
    }

    if !partial_call.trim().is_empty() {
        lines.push(format!("[live Call] {}", partial_call.trim()));
    }
    if !partial_me.trim().is_empty() {
        lines.push(format!("[live You] {}", partial_me.trim()));
    }

    if lines.is_empty() {
        return String::new();
    }

    // Keep the most recent lines within `max_chars`.
    let mut kept_rev = Vec::new();
    let mut used = 0usize;
    for line in lines.into_iter().rev() {
        let len = line.len() + 1;
        if used + len > max_chars && !kept_rev.is_empty() {
            break;
        }
        used += len;
        kept_rev.push(line);
    }
    kept_rev.reverse();
    kept_rev.join("\n")
}

/// Builds the full user message combining optional playbooks + rolling transcript + user request.
pub fn compose_user_message(user_prompt: &str, transcript_ctx: &str) -> String {
    compose_user_message_with_playbooks(user_prompt, transcript_ctx, &[])
}

/// Builds the full user message with optional `(name, content)` playbook notes included.
pub fn compose_user_message_with_playbooks(
    user_prompt: &str,
    transcript_ctx: &str,
    playbooks: &[(String, String)],
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !playbooks.is_empty() {
        let mut pb = String::from("<playbooks>\n");
        for (name, content) in playbooks {
            pb.push_str(&format!("--- {name} ---\n{}\n", content.trim()));
        }
        pb.push_str("</playbooks>");
        parts.push(pb);
    }
    if !transcript_ctx.trim().is_empty() {
        parts.push(format!(
            "<live_meeting_transcript>\n{transcript_ctx}\n</live_meeting_transcript>"
        ));
    }
    if parts.is_empty() {
        user_prompt.trim().to_string()
    } else {
        parts.push(format!("<request>\n{}\n</request>", user_prompt.trim()));
        parts.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SpeakerChannel;

    #[test]
    fn transcript_context_respects_window_and_budget() {
        let entries = vec![
            TranscriptEntry {
                id: 1,
                ts_ms: 1_000,
                channel: SpeakerChannel::Call,
                text: "too old".into(),
            },
            TranscriptEntry {
                id: 2,
                ts_ms: 950_000,
                channel: SpeakerChannel::Call,
                text: "Can you explain the architecture?".into(),
            },
            TranscriptEntry {
                id: 3,
                ts_ms: 990_000,
                channel: SpeakerChannel::Me,
                text: "Sure, let me walk through it.".into(),
            },
        ];
        let out = format_transcript_context(&entries, "", "and latency?", 1_000_000, 5, 500);
        assert!(!out.contains("too old"));
        assert!(out.contains("[-50s Call] Can you explain the architecture?"));
        assert!(out.contains("[-10s You] Sure, let me walk through it."));
        assert!(out.contains("[live Call] and latency?"));
    }
}
