//! Plays a reply, and can go quiet at any moment and take it up from the same word.
//!
//! When someone seems to talk over Dive, it stops and listens, as a person would. Without its own
//! sound in the room the rest of the sentence arrives clean. If nobody was talking, it goes on.

use std::io;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, watch};

use crate::trace;
use crate::voice::{ECHO_TAIL, MicGate};

/// 24 kHz, mono, 16 bits.
const BYTES_PER_SECOND: usize = 48_000;
/// `pw-play` holds this much before it is heard.
const LATENCY: Duration = Duration::from_millis(120);
/// Repeated after a pause, so that no syllable is lost.
const REWIND: Duration = Duration::from_millis(250);
const PIECE: usize = BYTES_PER_SECOND / 50;

const fn bytes_in(time: Duration) -> usize {
    (time.as_millis() as usize * BYTES_PER_SECOND / 1000) & !1
}

/// The part of a reply that has been heard. `pw-play` takes sound much faster than it plays it.
struct Progress {
    /// Bytes handed to the player.
    given: usize,
    /// When the last of them will have been heard.
    heard_by: Instant,
}

impl Progress {
    fn starting_at(position: usize, now: Instant) -> Self {
        Self { given: position, heard_by: now + LATENCY }
    }

    fn give(&mut self, bytes: usize, now: Instant) {
        self.given += bytes;
        self.heard_by =
            self.heard_by.max(now) + Duration::from_secs_f64(bytes as f64 / BYTES_PER_SECOND as f64);
    }

    /// Where to take it up after a pause.
    fn resume_at(&self, now: Instant) -> usize {
        let waiting = bytes_in(self.heard_by.saturating_duration_since(now));
        self.given.saturating_sub(waiting + bytes_in(REWIND)) & !1
    }
}

struct Player {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl Player {
    fn start(name: &str) -> io::Result<Self> {
        crate::session::reach("sound").map_err(io::Error::other)?;
        let mut child = Command::new("pw-play")
            .args(["--raw", "--rate", "24000", "--channels", "1", "--format", "s16"])
            .args(["-P", &format!("node.name={name}"), "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take();
        Ok(Self { child, stdin })
    }
}

/// Plays until the sound ends or `cancel` turns true. The sound has ended when its sender is gone.
pub async fn play(
    name: &str,
    mut sound: mpsc::UnboundedReceiver<Vec<u8>>,
    gate: Arc<MicGate>,
    mut cancel: watch::Receiver<bool>,
) {
    let _speaking = gate.close();
    let mut talked_over = gate.watch();
    let started = Instant::now();
    let mut reply: Vec<u8> = Vec::new();
    let mut complete = false;
    let mut pauses = 0u32;
    let mut progress = Progress::starting_at(0, started);
    let mut player: Option<Player> = None;

    let interrupted = loop {
        let quiet = *talked_over.borrow_and_update();
        if quiet && let Some(mut playing) = player.take() {
            let _ = playing.child.start_kill();
            progress.given = progress.resume_at(Instant::now());
            pauses += 1;
            trace::emit("tts.paused", json!({ "at_ms": progress.given * 1000 / BYTES_PER_SECOND }));
        }
        let more = progress.given < reply.len();
        if !quiet && player.is_none() && more {
            match Player::start(name) {
                Ok(new) => player = Some(new),
                Err(err) => {
                    log::warn!("Failed to spawn pw-play: {err}");
                    break false;
                }
            }
            progress = Progress::starting_at(progress.given, Instant::now());
        }
        if complete && !more {
            match &mut player {
                // Nothing left to say, or nothing was ever said.
                None => break false,
                // Closing the pipe lets the player finish what it holds.
                Some(playing) => playing.stdin = None,
            }
        }

        let piece = progress.given..reply.len().min(progress.given + PIECE);
        tokio::select! {
            () = cancelled(&mut cancel) => break true,
            _ = talked_over.changed() => {}
            new = sound.recv(), if !complete => match new {
                Some(bytes) => reply.extend_from_slice(&bytes),
                None => complete = true,
            },
            given = advance(&mut player, &reply[piece], complete) => match given {
                Some(bytes) => progress.give(bytes, Instant::now()),
                None => break false,
            },
        }
    };
    if let Some(mut playing) = player.take() {
        let _ = playing.child.start_kill();
    }
    trace::emit(
        "tts.ended",
        json!({ "ms": started.elapsed().as_millis() as u64, "interrupted": interrupted, "pauses": pauses }),
    );
    tokio::time::sleep(ECHO_TAIL).await;
}

/// Hands over one piece and returns its size, or waits for the end when there is nothing left and
/// returns `None`. One write at a time, so that nothing is lost when something else happens first.
async fn advance(player: &mut Option<Player>, piece: &[u8], complete: bool) -> Option<usize> {
    let Some(playing) = player else { return std::future::pending().await };
    match &mut playing.stdin {
        Some(stdin) if !piece.is_empty() => stdin.write(piece).await.ok().filter(|bytes| *bytes > 0),
        _ if complete => {
            let _ = playing.child.wait().await;
            None
        }
        _ => std::future::pending().await,
    }
}

/// Resolves when the reply is cancelled. Dropping the sender does not cancel it.
async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    if cancel.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_up_the_reply_a_little_before_the_word_it_stopped_at() {
        let start = Instant::now();
        let mut progress = Progress::starting_at(0, start);
        // Three seconds handed over at once, of which one was heard.
        progress.give(3 * BYTES_PER_SECOND, start);
        let now = start + LATENCY + Duration::from_secs(1);
        let expected = BYTES_PER_SECOND - bytes_in(REWIND);
        assert!(progress.resume_at(now).abs_diff(expected) < 200);
        // Right at the beginning there is nothing to rewind to.
        assert_eq!(progress.resume_at(start), 0);
    }

    #[test]
    fn a_slow_voice_service_does_not_make_it_skip_words() {
        let start = Instant::now();
        let mut progress = Progress::starting_at(0, start);
        progress.give(BYTES_PER_SECOND, start);
        // The next second of sound arrives only after five.
        let late = start + Duration::from_secs(5);
        progress.give(BYTES_PER_SECOND, late);
        let expected = BYTES_PER_SECOND + BYTES_PER_SECOND / 2 - bytes_in(REWIND);
        assert!(progress.resume_at(late + Duration::from_millis(500)).abs_diff(expected) < 200);
    }

    #[test]
    fn a_test_makes_no_sound() {
        assert!(Player::start("test").err().unwrap().to_string().contains("in tests"));
    }
}
