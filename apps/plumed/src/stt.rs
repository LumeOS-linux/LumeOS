// SPDX-License-Identifier: GPL-3.0-or-later
//! Cloud speech-to-text engine supporting ElevenLabs Realtime WebSocket,
//! ElevenLabs Batch, Groq Whisper, OpenAI Transcribe, and Pyxis Dictation,
//! with a zero-ML pure-Rust RMS energy VAD chunker.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{SinkExt, StreamExt};
use plume_core::config::ResolvedSecrets;
use plume_core::types::{SpeakerChannel, SttProvider};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

use crate::audio::{SAMPLE_RATE, compute_rms};

const ELEVENLABS_WS_BASE: &str =
    "wss://api.elevenlabs.io/v1/speech-to-text/realtime?model_id=scribe_v2_realtime&audio_format=pcm_16000&commit_strategy=vad";
const ELEVENLABS_BATCH_URL: &str = "https://api.elevenlabs.io/v1/speech-to-text";
const GROQ_STT_URL: &str = "https://api.groq.com/openai/v1/audio/transcriptions";
const OPENAI_STT_URL: &str = "https://api.openai.com/v1/audio/transcriptions";

/// Events emitted by an STT pipeline back to the daemon.
#[derive(Debug, Clone)]
pub enum SttEvent {
    Partial { channel: SpeakerChannel, text: String },
    Final { channel: SpeakerChannel, text: String },
    Notice { message: String, is_error: bool },
}

/// Runtime parameters for a live STT channel.
#[derive(Debug, Clone)]
pub struct SttChannelConfig {
    pub channel: SpeakerChannel,
    pub provider: SttProvider,
    pub language: String,
    pub pyxis_hub_url: String,
    pub pyxis_hub_reachable: bool,
    pub secrets: ResolvedSecrets,
}

/// Encodes 16 kHz mono signed 16-bit little-endian PCM samples into a complete RIFF/WAVE buffer.
pub fn encode_wav_16k_mono_i16(samples: &[i16]) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let sample_rate = SAMPLE_RATE;
    let channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let byte_rate = sample_rate * u32::from(channels) * u32::from(bits_per_sample / 8);
    let block_align = channels * (bits_per_sample / 8);

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format tag
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Pure-Rust RMS energy VAD chunker for REST/batch STT providers.
///
/// Buffers speech whenever linear RMS exceeds `rms_threshold`, includes a short
/// pre-roll window so word onsets are not clipped, flushes after `silence_flush_ms`
/// of trailing silence or `max_utterance_ms`, and drops clips shorter than `min_utterance_ms`.
#[derive(Debug, Clone)]
pub struct VadChunker {
    sample_rate: u32,
    rms_threshold: f32,
    silence_flush_samples: usize,
    max_utterance_samples: usize,
    min_utterance_samples: usize,
    pre_roll_max_samples: usize,
    pre_roll: VecDeque<i16>,
    buffer: Vec<i16>,
    in_speech: bool,
    speech_samples: usize,
    trailing_silence_samples: usize,
}

impl Default for VadChunker {
    fn default() -> Self {
        Self::new(SAMPLE_RATE, 0.012, 700, 8_000, 400)
    }
}

impl VadChunker {
    pub fn new(
        sample_rate: u32,
        rms_threshold: f32,
        silence_flush_ms: u32,
        max_utterance_ms: u32,
        min_utterance_ms: u32,
    ) -> Self {
        let sr = sample_rate.max(1) as usize;
        let ms_to_samples = |ms: u32| (sr * ms as usize) / 1000;
        Self {
            sample_rate,
            rms_threshold,
            silence_flush_samples: ms_to_samples(silence_flush_ms),
            max_utterance_samples: ms_to_samples(max_utterance_ms),
            min_utterance_samples: ms_to_samples(min_utterance_ms),
            pre_roll_max_samples: ms_to_samples(200),
            pre_roll: VecDeque::new(),
            buffer: Vec::new(),
            in_speech: false,
            speech_samples: 0,
            trailing_silence_samples: 0,
        }
    }

    /// Feeds one PCM chunk and returns a finished utterance when a speech boundary is reached.
    pub fn push(&mut self, samples: &[i16]) -> Option<Vec<i16>> {
        if samples.is_empty() {
            return None;
        }
        let rms = compute_rms(samples);
        let voiced = rms >= self.rms_threshold;

        if !self.in_speech {
            if voiced {
                self.in_speech = true;
                self.trailing_silence_samples = 0;
                self.speech_samples = samples.len();
                self.buffer.clear();
                self.buffer.extend(self.pre_roll.drain(..));
                self.buffer.extend_from_slice(samples);
            } else {
                for &s in samples {
                    self.pre_roll.push_back(s);
                }
                while self.pre_roll.len() > self.pre_roll_max_samples {
                    self.pre_roll.pop_front();
                }
                return None;
            }
        } else {
            self.buffer.extend_from_slice(samples);
            if voiced {
                self.speech_samples += samples.len();
                self.trailing_silence_samples = 0;
            } else {
                self.trailing_silence_samples += samples.len();
            }
        }

        let hit_silence_end = self.trailing_silence_samples >= self.silence_flush_samples;
        let hit_max_len = self.buffer.len() >= self.max_utterance_samples;

        if hit_silence_end || hit_max_len {
            return self.take_if_valid();
        }
        None
    }

    /// Flushes any remaining buffered speech at end-of-stream if it meets minimum length.
    pub fn flush(&mut self) -> Option<Vec<i16>> {
        if !self.in_speech {
            return None;
        }
        self.take_if_valid()
    }

    fn take_if_valid(&mut self) -> Option<Vec<i16>> {
        let _ = self.sample_rate;
        let valid = self.speech_samples >= self.min_utterance_samples
            && self.buffer.len() >= self.min_utterance_samples;
        let out = if valid {
            Some(std::mem::take(&mut self.buffer))
        } else {
            self.buffer.clear();
            None
        };
        self.in_speech = false;
        self.speech_samples = 0;
        self.trailing_silence_samples = 0;
        out
    }
}

/// Runs the STT pipeline for a single speaker channel until `pcm_rx` closes.
pub async fn run_stt_channel(
    client: reqwest::Client,
    cfg: SttChannelConfig,
    mut pcm_rx: mpsc::Receiver<Vec<i16>>,
    event_tx: mpsc::Sender<SttEvent>,
) {
    match cfg.provider {
        SttProvider::ElevenLabsRealtime => {
            if let Some(fallback) =
                run_elevenlabs_realtime(&cfg, &mut pcm_rx, &event_tx).await
            {
                let mut fb_cfg = cfg;
                fb_cfg.provider = fallback;
                run_batch_vad_loop(client, fb_cfg, pcm_rx, event_tx).await;
            }
        }
        _ => {
            run_batch_vad_loop(client, cfg, pcm_rx, event_tx).await;
        }
    }
}

fn normalized_lang(language: &str) -> Option<&str> {
    let trimmed = language.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(trimmed)
    }
}

fn build_elevenlabs_ws_url(language: &str) -> String {
    if let Some(lang) = normalized_lang(language) {
        let clean: String = lang
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if !clean.is_empty() {
            return format!("{ELEVENLABS_WS_BASE}&language_code={clean}");
        }
    }
    ELEVENLABS_WS_BASE.to_string()
}

fn pick_fallback_batch_provider(
    secrets: &ResolvedSecrets,
    pyxis_hub_reachable: bool,
) -> Option<SttProvider> {
    for candidate in [
        SttProvider::GroqWhisper,
        SttProvider::OpenAiWhisper,
        SttProvider::PyxisDictation,
    ] {
        if secrets.has_stt(candidate, pyxis_hub_reachable) {
            return Some(candidate);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ElevenLabsWsMsg {
    Partial(String),
    Final(String),
    FatalAuthOrQuota(String),
    TransientError(String),
    Ignore,
}

pub(crate) fn parse_elevenlabs_ws_message(raw: &str) -> ElevenLabsWsMsg {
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
            ElevenLabsWsMsg::FatalAuthOrQuota(detail.to_string())
        }
        "error" | "transcriber_error" | "input_error" => {
            let detail = val
                .get("error")
                .or_else(|| val.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(msg_type);
            let lower = detail.to_lowercase();
            if lower.contains("quota")
                || lower.contains("unauthorized")
                || lower.contains("invalid api key")
                || lower.contains("credit")
            {
                ElevenLabsWsMsg::FatalAuthOrQuota(detail.to_string())
            } else {
                ElevenLabsWsMsg::TransientError(detail.to_string())
            }
        }
        _ => ElevenLabsWsMsg::Ignore,
    }
}

/// Runs ElevenLabs Realtime WebSocket STT with automatic reconnect backoff.
/// Returns `Some(fallback_provider)` if ElevenLabs rejected the key/quota and a fallback is available.
async fn run_elevenlabs_realtime(
    cfg: &SttChannelConfig,
    pcm_rx: &mut mpsc::Receiver<Vec<i16>>,
    event_tx: &mpsc::Sender<SttEvent>,
) -> Option<SttProvider> {
    let Some(api_key) = cfg.secrets.elevenlabs.as_deref() else {
        let fb = pick_fallback_batch_provider(&cfg.secrets, cfg.pyxis_hub_reachable);
        let msg = match fb {
            Some(p) => format!(
                "No ElevenLabs API key configured; falling back to {}.",
                p.label()
            ),
            None => "No ElevenLabs API key found. Add ~/.config/plume/elevenlabs.key or set ELEVENLABS_API_KEY.".to_string(),
        };
        let _ = event_tx
            .send(SttEvent::Notice {
                message: msg,
                is_error: fb.is_none(),
            })
            .await;
        return fb;
    };

    let url = build_elevenlabs_ws_url(&cfg.language);
    let mut backoff = Duration::from_millis(500);
    const MAX_BACKOFF: Duration = Duration::from_secs(10);

    loop {
        let mut req = match url.as_str().into_client_request() {
            Ok(r) => r,
            Err(e) => {
                let _ = event_tx
                    .send(SttEvent::Notice {
                        message: format!("Invalid ElevenLabs WebSocket request: {e}"),
                        is_error: true,
                    })
                    .await;
                return None;
            }
        };
        let header_val = match HeaderValue::from_str(api_key) {
            Ok(v) => v,
            Err(_) => {
                let _ = event_tx
                    .send(SttEvent::Notice {
                        message: "ElevenLabs API key contains invalid header characters.".to_string(),
                        is_error: true,
                    })
                    .await;
                return None;
            }
        };
        req.headers_mut().insert("xi-api-key", header_val);

        match tokio_tungstenite::connect_async(req).await {
            Ok((ws_stream, _resp)) => {
                log::info!(
                    "stt ({:?}): connected to ElevenLabs Realtime WebSocket",
                    cfg.channel
                );
                backoff = Duration::from_millis(500);

                let (mut ws_sink, mut ws_source) = ws_stream.split();
                let mut stream_closed_by_caller = false;
                let mut fatal_reason: Option<String> = None;

                loop {
                    tokio::select! {
                        pcm = pcm_rx.recv() => {
                            let Some(samples) = pcm else {
                                stream_closed_by_caller = true;
                                break;
                            };
                            let mut raw_bytes = Vec::with_capacity(samples.len() * 2);
                            for s in samples {
                                raw_bytes.extend_from_slice(&s.to_le_bytes());
                            }
                            let b64 = BASE64.encode(&raw_bytes);
                            let payload = json!({
                                "message_type": "input_audio_chunk",
                                "audio_base_64": b64,
                                "commit": false,
                                "sample_rate": SAMPLE_RATE,
                            });
                            if ws_sink.send(Message::Text(payload.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        incoming = ws_source.next() => {
                            match incoming {
                                Some(Ok(Message::Text(text))) => {
                                    match parse_elevenlabs_ws_message(text.as_str()) {
                                        ElevenLabsWsMsg::Partial(t) => {
                                            let _ = event_tx.send(SttEvent::Partial {
                                                channel: cfg.channel,
                                                text: t,
                                            }).await;
                                        }
                                        ElevenLabsWsMsg::Final(t) => {
                                            let _ = event_tx.send(SttEvent::Final {
                                                channel: cfg.channel,
                                                text: t,
                                            }).await;
                                        }
                                        ElevenLabsWsMsg::FatalAuthOrQuota(reason) => {
                                            fatal_reason = Some(scrub_secret(&reason, api_key));
                                            break;
                                        }
                                        ElevenLabsWsMsg::TransientError(err) => {
                                            log::warn!("stt ({:?}): ElevenLabs WS error: {}", cfg.channel, scrub_secret(&err, api_key));
                                        }
                                        ElevenLabsWsMsg::Ignore => {}
                                    }
                                }
                                Some(Ok(Message::Ping(data))) => {
                                    let _ = ws_sink.send(Message::Pong(data)).await;
                                }
                                Some(Ok(Message::Close(_))) | None => {
                                    break;
                                }
                                Some(Err(e)) => {
                                    log::warn!("stt ({:?}): ElevenLabs WS read error: {}", cfg.channel, scrub_secret(&e.to_string(), api_key));
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }

                let _ = ws_sink.close().await;

                if let Some(reason) = fatal_reason {
                    let fb = pick_fallback_batch_provider(&cfg.secrets, cfg.pyxis_hub_reachable);
                    let notice = match fb {
                        Some(p) => format!(
                            "ElevenLabs Realtime rejected ({reason}); falling back to {}.",
                            p.label()
                        ),
                        None => format!("ElevenLabs Realtime rejected ({reason})."),
                    };
                    let _ = event_tx
                        .send(SttEvent::Notice {
                            message: notice,
                            is_error: true,
                        })
                        .await;
                    return fb;
                }

                if stream_closed_by_caller {
                    return None;
                }
            }
            Err(err) => {
                let is_fatal_http = match &err {
                    tokio_tungstenite::tungstenite::Error::Http(resp) => {
                        let code = resp.status().as_u16();
                        matches!(code, 401 | 402 | 403 | 429)
                    }
                    _ => false,
                };
                let safe_err = scrub_secret(&err.to_string(), api_key);
                if is_fatal_http {
                    let fb = pick_fallback_batch_provider(&cfg.secrets, cfg.pyxis_hub_reachable);
                    let notice = match fb {
                        Some(p) => format!(
                            "ElevenLabs Realtime rejected key/quota ({safe_err}); falling back to {}.",
                            p.label()
                        ),
                        None => format!(
                            "ElevenLabs Realtime rejected key/quota ({safe_err}). Check API key or credits."
                        ),
                    };
                    let _ = event_tx
                        .send(SttEvent::Notice {
                            message: notice,
                            is_error: true,
                        })
                        .await;
                    return fb;
                }
                log::warn!(
                    "stt ({:?}): ElevenLabs WS connect failed ({safe_err}); retrying in {:?}",
                    cfg.channel,
                    backoff
                );
            }
        }

        // Wait backoff while draining/discarding audio so capture never stalls.
        let deadline = tokio::time::Instant::now() + backoff;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                pcm = pcm_rx.recv() => {
                    if pcm.is_none() {
                        return None;
                    }
                }
            }
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

async fn run_batch_vad_loop(
    client: reqwest::Client,
    cfg: SttChannelConfig,
    mut pcm_rx: mpsc::Receiver<Vec<i16>>,
    event_tx: mpsc::Sender<SttEvent>,
) {
    if !cfg.secrets.has_stt(cfg.provider, cfg.pyxis_hub_reachable) {
        let _ = event_tx
            .send(SttEvent::Notice {
                message: format!(
                    "{} is not configured or reachable. Check credentials in Settings.",
                    cfg.provider.label()
                ),
                is_error: true,
            })
            .await;
        return;
    }

    let mut chunker = VadChunker::default();
    let sem = Arc::new(Semaphore::new(2));

    while let Some(samples) = pcm_rx.recv().await {
        if let Some(utterance) = chunker.push(&samples) {
            dispatch_batch_utterance(&client, &cfg, &sem, &event_tx, utterance);
        }
    }

    if let Some(utterance) = chunker.flush() {
        dispatch_batch_utterance(&client, &cfg, &sem, &event_tx, utterance);
    }
}

fn dispatch_batch_utterance(
    client: &reqwest::Client,
    cfg: &SttChannelConfig,
    sem: &Arc<Semaphore>,
    event_tx: &mpsc::Sender<SttEvent>,
    utterance: Vec<i16>,
) {
    let client = client.clone();
    let cfg = cfg.clone();
    let sem = sem.clone();
    let event_tx = event_tx.clone();

    tokio::spawn(async move {
        let Ok(_permit) = sem.acquire_owned().await else {
            return;
        };
        let wav = encode_wav_16k_mono_i16(&utterance);
        match transcribe_wav_with_provider(
            &client,
            cfg.provider,
            wav,
            &cfg.language,
            &cfg.pyxis_hub_url,
            &cfg.secrets,
        )
        .await
        {
            Ok(text) => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    let _ = event_tx
                        .send(SttEvent::Final {
                            channel: cfg.channel,
                            text: trimmed.to_string(),
                        })
                        .await;
                }
            }
            Err(err) => {
                log::warn!("stt batch ({:?}, {:?}): {err}", cfg.channel, cfg.provider);
                let _ = event_tx
                    .send(SttEvent::Notice {
                        message: format!("{} STT error: {err}", cfg.provider.label()),
                        is_error: true,
                    })
                    .await;
            }
        }
    });
}

/// One-shot helper used by composer voice dictation (`DictateStart` / `DictateStop`).
///
/// Prefers `PyxisDictation` when the local Pyxis hub is reachable, then ElevenLabs, Groq, OpenAI.
pub async fn transcribe_clip(
    client: &reqwest::Client,
    wav_bytes: Vec<u8>,
    language: &str,
    pyxis_hub_url: &str,
    pyxis_hub_reachable: bool,
    secrets: &ResolvedSecrets,
) -> Result<String, String> {
    let mut candidates = Vec::new();
    if pyxis_hub_reachable {
        candidates.push(SttProvider::PyxisDictation);
    }
    if secrets.elevenlabs.is_some() {
        candidates.push(SttProvider::ElevenLabsBatch);
    }
    if secrets.groq.is_some() {
        candidates.push(SttProvider::GroqWhisper);
    }
    if secrets.openai.is_some() {
        candidates.push(SttProvider::OpenAiWhisper);
    }

    if candidates.is_empty() {
        return Err(
            "No speech-to-text provider available. Configure ElevenLabs, Groq, OpenAI, or start Pyxis hub."
                .to_string(),
        );
    }

    let mut last_err = String::new();
    for provider in candidates {
        match transcribe_wav_with_provider(
            client,
            provider,
            wav_bytes.clone(),
            language,
            pyxis_hub_url,
            secrets,
        )
        .await
        {
            Ok(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return Err("Silence: no words recognized.".to_string());
                }
                return Ok(trimmed.to_string());
            }
            Err(err) => {
                log::warn!("dictation transcribe via {:?} failed: {err}", provider);
                last_err = err;
            }
        }
    }

    Err(last_err)
}

async fn transcribe_wav_with_provider(
    client: &reqwest::Client,
    provider: SttProvider,
    wav_bytes: Vec<u8>,
    language: &str,
    pyxis_hub_url: &str,
    secrets: &ResolvedSecrets,
) -> Result<String, String> {
    match provider {
        SttProvider::ElevenLabsBatch | SttProvider::ElevenLabsRealtime => {
            let key = secrets
                .elevenlabs
                .as_deref()
                .ok_or_else(|| "Missing ElevenLabs API key".to_string())?;
            let part = Part::bytes(wav_bytes)
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .map_err(|e| e.to_string())?;
            let mut form = Form::new()
                .part("file", part)
                .text("model_id", "scribe_v2");
            if let Some(lang) = normalized_lang(language) {
                form = form.text("language_code", lang.to_string());
            }
            let resp = client
                .post(ELEVENLABS_BATCH_URL)
                .header("xi-api-key", key)
                .multipart(form)
                .timeout(Duration::from_secs(45))
                .send()
                .await
                .map_err(|e| scrub_secret(&format!("ElevenLabs request failed: {e}"), key))?;
            parse_stt_json_response(resp, "ElevenLabs", key).await
        }
        SttProvider::GroqWhisper => {
            let key = secrets
                .groq
                .as_deref()
                .ok_or_else(|| "Missing Groq API key".to_string())?;
            let part = Part::bytes(wav_bytes)
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .map_err(|e| e.to_string())?;
            let mut form = Form::new()
                .part("file", part)
                .text("model", "whisper-large-v3-turbo");
            if let Some(lang) = normalized_lang(language) {
                form = form.text("language", lang.to_string());
            }
            let resp = client
                .post(GROQ_STT_URL)
                .bearer_auth(key)
                .multipart(form)
                .timeout(Duration::from_secs(45))
                .send()
                .await
                .map_err(|e| scrub_secret(&format!("Groq request failed: {e}"), key))?;
            parse_stt_json_response(resp, "Groq Whisper", key).await
        }
        SttProvider::OpenAiWhisper => {
            let key = secrets
                .openai
                .as_deref()
                .ok_or_else(|| "Missing OpenAI API key".to_string())?;
            let part = Part::bytes(wav_bytes)
                .file_name("audio.wav")
                .mime_str("audio/wav")
                .map_err(|e| e.to_string())?;
            let mut form = Form::new()
                .part("file", part)
                .text("model", "gpt-4o-mini-transcribe");
            if let Some(lang) = normalized_lang(language) {
                form = form.text("language", lang.to_string());
            }
            let resp = client
                .post(OPENAI_STT_URL)
                .bearer_auth(key)
                .multipart(form)
                .timeout(Duration::from_secs(45))
                .send()
                .await
                .map_err(|e| scrub_secret(&format!("OpenAI request failed: {e}"), key))?;
            parse_stt_json_response(resp, "OpenAI STT", key).await
        }
        SttProvider::PyxisDictation => {
            let base = pyxis_hub_url.trim_end_matches('/');
            let url = format!("{base}/api/dictation/transcribe");
            let resp = client
                .post(&url)
                .header("Content-Type", "audio/wav")
                .body(wav_bytes)
                .timeout(Duration::from_secs(60))
                .send()
                .await
                .map_err(|e| format!("Pyxis dictation request failed: {e}"))?;
            parse_stt_json_response(resp, "Pyxis Speech", "").await
        }
    }
}

async fn parse_stt_json_response(
    resp: reqwest::Response,
    label: &str,
    secret: &str,
) -> Result<String, String> {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = extract_error_detail(&body);
        let msg = if detail.is_empty() {
            format!("{label} returned HTTP {}", status.as_u16())
        } else {
            format!("{label} returned HTTP {}: {detail}", status.as_u16())
        };
        return Err(scrub_secret(&msg, secret));
    }
    let parsed: Value = serde_json::from_str(&body)
        .map_err(|_| format!("Invalid JSON response from {label}"))?;
    Ok(parsed
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string())
}

fn extract_error_detail(body: &str) -> String {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return String::new();
    };
    val.get("error")
        .and_then(|e| e.get("message").or(Some(e)))
        .and_then(Value::as_str)
        .or_else(|| {
            val.get("detail")
                .and_then(|d| d.get("message").or_else(|| d.get("status")).or(Some(d)))
                .and_then(Value::as_str)
        })
        .or_else(|| val.get("message").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn scrub_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "<redacted>")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_16k_mono_wav_header_and_samples() {
        let samples = vec![0i16, 1000, -1000, i16::MAX];
        let wav = encode_wav_16k_mono_i16(&samples);
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");

        let riff_size = u32::from_le_bytes(wav[4..8].try_into().unwrap());
        let data_size = u32::from_le_bytes(wav[40..44].try_into().unwrap());
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
        let channels = u16::from_le_bytes(wav[22..24].try_into().unwrap());
        assert_eq!(data_size, 8);
        assert_eq!(riff_size, 44);
        assert_eq!(rate, 16_000);
        assert_eq!(channels, 1);
        assert_eq!(i16::from_le_bytes([wav[46], wav[47]]), 1000);
    }

    #[test]
    fn vad_chunker_flushes_after_trailing_silence_and_ignores_short_blips() {
        let mut vad = VadChunker::default();
        let silence = vec![0i16; 1600]; // 100ms
        let speech = vec![4000i16; 1600]; // 100ms, rms ~ 0.122

        // Pure silence never triggers.
        for _ in 0..10 {
            assert!(vad.push(&silence).is_none());
        }

        // Short 200ms blip (< 400ms min) should be ignored on silence flush.
        assert!(vad.push(&speech).is_none());
        assert!(vad.push(&speech).is_none());
        for _ in 0..8 {
            assert!(vad.push(&silence).is_none());
        }

        // Valid 600ms speech followed by 700ms silence emits utterance (with pre-roll).
        for _ in 0..6 {
            assert!(vad.push(&speech).is_none());
        }
        let mut emitted = None;
        for _ in 0..7 {
            if let Some(u) = vad.push(&silence) {
                emitted = Some(u);
                break;
            }
        }
        let utterance = emitted.expect("should flush after 700ms silence");
        assert!(utterance.len() >= 1600 * 6);
    }

    #[test]
    fn vad_chunker_flushes_at_max_utterance_duration() {
        let mut vad = VadChunker::default();
        let speech = vec![5000i16; 1600]; // 100ms
        let mut emitted = None;
        for _ in 0..85 {
            if let Some(u) = vad.push(&speech) {
                emitted = Some(u);
                break;
            }
        }
        let utterance = emitted.expect("should flush at 8s cap");
        assert!(utterance.len() >= 16_000 * 8);
    }

    #[test]
    fn parses_elevenlabs_ws_events() {
        assert_eq!(
            parse_elevenlabs_ws_message(
                r#"{"message_type":"partial_transcript","text":"hello world"}"#
            ),
            ElevenLabsWsMsg::Partial("hello world".into())
        );
        assert_eq!(
            parse_elevenlabs_ws_message(
                r#"{"message_type":"committed_transcript_with_timestamps","text":"  final line  "}"#
            ),
            ElevenLabsWsMsg::Final("final line".into())
        );
        assert!(matches!(
            parse_elevenlabs_ws_message(
                r#"{"message_type":"quota_exceeded","error":"out of credits"}"#
            ),
            ElevenLabsWsMsg::FatalAuthOrQuota(_)
        ));
    }
}
