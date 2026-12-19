// SPDX-License-Identifier: GPL-3.0-or-later
//! Real-time PipeWire microphone capture + ElevenLabs Scribe v2 Realtime WebSocket STT
//! + optional ElevenLabs Flash v2.5 streaming PCM TTS (`pw-play`).

use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{SinkExt, StreamExt};
use lume_dive_core::config::{DiveConfig, resolve_elevenlabs_key};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

const SAMPLE_RATE: u32 = 16_000;
const CHUNK_SAMPLES: usize = 1_600; // 100 ms at 16 kHz mono
const CHUNK_BYTES: usize = CHUNK_SAMPLES * 2;

const ELEVENLABS_WS_BASE: &str =
    "wss://api.elevenlabs.io/v1/speech-to-text/realtime?model_id=scribe_v2_realtime&audio_format=pcm_16000&commit_strategy=vad&vad_silence_threshold_secs=1.1&min_speech_duration_ms=150";

/// Live events emitted by the ElevenLabs voice pipeline.
#[derive(Debug, Clone)]
pub enum VoiceEvent {
    Level(f32),
    Partial(String),
    Committed(String),
    Notice { message: String, is_error: bool },
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ElevenLabsWsMsg {
    Partial(String),
    Final(String),
    Fatal(String),
    Transient(String),
    Ignore,
}

fn scrub_secret(msg: &str, secret: &str) -> String {
    if secret.is_empty() {
        msg.to_string()
    } else {
        msg.replace(secret, "[REDACTED]")
    }
}

fn compute_meter_level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let f = f64::from(s) / 32768.0;
            f * f
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt() as f32;
    if rms <= 0.001 {
        0.0
    } else {
        (rms.sqrt() * 1.6).clamp(0.0, 1.0)
    }
}

fn build_elevenlabs_ws_url(language: &str) -> String {
    let trimmed = language.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return ELEVENLABS_WS_BASE.to_string();
    }
    let clean: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() {
        ELEVENLABS_WS_BASE.to_string()
    } else {
        format!("{ELEVENLABS_WS_BASE}&language_code={clean}")
    }
}

fn parse_elevenlabs_ws_message(raw: &str) -> ElevenLabsWsMsg {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return ElevenLabsWsMsg::Ignore;
    };
    let msg_type = val
        .get("message_type")
        .or_else(|| val.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("");

    match msg_type {
        "partial_transcript" => {
            let text = val
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            ElevenLabsWsMsg::Partial(text)
        }
        "committed_transcript" | "committed_transcript_with_timestamps" => {
            let text = val
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if text.is_empty() {
                ElevenLabsWsMsg::Ignore
            } else {
                ElevenLabsWsMsg::Final(text)
            }
        }
        "auth_error" | "quota_exceeded" | "insufficient_credits" => {
            let detail = val
                .get("error")
                .or_else(|| val.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(msg_type);
            ElevenLabsWsMsg::Fatal(detail.to_string())
        }
        "error" | "transcriber_error" | "input_error" => {
            let detail = val
                .get("error")
                .or_else(|| val.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(msg_type);
            let lower = detail.to_ascii_lowercase();
            if lower.contains("quota")
                || lower.contains("unauthorized")
                || lower.contains("invalid api key")
                || lower.contains("credit")
            {
                ElevenLabsWsMsg::Fatal(detail.to_string())
            } else {
                ElevenLabsWsMsg::Transient(detail.to_string())
            }
        }
        _ => ElevenLabsWsMsg::Ignore,
    }
}

/// Returns `true` if the spoken utterance is a direct voice kill/stop command.
pub fn is_voice_stop_command(text: &str) -> bool {
    let normalized: String = text
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    matches!(
        normalized.trim(),
        "stop"
            | "abort"
            | "cancel"
            | "para"
            | "pare"
            | "parar"
            | "cancela"
            | "cancelar"
            | "aborta"
            | "abortar"
            | "para tudo"
            | "stop everything"
    )
}

/// Runs live PipeWire microphone capture streamed to ElevenLabs Scribe v2 Realtime
/// until `stop_rx` becomes `true` or ElevenLabs rejects auth/quota.
///
/// While `tts_speaking` is `true`, microphone audio is zeroed/muted so TTS playback
/// never feeds back into STT or cancels itself mid-sentence.
pub async fn run_elevenlabs_voice_loop(
    config: DiveConfig,
    tts_speaking: Arc<AtomicBool>,
    mut stop_rx: watch::Receiver<bool>,
    event_tx: mpsc::Sender<VoiceEvent>,
) {
    let Some(api_key) = resolve_elevenlabs_key() else {
        let _ = event_tx
            .send(VoiceEvent::Notice {
                message: "ElevenLabs key not found (checked ELEVENLABS_API_KEY and ~/.config/{lumeos,dive,plume,mt,pyxis-ai}/elevenlabs.key).".into(),
                is_error: true,
            })
            .await;
        let _ = event_tx.send(VoiceEvent::Stopped).await;
        return;
    };

    let (pcm_tx, mut pcm_rx) = mpsc::channel::<Vec<i16>>(32);
    let mic_stop_rx = stop_rx.clone();
    let mic_level_tx = event_tx.clone();
    let mic_device = config.mic_device.clone();
    let mic_tts_flag = Arc::clone(&tts_speaking);

    // Spawn PipeWire microphone reader (`pw-record`).
    let mic_task = tokio::spawn(async move {
        capture_mic_pcm(mic_device, mic_tts_flag, mic_stop_rx, pcm_tx, mic_level_tx).await;
    });

    let url = build_elevenlabs_ws_url(&config.voice_language);
    let mut backoff = Duration::from_millis(500);

    loop {
        if *stop_rx.borrow() {
            break;
        }

        let mut req = match url.as_str().into_client_request() {
            Ok(r) => r,
            Err(err) => {
                let _ = event_tx
                    .send(VoiceEvent::Notice {
                        message: format!("Invalid ElevenLabs WS URL: {err}"),
                        is_error: true,
                    })
                    .await;
                break;
            }
        };
        let Ok(header_val) = HeaderValue::from_str(&api_key) else {
            let _ = event_tx
                .send(VoiceEvent::Notice {
                    message: "ElevenLabs API key contains invalid header characters.".into(),
                    is_error: true,
                })
                .await;
            break;
        };
        req.headers_mut().insert("xi-api-key", header_val);

        match tokio_tungstenite::connect_async(req).await {
            Ok((ws_stream, _)) => {
                log::info!("lume-dive voice: connected to ElevenLabs Scribe v2 Realtime");
                backoff = Duration::from_millis(500);
                let (mut ws_sink, mut ws_source) = ws_stream.split();
                let mut fatal = false;

                loop {
                    tokio::select! {
                        _ = stop_rx.changed() => {
                            if *stop_rx.borrow() {
                                let _ = ws_sink.close().await;
                                break;
                            }
                        }
                        pcm = pcm_rx.recv() => {
                            let Some(samples) = pcm else {
                                let _ = ws_sink.close().await;
                                fatal = true;
                                break;
                            };
                            let mut raw = Vec::with_capacity(samples.len() * 2);
                            for s in samples {
                                raw.extend_from_slice(&s.to_le_bytes());
                            }
                            let payload = json!({
                                "message_type": "input_audio_chunk",
                                "audio_base_64": BASE64.encode(&raw),
                                "commit": false,
                                "sample_rate": SAMPLE_RATE,
                            });
                            if ws_sink.send(Message::Text(payload.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        incoming = ws_source.next() => {
                            match incoming {
                                Some(Ok(Message::Text(txt))) => {
                                    match parse_elevenlabs_ws_message(txt.as_str()) {
                                        ElevenLabsWsMsg::Partial(t) => {
                                            if !tts_speaking.load(Ordering::Acquire) {
                                                let _ = event_tx.send(VoiceEvent::Partial(t)).await;
                                            }
                                        }
                                        ElevenLabsWsMsg::Final(t) => {
                                            let _ = event_tx.send(VoiceEvent::Partial(String::new())).await;
                                            if !tts_speaking.load(Ordering::Acquire) {
                                                let _ = event_tx.send(VoiceEvent::Committed(t)).await;
                                            }
                                        }
                                        ElevenLabsWsMsg::Fatal(detail) => {
                                            let _ = event_tx.send(VoiceEvent::Notice {
                                                message: format!("ElevenLabs error: {}", scrub_secret(&detail, &api_key)),
                                                is_error: true,
                                            }).await;
                                            fatal = true;
                                            break;
                                        }
                                        ElevenLabsWsMsg::Transient(detail) => {
                                            log::warn!("ElevenLabs transient STT error: {}", scrub_secret(&detail, &api_key));
                                        }
                                        ElevenLabsWsMsg::Ignore => {}
                                    }
                                }
                                Some(Ok(Message::Close(_))) | None => break,
                                Some(Err(err)) => {
                                    log::warn!("ElevenLabs WS error: {}", scrub_secret(&err.to_string(), &api_key));
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }

                if fatal || *stop_rx.borrow() {
                    break;
                }
            }
            Err(err) => {
                let clean = scrub_secret(&err.to_string(), &api_key);
                log::warn!("ElevenLabs WS connect failed: {clean}");
                let _ = event_tx
                    .send(VoiceEvent::Notice {
                        message: format!("ElevenLabs reconnect pending: {clean}"),
                        is_error: true,
                    })
                    .await;
            }
        }

        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(Duration::from_secs(8));
    }

    mic_task.abort();
    let _ = event_tx.send(VoiceEvent::Level(0.0)).await;
    let _ = event_tx.send(VoiceEvent::Partial(String::new())).await;
    let _ = event_tx.send(VoiceEvent::Stopped).await;
}

async fn capture_mic_pcm(
    mic_device: Option<String>,
    tts_speaking: Arc<AtomicBool>,
    mut stop_rx: watch::Receiver<bool>,
    pcm_tx: mpsc::Sender<Vec<i16>>,
    event_tx: mpsc::Sender<VoiceEvent>,
) {
    let mut cmd = Command::new("pw-record");
    cmd.args([
        "--rate",
        "16000",
        "--channels",
        "1",
        "--format",
        "s16",
        "--raw",
    ]);
    if let Some(dev) = mic_device
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "default")
    {
        cmd.args(["--target", dev]);
    }
    cmd.args(["-P", "node.name=lume-dive-mic", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            let _ = event_tx
                .send(VoiceEvent::Notice {
                    message: format!("Failed to start pw-record: {err}"),
                    is_error: true,
                })
                .await;
            return;
        }
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        return;
    };

    let mut buf = vec![0u8; CHUNK_BYTES];
    loop {
        let mut filled = 0usize;
        while filled < CHUNK_BYTES {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        let _ = child.kill().await;
                        return;
                    }
                }
                res = stdout.read(&mut buf[filled..]) => {
                    match res {
                        Ok(0) => {
                            let _ = child.kill().await;
                            return;
                        }
                        Ok(n) => filled += n,
                        Err(_) => {
                            let _ = child.kill().await;
                            return;
                        }
                    }
                }
            }
        }

        let mut samples = Vec::with_capacity(CHUNK_SAMPLES);
        if tts_speaking.load(Ordering::Acquire) {
            // Send silence while TTS is playing so speaker audio never echoes into ElevenLabs STT.
            samples.resize(CHUNK_SAMPLES, 0);
            let _ = event_tx.try_send(VoiceEvent::Level(0.0));
        } else {
            for pair in buf.chunks_exact(2) {
                samples.push(i16::from_le_bytes([pair[0], pair[1]]));
            }
            let level = compute_meter_level(&samples);
            let _ = event_tx.try_send(VoiceEvent::Level(level));
        }
        if pcm_tx.send(samples).await.is_err() {
            let _ = child.kill().await;
            return;
        }
    }
}

/// Streams a short spoken reply via ElevenLabs (`pcm_24000`, default `eleven_v4_turbo`)
/// chunk-by-chunk directly into `pw-play`.
/// Sets `tts_speaking = true` for the duration of playback plus a 350 ms echo-decay tail.
pub async fn speak_reply_elevenlabs(
    voice_id: String,
    model_id: String,
    language_code: String,
    text: String,
    tts_speaking: Arc<AtomicBool>,
    mut cancel_rx: watch::Receiver<bool>,
) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let Some(api_key) = resolve_elevenlabs_key() else {
        return;
    };

    tts_speaking.store(true, Ordering::Release);
    struct SpeakGuard(Arc<AtomicBool>);
    impl Drop for SpeakGuard {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let _guard = SpeakGuard(Arc::clone(&tts_speaking));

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

    // Shared client: reusing the connection saves a TLS handshake before every reply.
    static HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let requested = std::time::Instant::now();
    let resp = match HTTP
        .get_or_init(reqwest::Client::new)
        .post(&url)
        .header("xi-api-key", &api_key)
        .header("content-type", "application/json")
        .timeout(Duration::from_secs(30))
        .json(&body)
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

    let mut player = match Command::new("pw-play")
        .args([
            "--raw",
            "--rate",
            "24000",
            "--channels",
            "1",
            "--format",
            "s16",
            "-P",
            "node.name=lume-dive-tts",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            log::warn!("Failed to spawn pw-play for TTS: {err}");
            return;
        }
    };

    let Some(mut stdin) = player.stdin.take() else {
        let _ = player.kill().await;
        return;
    };

    let mut stream = resp.bytes_stream();
    let mut started = false;
    loop {
        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    let _ = player.kill().await;
                    return;
                }
            }
            chunk = stream.next() => {
                match chunk {
                    Some(Ok(bytes)) => {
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
                        if stdin.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    Some(Err(_)) | None => break,
                }
            }
        }
    }
    drop(stdin);
    let _ = player.wait().await;
    // Brief room-echo guard so the speaker tail doesn't leak back into the microphone.
    tokio::time::sleep(Duration::from_millis(400)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_elevenlabs_realtime_messages() {
        assert_eq!(
            parse_elevenlabs_ws_message(r#"{"message_type":"partial_transcript","text":"abre o firefox"}"#),
            ElevenLabsWsMsg::Partial("abre o firefox".into())
        );
        assert_eq!(
            parse_elevenlabs_ws_message(r#"{"message_type":"committed_transcript","text":"abre o firefox"}"#),
            ElevenLabsWsMsg::Final("abre o firefox".into())
        );
        assert_eq!(
            parse_elevenlabs_ws_message(r#"{"message_type":"quota_exceeded","error":"out of credits"}"#),
            ElevenLabsWsMsg::Fatal("out of credits".into())
        );
    }

    #[test]
    fn detects_barge_in_stop_commands() {
        assert!(is_voice_stop_command("Para!"));
        assert!(is_voice_stop_command("stop"));
        assert!(is_voice_stop_command("cancela."));
        assert!(!is_voice_stop_command("para de chover no firefox"));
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
