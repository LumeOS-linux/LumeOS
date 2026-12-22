// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared pieces of the voice: what a voice session tells the daemon, the microphone gate, the stop
//! words, and the spoken reply through ElevenLabs TTS (`pw-play`). The ears are `scribe.rs` and
//! `eleven_realtime.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::json;
use tokio::sync::{mpsc, watch};

use crate::speaker;

/// What a voice session tells the daemon besides speech: the level, the words so far, notices.
#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Level(f32),
    Partial(String),
    Notice { message: String, is_error: bool },
    Stopped,
}

fn scrub_secret(msg: &str, secret: &str) -> String {
    if secret.is_empty() {
        msg.to_string()
    } else {
        msg.replace(secret, "[REDACTED]")
    }
}

/// Returns `true` if the spoken utterance is a direct voice kill/stop command.
pub fn is_voice_stop_command(text: &str) -> bool {
    /// Words that ask to stop.
    const STOP: &[&str] = &[
        "stop", "abort", "cancel", "para", "pare", "parar", "parou", "chega", "cancela", "cancelar",
        "cancele", "aborta", "abortar", "espera", "espere", "segura",
    ];
    /// Words that go along with them: "pode parar", "para tudo, Dive", "espera aí".
    const ALONG: &[&str] = &[
        "pode", "por", "favor", "ok", "dive", "lume", "ai", "aí", "agora", "já", "ja", "tudo", "isso",
        "um", "pouco", "só", "so", "everything", "please", "now", "ei", "opa", "calma",
    ];
    let normalized: String = text
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let words: Vec<&str> = normalized.split_whitespace().collect();
    words.iter().any(|w| STOP.contains(w)) && words.iter().all(|w| STOP.contains(w) || ALONG.contains(w))
}

/// Runs live PipeWire microphone capture streamed to ElevenLabs Scribe v2 Realtime
/// until `stop_rx` becomes `true` or ElevenLabs rejects auth/quota.
///
/// While the [`MicGate`] is closed, silence is sent instead of the microphone, so the assistant
/// never hears itself.
/// How long the room keeps sounding after the speaker stops.
pub const ECHO_TAIL: Duration = Duration::from_millis(350);

/// Closes the microphone while the assistant is audible, unless the user talks over it.
///
/// It counts the sounds instead of holding a flag: when a reply replaced another, the old one used
/// to clear the flag on its way out, with the new one already playing. Dive then heard its own
/// sentence as a request, dropped what it was doing and acted on it.
#[derive(Default)]
pub struct MicGate {
    speaking: AtomicUsize,
    talked_over: watch::Sender<bool>,
}

/// The microphone stays closed until every one of these is gone.
pub struct MicHold(Arc<MicGate>);

impl MicGate {
    pub fn close(self: &Arc<Self>) -> MicHold {
        self.speaking.fetch_add(1, Ordering::AcqRel);
        MicHold(Arc::clone(self))
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking.load(Ordering::Acquire) > 0
    }

    /// The microphone found out whether someone is talking over the reply.
    pub fn talk_over(&self, yes: bool) {
        self.talked_over.send_if_modified(|now| std::mem::replace(now, yes) != yes);
    }

    /// Tells the speaker when to be quiet and listen.
    pub fn watch(&self) -> watch::Receiver<bool> {
        self.talked_over.subscribe()
    }

    #[cfg(test)]
    pub fn is_closed(&self) -> bool {
        self.is_speaking() && !*self.talked_over.borrow()
    }
}

impl Drop for MicHold {
    fn drop(&mut self) {
        self.0.speaking.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Streams a short spoken reply via ElevenLabs (`pcm_24000`, default `eleven_v4_turbo`)
/// chunk-by-chunk directly into `pw-play`.
/// The microphone closes when the sound starts, not while the speech is being made, so the user can
/// still talk over a reply that has not begun.
pub async fn speak_reply_elevenlabs(
    voice_id: String,
    model_id: String,
    language_code: String,
    text: String,
    mic_gate: Arc<MicGate>,
    cancel_rx: watch::Receiver<bool>,
) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let Some(api_key) = crate::session::voice_key() else {
        return;
    };

    // Keep spoken TTS concise (first ~420 chars).
    let spoken: String = trimmed.chars().take(420).collect();
    let effective_model = if model_id.trim().is_empty() {
        "eleven_v4_turbo"
    } else {
        model_id.trim()
    };
    let url = format!(
        "https://api.elevenlabs.io/v1/text-to-speech/{}/stream?output_format=pcm_24000{}",
        voice_id.trim(),
        // Eleven v4 models reject this parameter with HTTP 400, which used to mute every reply.
        if effective_model.contains("v4") { "" } else { "&optimize_streaming_latency=3" }
    );
    let mut body = json!({
        "text": spoken,
        "model_id": effective_model,
        "voice_settings": {
            "stability": 0.45,
            "similarity_boost": 0.80,
            "use_speaker_boost": true
        }
    });
    let lang = language_code.trim();
    if !lang.is_empty()
        && !lang.eq_ignore_ascii_case("auto")
        && effective_model != "eleven_multilingual_v2"
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("language_code".to_string(), json!(lang));
    }

    if crate::session::reach("voice service").is_err() {
        return;
    }
    let told = crate::outlet::tell(crate::outlet::Way::Voice, "speech", body);
    let Some(body) = told.now() else { return };
    // Shared client: reusing the connection saves a TLS handshake before every reply.
    static HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let requested = std::time::Instant::now();
    let resp = match HTTP
        .get_or_init(reqwest::Client::new)
        .post(&url)
        .header("xi-api-key", &api_key)
        .header("content-type", "application/json")
        .timeout(Duration::from_secs(30))
        .json(body)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            let status = r.status();
            let detail: String = scrub_secret(&r.text().await.unwrap_or_default(), &api_key)
                .chars()
                .take(400)
                .collect();
            log::warn!("ElevenLabs TTS ({effective_model}) returned HTTP {status}: {detail}");
            crate::trace::emit(
                "tts.failed",
                json!({ "model": effective_model, "error": format!("HTTP {status}: {detail}") }),
            );
            return;
        }
        Err(err) => {
            log::warn!(
                "ElevenLabs TTS request failed: {}",
                scrub_secret(&err.to_string(), &api_key)
            );
            return;
        }
    };

    if *cancel_rx.borrow() {
        return;
    }
    let (sound_tx, sound_rx) = mpsc::unbounded_channel();
    let receive = async move {
        let mut stream = resp.bytes_stream();
        let mut started = false;
        while let Some(Ok(bytes)) = stream.next().await {
            if !started {
                started = true;
                crate::trace::emit(
                    "tts.first_audio",
                    json!({
                        "model": effective_model,
                        "ms": requested.elapsed().as_millis() as u64,
                    }),
                );
            }
            if sound_tx.send(bytes.to_vec()).is_err() {
                break;
            }
        }
    };
    // Ends with the sound or with the cancellation, whichever comes first.
    let play = speaker::play("lume-dive-tts", sound_rx, mic_gate, cancel_rx);
    tokio::join!(receive, play);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_reply_does_not_open_the_microphone_under_the_new_one() {
        let gate = Arc::new(MicGate::default());
        let old = gate.close();
        let new = gate.close();
        drop(old);
        assert!(gate.is_closed());
        drop(new);
        assert!(!gate.is_closed());
    }

    #[test]
    fn detects_barge_in_stop_commands() {
        assert!(is_voice_stop_command("Para!"));
        assert!(is_voice_stop_command("stop"));
        assert!(is_voice_stop_command("cancela."));
        assert!(!is_voice_stop_command("para de chover no firefox"));
        assert!(is_voice_stop_command("Pode parar."));
        assert!(is_voice_stop_command("Para, para!"));
        assert!(is_voice_stop_command("Espera aí, Dive"));
        assert!(!is_voice_stop_command("não para"));
        assert!(!is_voice_stop_command("pode continuar"));
    }

    #[test]
    fn scrubs_api_key_from_errors() {
        let leaked = "failed with sk_test_secret_123 in header";
        assert_eq!(
            scrub_secret(leaked, "sk_test_secret_123"),
            "failed with [REDACTED] in header"
        );
    }
}
