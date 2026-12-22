// SPDX-License-Identifier: GPL-3.0-or-later
//! Ears of the Claude voice: the microphone, where a sentence starts and ends ([`Turns`]), and
//! ElevenLabs Scribe v2 Realtime, which only writes down what was said. Claude decides what to do
//! with it (`brain.rs`).
//!
//! What shapes this client, measured against the API (December 2026):
//! - **Only speech goes to Scribe**, from 500 ms before it starts, and Dive itself closes each
//!   sentence (manual commit): the text is back about 100 ms later. The VAD of Scribe would wait 1.1 s.
//! - **A commit of less than 0.3 s of audio closes the session**, so a short sound is never
//!   committed alone.
//! - The socket opens when someone starts to talk, which hides the ~400 ms of connecting behind
//!   the sentence, and closes after [`IDLE_CLOSE`] of quiet.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use lume_dive_core::config::DiveConfig;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::eleven_realtime::{
    Chunk, LIVE_SAMPLE_RATE, LiveVoiceEvent, Turn, Turns, run_pw_record_24k, scrub_secret, strip_tags,
};
use crate::voice::{MicGate, VoiceEvent};

const ENDPOINT: &str = "wss://api.elevenlabs.io/v1/speech-to-text/realtime?model_id=scribe_v2_realtime\
&audio_format=pcm_24000&commit_strategy=manual";
const IDLE_CLOSE: Duration = Duration::from_secs(60);
/// A sentence whose text has not come back by then was not heard.
const TEXT_PATIENCE: Duration = Duration::from_secs(3);
/// Scribe refuses a commit of less than 0.3 s.
const SHORTEST_COMMIT: f64 = 0.4;
/// Chunks of 100 ms kept from before a sentence starts.
const PREROLL: usize = 5;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn url(config: &DiveConfig) -> String {
    let lang: String = config.voice_language.trim().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    if lang.is_empty() || lang.eq_ignore_ascii_case("auto") {
        ENDPOINT.to_string()
    } else {
        format!("{ENDPOINT}&language_code={lang}")
    }
}

async fn open(url: String, key: String) -> Result<Ws, String> {
    crate::session::reach("voice service")?;
    let mut req = url.into_client_request().map_err(|e| e.to_string())?;
    let auth = HeaderValue::from_str(&key).map_err(|_| "bad ElevenLabs key".to_string())?;
    req.headers_mut().insert("xi-api-key", auth);
    match tokio::time::timeout(Duration::from_secs(8), tokio_tungstenite::connect_async(req)).await {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(err)) => Err(scrub_secret(&err.to_string(), &key)),
        Err(_) => Err("connection timed out".into()),
    }
}

fn chunk(pcm: &[u8], commit: bool) -> String {
    json!({
        "message_type": "input_audio_chunk",
        "audio_base_64": BASE64.encode(pcm),
        "commit": commit,
        "sample_rate": LIVE_SAMPLE_RATE,
    })
    .to_string()
}

/// The socket to Scribe, opened on demand.
#[derive(Default)]
struct Wire {
    write: Option<SplitSink<Ws, Message>>,
    read: Option<SplitStream<Ws>>,
    opening: Option<oneshot::Receiver<Result<Ws, String>>>,
    /// Audio said while connecting.
    outbox: Vec<String>,
    opened: Option<Instant>,
}

impl Wire {
    fn dial(&mut self, url: &str, key: &str) {
        if self.write.is_some() || self.opening.is_some() {
            return;
        }
        let (tx, rx) = oneshot::channel();
        let (url, key) = (url.to_string(), key.to_string());
        tokio::spawn(async move {
            let _ = tx.send(open(url, key).await);
        });
        self.opening = Some(rx);
    }

    async fn send(&mut self, item: String) {
        match self.write.as_mut() {
            Some(write) => {
                let told = crate::outlet::tell(crate::outlet::Way::Voice, "line", serde_json::from_str(&item).unwrap_or_default());
                let Some(item) = told.line() else { return };
                if write.send(Message::Text(item.into())).await.is_err() {
                    self.write = None;
                    self.read = None;
                }
            }
            None if self.opening.is_some() => self.outbox.push(item),
            None => {}
        }
    }

    async fn close(&mut self) -> Option<f64> {
        if let Some(mut write) = self.write.take() {
            let _ = write.close().await;
        }
        self.read = None;
        self.outbox.clear();
        self.opened.take().map(|t| t.elapsed().as_secs_f64())
    }
}

async fn next_message(read: &mut Option<SplitStream<Ws>>) -> Option<Result<Message, String>> {
    match read {
        Some(read) => read.next().await.map(|m| m.map_err(|e| e.to_string())),
        None => std::future::pending().await,
    }
}

async fn opened(opening: &mut Option<oneshot::Receiver<Result<Ws, String>>>) -> Result<Ws, String> {
    match opening {
        Some(rx) => rx.await.unwrap_or_else(|_| Err("connection task ended".into())),
        None => std::future::pending().await,
    }
}

/// A closed sentence waiting for its text. A short sound is closed too, so that it does not stick to
/// the next sentence, but nobody waits for what it says.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Commit {
    wanted: bool,
    by: Instant,
}

/// What came back for the oldest commit, and what to tell the daemon. `None` when nobody waits.
fn answer(pending: &mut VecDeque<Commit>, text: &str) -> Option<String> {
    let commit = pending.pop_front()?;
    commit.wanted.then(|| strip_tags(text))
}

/// Listens until `stop_rx` flips true, sending what the user says to `event_tx`.
pub async fn run_scribe_loop(
    config: DiveConfig,
    mic_gate: Arc<MicGate>,
    mut stop_rx: watch::Receiver<bool>,
    event_tx: mpsc::Sender<LiveVoiceEvent>,
) {
    let notice = |message: String, is_error: bool| LiveVoiceEvent::Voice(VoiceEvent::Notice { message, is_error });
    let Some(key) = crate::session::voice_key() else {
        let _ = event_tx.send(notice("ElevenLabs API key not found (~/.config/mt/elevenlabs.key)".into(), true)).await;
        let _ = event_tx.send(LiveVoiceEvent::Voice(VoiceEvent::Stopped)).await;
        return;
    };
    let url = url(&config);
    let (pcm_tx, mut pcm_rx) = mpsc::channel::<Chunk>(32);
    let (mic, mic_stop, mic_events) = (config.mic_device.clone(), stop_rx.clone(), event_tx.clone());
    tokio::spawn(async move { run_pw_record_24k(mic, mic_gate, mic_stop, pcm_tx, mic_events).await });
    let _ = event_tx.send(notice("Listening (Scribe + Claude)".into(), false)).await;
    crate::trace::emit("voice.listening", json!({ "model": "scribe_v2_realtime" }));

    let mut wire = Wire::default();
    let mut turns = Turns::default();
    let mut preroll: VecDeque<Vec<u8>> = VecDeque::with_capacity(PREROLL + 1);
    let mut pending: VecDeque<Commit> = VecDeque::new();
    // Seconds of audio sent since the last commit, and in all.
    let (mut uncommitted, mut audio_s) = (0.0_f64, 0.0_f64);
    let mut talking = false;
    let mut busy_at = Instant::now();
    let seconds = |pcm: &[u8]| pcm.len() as f64 / f64::from(2 * LIVE_SAMPLE_RATE);

    loop {
        let idle = wire.write.is_some() && !talking && pending.is_empty();
        if !idle {
            busy_at = Instant::now();
        }
        let deadline = pending.front().map(|c| c.by);
        tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
            }
            () = tokio::time::sleep_until(busy_at + IDLE_CLOSE), if idle => {
                if let Some(seconds) = wire.close().await {
                    crate::trace::emit("ears.connection", json!({ "seconds": seconds, "audio_s": audio_s, "why": "idle" }));
                }
            }
            () = tokio::time::sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                if answer(&mut pending, "").is_some() {
                    crate::trace::emit("voice.error", json!({ "error": "Scribe sent no text for a sentence" }));
                    let _ = event_tx.send(LiveVoiceEvent::Heard(String::new())).await;
                }
            }
            connected = opened(&mut wire.opening) => {
                wire.opening = None;
                match connected {
                    Ok(ws) => {
                        let (write, read) = ws.split();
                        (wire.write, wire.read, wire.opened) = (Some(write), Some(read), Some(Instant::now()));
                        crate::trace::emit("voice.connected", json!({ "model": "scribe_v2_realtime" }));
                        for item in std::mem::take(&mut wire.outbox) {
                            wire.send(item).await;
                        }
                    }
                    Err(err) => {
                        let err = scrub_secret(&err, &key);
                        crate::trace::emit("voice.error", json!({ "error": format!("cannot connect to Scribe: {err}") }));
                        let _ = event_tx.send(notice(format!("Scribe: {err}"), true)).await;
                        wire.outbox.clear();
                        // What was said is lost: nobody waits for it.
                        for _ in pending.drain(..).filter(|c| c.wanted) {
                            let _ = event_tx.send(LiveVoiceEvent::Heard(String::new())).await;
                        }
                    }
                }
            }
            chunk_in = pcm_rx.recv() => {
                let Some(Chunk { pcm, db, muted }) = chunk_in else { break };
                match turns.hear(db, muted) {
                    Turn::Quiet => {
                        if preroll.len() >= PREROLL {
                            preroll.pop_front();
                        }
                        preroll.push_back(pcm);
                    }
                    Turn::Started => {
                        wire.dial(&url, &key);
                        talking = true;
                        preroll.push_back(pcm);
                        for pcm in preroll.drain(..) {
                            uncommitted += seconds(&pcm);
                            audio_s += seconds(&pcm);
                            wire.send(chunk(&pcm, false)).await;
                        }
                        let _ = event_tx.send(LiveVoiceEvent::SpeechStarted).await;
                        let _ = event_tx.send(LiveVoiceEvent::Voice(VoiceEvent::Partial("Ouvindo…".into()))).await;
                    }
                    turn @ (Turn::Speaking | Turn::Pausing) => {
                        uncommitted += seconds(&pcm);
                        audio_s += seconds(&pcm);
                        wire.send(chunk(&pcm, false)).await;
                        if turn == Turn::Pausing {
                            let _ = event_tx.send(LiveVoiceEvent::SpeechPausing).await;
                        }
                    }
                    turn @ (Turn::Ended | Turn::Dropped) => {
                        talking = false;
                        uncommitted += seconds(&pcm);
                        audio_s += seconds(&pcm);
                        let wanted = turn == Turn::Ended;
                        let commit = uncommitted >= SHORTEST_COMMIT;
                        wire.send(chunk(&pcm, commit)).await;
                        if commit {
                            uncommitted = 0.0;
                            pending.push_back(Commit { wanted, by: Instant::now() + TEXT_PATIENCE });
                        }
                        if wanted {
                            let _ = event_tx.send(LiveVoiceEvent::SpeechStopped(0)).await;
                            if !commit {
                                let _ = event_tx.send(LiveVoiceEvent::Heard(String::new())).await;
                            }
                        } else {
                            // Only a noise: whatever waited for the user goes on.
                            let _ = event_tx.send(LiveVoiceEvent::Voice(VoiceEvent::Partial(String::new()))).await;
                            let _ = event_tx.send(LiveVoiceEvent::Heard(String::new())).await;
                        }
                    }
                }
            }
            incoming = next_message(&mut wire.read) => {
                let raw = match incoming {
                    Some(Ok(Message::Text(raw))) => raw,
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                        if let Some(seconds) = wire.close().await {
                            crate::trace::emit("ears.connection", json!({ "seconds": seconds, "audio_s": audio_s, "why": "closed by Scribe" }));
                        }
                        for _ in pending.drain(..).filter(|c| c.wanted) {
                            let _ = event_tx.send(LiveVoiceEvent::Heard(String::new())).await;
                        }
                        uncommitted = 0.0;
                        if talking {
                            wire.dial(&url, &key);
                        }
                        continue;
                    }
                    Some(Ok(_)) => continue,
                };
                let Ok(val) = serde_json::from_str::<Value>(&raw) else { continue };
                let text = val["text"].as_str().unwrap_or_default();
                match val["message_type"].as_str().unwrap_or_default() {
                    "partial_transcript" if talking && !text.trim().is_empty() => {
                        let _ = event_tx.send(LiveVoiceEvent::Voice(VoiceEvent::Partial(text.trim().to_string()))).await;
                    }
                    "committed_transcript" | "committed_transcript_with_timestamps" => {
                        if let Some(heard) = answer(&mut pending, text) {
                            let _ = event_tx.send(LiveVoiceEvent::Voice(VoiceEvent::Partial(heard.clone()))).await;
                            let _ = event_tx.send(LiveVoiceEvent::Heard(heard)).await;
                        }
                    }
                    "session_started" | "partial_transcript" => {}
                    other => {
                        let error = val["error"].as_str().or(val["message"].as_str()).unwrap_or(other);
                        let error = scrub_secret(error, &key);
                        log::warn!("Scribe: {other}: {error}");
                        crate::trace::emit("voice.error", json!({ "error": format!("Scribe {other}: {error}") }));
                    }
                }
            }
        }
    }

    if let Some(seconds) = wire.close().await {
        crate::trace::emit("ears.connection", json!({ "seconds": seconds, "audio_s": audio_s, "why": "voice off" }));
    }
    let _ = event_tx.send(LiveVoiceEvent::Voice(VoiceEvent::Stopped)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_sentences_someone_waits_for_get_their_text() {
        let by = Instant::now();
        let mut pending: VecDeque<Commit> =
            [Commit { wanted: false, by }, Commit { wanted: true, by }].into_iter().collect();
        assert_eq!(answer(&mut pending, "hã"), None, "a cough is closed, and its text thrown away");
        assert_eq!(answer(&mut pending, "Pode parar. [laughs]").as_deref(), Some("Pode parar."));
        assert_eq!(answer(&mut pending, "late"), None, "nothing left to wait for");
    }

    #[test]
    fn the_language_goes_in_the_address_and_nothing_else() {
        let mut config = DiveConfig::default();
        config.voice_language = "pt".into();
        assert!(url(&config).ends_with("&commit_strategy=manual&language_code=pt"));
        config.voice_language = "pt&x=1".into();
        assert!(url(&config).ends_with("&language_code=ptx1"));
        config.voice_language = "auto".into();
        assert!(url(&config).ends_with("commit_strategy=manual"));
        assert!(url(&config).contains("audio_format=pcm_24000"));
    }

    #[tokio::test]
    async fn a_test_never_calls_the_voice_service() {
        let refused = open("wss://localhost/".into(), "key".into()).await;
        assert_eq!(refused.err().as_deref(), Some("no voice service in tests"));
    }
}
