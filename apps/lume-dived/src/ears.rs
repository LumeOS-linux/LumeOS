//! The microphone, without what comes out of the speakers.
//!
//! A notebook hears its own speakers, so Dive used to mute the microphone while it talked, and
//! nobody could interrupt it. Here PipeWire's WebRTC canceller subtracts everything the speakers
//! play (Dive, music, a video) from what the microphone picks up. It runs as a child process for as
//! long as the voice is on: no sound setting of the user changes and no extra microphone shows up.
//!
//! What is left of the echo is small but not nothing, so while Dive talks the microphone is still
//! muted until [`Listener`] is sure that someone is talking over it. If the canceller is missing or
//! not working, the microphone just stays muted during replies, as before.

use std::collections::VecDeque;
use std::io;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;

use crate::trace;
use crate::voice::MicGate;

const CHUNKS_PER_SECOND: u32 = 10;
/// Levels are in dB of full scale. Speech at a notebook sits between -40 and -20.
const LOUD: f32 = -48.0;
/// How far above the noise of the room speech has to be.
const ABOVE_NOISE: f32 = 12.0;
/// How far above the usual leftovers of the echo speech has to be.
const ABOVE_LEFTOVERS: f32 = 6.0;
/// An echo is removed when it comes out this much lower.
const REMOVED: f32 = 12.0;
const SILENCE: f32 = -120.0;
/// Sent along when the microphone opens, so the first word is not cut.
const PREROLL: usize = 5;
/// Chunks without sound after which Dive goes on talking: it was a door, or its own echo. The voice
/// service takes about half a second to say that it hears speech.
const FALSE_ALARM: u32 = 8;

/// What was learned about the echo of this machine, so that turning the voice off and on does not
/// start over.
static LEFTOVERS: Mutex<Option<f32>> = Mutex::new(None);

/// One tenth of a second of sound, or more when the microphone has just opened.
pub struct Heard {
    pub samples: Vec<i16>,
    /// The samples are silence: Dive is talking and nobody talks over it.
    pub muted: bool,
}

pub struct Microphone {
    clean: Recorder,
    raw: Option<RawLevel>,
    listener: Listener,
    gate: Arc<MicGate>,
    /// After the recorders, which must close first.
    _canceller: Option<Child>,
}

impl Microphone {
    pub async fn open(device: Option<&str>, rate: u32, gate: Arc<MicGate>) -> io::Result<Self> {
        let device = device
            .map(str::trim)
            .filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("default"));
        let started = Instant::now();
        let canceller = start_canceller(device).await;
        trace::emit(
            "mic.opened",
            json!({
                "echo_cancel": canceller.is_ok(),
                "error": canceller.as_ref().err(),
                "ms": started.elapsed().as_millis() as u64,
            }),
        );
        let (canceller, target) = match canceller {
            Ok((child, name)) => (Some(child), Some(name)),
            Err(err) => {
                log::warn!("no echo cancellation, replies cannot be interrupted by voice: {err}");
                (None, device.map(String::from))
            }
        };
        let clean = Recorder::open(target.as_deref(), rate, "lume-dive-mic")?;
        let raw = match &canceller {
            Some(_) => Some(RawLevel::watch(Recorder::open(device, rate, "lume-dive-mic-raw")?)),
            None => None,
        };
        let mut listener = Listener::default();
        if let Some(learned) = *LEFTOVERS.lock().unwrap_or_else(PoisonError::into_inner) {
            listener.leftovers = learned;
        }
        Ok(Self { clean, raw, listener, gate, _canceller: canceller })
    }

    /// The next chunk, or `None` when the microphone is gone. Safe to cancel.
    pub async fn next(&mut self) -> Option<Heard> {
        let chunk = self.clean.next().await?;
        let raw = self.raw.as_ref().map(RawLevel::get);
        let speaking = self.gate.is_speaking();
        let heard = self.listener.hear(speaking, chunk, raw);
        if speaking {
            *LEFTOVERS.lock().unwrap_or_else(PoisonError::into_inner) = Some(self.listener.leftovers);
        }
        self.gate.talk_over(self.listener.open);
        Some(heard)
    }
}

/// `pw-record` and the part of a chunk it already delivered.
struct Recorder {
    _child: Child,
    stdout: ChildStdout,
    pending: Vec<u8>,
    chunk_bytes: usize,
}

impl Recorder {
    fn open(target: Option<&str>, rate: u32, name: &str) -> io::Result<Self> {
        crate::onde::may_hear().and_then(|()| crate::session::reach("microphone")).map_err(io::Error::other)?;
        let mut cmd = Command::new("pw-record");
        cmd.args(["--raw", "--channels", "1", "--format", "s16", "--rate", &rate.to_string()]);
        if let Some(target) = target {
            cmd.args(["--target", target]);
        }
        cmd.args(["-P", &format!("node.name={name}"), "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("pw-record has no output"))?;
        let chunk_bytes = (rate / CHUNKS_PER_SECOND) as usize * 2;
        Ok(Self { _child: child, stdout, pending: Vec::with_capacity(chunk_bytes * 2), chunk_bytes })
    }

    async fn next(&mut self) -> Option<Vec<i16>> {
        while self.pending.len() < self.chunk_bytes {
            match self.stdout.read_buf(&mut self.pending).await {
                Ok(0) | Err(_) => return None,
                Ok(_) => {}
            }
        }
        let chunk = self.pending[..self.chunk_bytes]
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        self.pending.drain(..self.chunk_bytes);
        Some(chunk)
    }
}

/// Level of the microphone before the canceller, over the last two chunks: both recorders run on
/// their own clock, so their chunks do not line up.
struct RawLevel {
    last: Arc<[AtomicU32; 2]>,
    task: JoinHandle<()>,
}

impl RawLevel {
    fn watch(mut recorder: Recorder) -> Self {
        let last = Arc::new([AtomicU32::new(SILENCE.to_bits()), AtomicU32::new(SILENCE.to_bits())]);
        let shared = Arc::clone(&last);
        let task = tokio::spawn(async move {
            while let Some(chunk) = recorder.next().await {
                shared[0].store(shared[1].load(Ordering::Relaxed), Ordering::Relaxed);
                shared[1].store(level(&chunk).to_bits(), Ordering::Relaxed);
            }
        });
        Self { last, task }
    }

    fn get(&self) -> (f32, f32) {
        let [a, b] = [0, 1].map(|i| f32::from_bits(self.last[i].load(Ordering::Relaxed)));
        (a, b)
    }
}

impl Drop for RawLevel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return SILENCE;
    }
    let sum: f64 = samples.iter().map(|s| (f64::from(*s) / 32768.0).powi(2)).sum();
    ((10.0 * (sum / samples.len() as f64).max(1e-12).log10()) as f32).max(SILENCE)
}

/// Starts the canceller and returns it with the name of its output.
///
/// The output is a stream and not a source, which keeps it out of the list of microphones and out
/// of the choice of the default one.
async fn start_canceller(device: Option<&str>) -> Result<(Child, String), String> {
    crate::onde::may_hear().and_then(|()| crate::session::reach("microphone"))?;
    const READY: Duration = Duration::from_millis(1500);
    let name = format!("lume-dive-ear-{}", std::process::id());
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let path = std::path::Path::new(&runtime).join(format!("{name}.conf"));
    std::fs::write(&path, canceller_config(&name, device)).map_err(|e| e.to_string())?;
    let mut child = Command::new("pipewire")
        .arg("-c")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("pipewire did not start: {e}"))?;
    let started = Instant::now();
    let outcome = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break Err(format!("the canceller ended with {status}"));
        }
        let listed = Command::new("pw-dump").arg(&name).kill_on_drop(true).output().await;
        if listed.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(&name)) {
            break Ok(());
        }
        if started.elapsed() > READY {
            break Err("the canceller did not show up in time".to_string());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let _ = std::fs::remove_file(&path);
    outcome.map(|()| (child, name))
}

fn canceller_config(name: &str, device: Option<&str>) -> String {
    // A JSON string is also a string of PipeWire's configuration format.
    let target = device.map(|d| format!("target.object = {}", json!(d))).unwrap_or_default();
    format!(
        r#"context.properties = {{ log.level = 0 }}
context.spa-libs = {{
    audio.convert.* = audioconvert/libspa-audioconvert
    support.* = support/libspa-support
}}
context.modules = [
    {{ name = libpipewire-module-rt flags = [ ifexists nofail ] }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-echo-cancel
       args = {{
           monitor.mode = true
           audio.channels = 1
           audio.position = [ MONO ]
           capture.props = {{ node.name = "{name}.mic" node.passive = true {target} }}
           sink.props = {{ node.name = "{name}.speakers" node.passive = true }}
           source.props = {{
               node.name = "{name}"
               node.description = "Lume Dive"
               media.class = "Stream/Output/Audio"
               node.autoconnect = false
           }}
           # The gain and the noise are handled later, and twice is worse than once.
           aec.args = {{ webrtc.gain_control = false webrtc.noise_suppression = false }}
       }}
    }}
]
"#
    )
}

/// Decides, during a reply, whether someone is talking over it.
///
/// One loud chunk is enough, because being wrong is cheap: Dive goes quiet (see [`crate::speaker`]),
/// hears that nobody is there and goes on. Waiting for more would lose the beginning of the
/// sentence, which the canceller mangles while both are talking.
///
/// What is left of the echo has peaks too, from -75 dB with a clean speaker to -35 dB with one that
/// distorts, so it learns how high they get on this machine. The numbers were chosen by replaying
/// recordings of six simulated rooms.
struct Listener {
    noise: f32,
    /// How loud the leftovers of the echo get on this machine. Kept between replies.
    leftovers: f32,
    speaking: bool,
    open: bool,
    recent: VecDeque<Vec<i16>>,
    /// Level of the last chunks.
    levels: VecDeque<f32>,
    /// Level of the chunk that opened the microphone.
    opened_by: f32,
    quiet_run: u32,
    /// Chunks of this reply whose echo was removed.
    removed: u32,
    /// Chunks in a row in which the microphone heard nothing at all, as with headphones.
    nothing: u32,
    no_echo: bool,
    interrupted: bool,
    worst_left: f32,
    loudest_echo: f32,
}

impl Default for Listener {
    fn default() -> Self {
        Self {
            noise: -60.0,
            leftovers: -60.0,
            speaking: false,
            open: false,
            recent: VecDeque::new(),
            levels: VecDeque::new(),
            opened_by: SILENCE,
            quiet_run: 0,
            removed: 0,
            nothing: 0,
            no_echo: false,
            interrupted: false,
            worst_left: SILENCE,
            loudest_echo: SILENCE,
        }
    }
}

impl Listener {
    /// `raw` is the level of the last two chunks before the canceller, `None` without one.
    fn hear(&mut self, speaking: bool, chunk: Vec<i16>, raw: Option<(f32, f32)>) -> Heard {
        let now = level(&chunk);
        if !speaking {
            if self.speaking {
                self.report();
            }
            // Falls at once and rises slowly, so speech does not count as noise.
            self.noise = if now < self.noise { (self.noise + now) / 2.0 } else { self.noise + 0.05 };
            self.noise = self.noise.clamp(-75.0, -35.0);
            self.speaking = false;
            self.open = false;
            return Heard { samples: chunk, muted: false };
        }
        if !self.speaking {
            *self = Self {
                noise: self.noise,
                leftovers: self.leftovers,
                speaking: true,
                ..Self::default()
            };
        }
        let silence = Heard { samples: vec![0; chunk.len()], muted: true };
        let Some((before, after)) = raw else { return silence };

        let loud = now > LOUD.max(self.noise + ABOVE_NOISE).max(self.leftovers + ABOVE_LEFTOVERS);
        if self.open {
            self.quiet_run = if loud { 0 } else { self.quiet_run + 1 };
            if self.quiet_run < FALSE_ALARM {
                return Heard { samples: chunk, muted: false };
            }
            // Nobody was talking, so that was the echo.
            self.leftovers = self.leftovers.max(self.opened_by);
            self.open = false;
            self.levels.clear();
            return silence;
        }

        // Both chunks must be loud: the edge of a word would look like a removed echo.
        let echo = before.min(after);
        self.removed += u32::from(echo > LOUD && now < echo - REMOVED);
        self.nothing = if before.max(after) < LOUD { self.nothing + 1 } else { 0 };
        self.no_echo |= self.nothing >= CHUNKS_PER_SECOND;
        self.loudest_echo = self.loudest_echo.max(echo);

        self.recent.push_back(chunk);
        self.levels.push_back(now);
        if self.recent.len() > PREROLL {
            self.recent.pop_front();
        }
        // Only what is old enough not to be the beginning of a sentence counts as leftovers.
        if self.levels.len() > 3
            && let Some(old) = self.levels.pop_front()
        {
            self.leftovers = if old > self.leftovers {
                self.leftovers + 0.3 * (old - self.leftovers)
            } else {
                (self.leftovers - 0.05).max(-60.0)
            };
        }
        // Without proof that the echo is being removed, what is loud may well be Dive itself.
        if loud && (self.removed >= 2 || self.no_echo) {
            self.open = true;
            self.interrupted = true;
            self.quiet_run = 0;
            self.opened_by = now;
            trace::emit(
                "mic.talk_over",
                json!({
                    "level_db": self.opened_by.round(),
                    "noise_db": self.noise.round(),
                    "leftovers_db": self.leftovers.round(),
                }),
            );
            return Heard { samples: self.recent.drain(..).flatten().collect(), muted: false };
        }
        self.worst_left = self.worst_left.max(now);
        silence
    }

    /// Leaves in the trace how well the echo of a reply was removed on this machine.
    fn report(&self) {
        if self.loudest_echo == SILENCE {
            return;
        }
        trace::emit(
            "echo.checked",
            json!({
                "echo_db": self.loudest_echo.round(),
                "worst_left_db": self.worst_left.round(),
                "leftovers_db": self.leftovers.round(),
                "noise_db": self.noise.round(),
                "removed_chunks": self.removed,
                "no_echo": self.no_echo,
                "talked_over": self.interrupted,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two places that open the microphone, whoever asks them.
    #[test]
    fn the_microphone_does_not_open_where_the_dive_only_looks() {
        crate::daemon::tests::stack::stays_within("ears::the_microphone_does_not_open_where_the_dive_only_looks", the_microphone_does_not_open_where_the_dive_only_looks_now);
    }

    async fn the_microphone_does_not_open_where_the_dive_only_looks_now() {
        use crate::onde::{Lock, SHUT};
        let tries = async || [Recorder::open(None, 16_000, "x").err().unwrap().to_string(), start_canceller(None).await.err().unwrap()];
        assert!(tries().await.iter().all(|why| why.contains("in tests")), "with the machine open only the test holds it");
        SHUT.set(vec![Lock::Brake]);
        assert!(tries().await.iter().all(|why| why.contains("has no voice")));
        SHUT.set(vec![]);
    }

    /// A chunk with this level.
    fn sound(db: f32) -> Vec<i16> {
        let amplitude = (10f32.powf(db / 20.0) * 32768.0) as i16;
        (0..240).map(|i| if i % 2 == 0 { amplitude } else { -amplitude }).collect()
    }

    /// Plays a reply and returns the chunk in which the microphone opened.
    fn opened_at(clean: &[f32], raw: &[f32]) -> Option<usize> {
        let mut ear = Listener::default();
        for _ in 0..20 {
            assert!(!ear.hear(false, sound(-70.0), Some((-70.0, -70.0))).muted);
        }
        let mut before = -70.0;
        for (i, (clean, raw)) in clean.iter().zip(raw).enumerate() {
            if !ear.hear(true, sound(*clean), Some((before, *raw))).muted {
                return Some(i);
            }
            before = *raw;
        }
        None
    }

    #[test]
    fn what_is_left_of_the_echo_does_not_open_the_microphone() {
        let left = [
            -99.0, -56.0, -93.0, -93.0, -94.0, -75.0, -73.0, -59.0, -64.0, -57.0, -63.0, -49.0, -84.0, -80.0,
            -54.0, -84.0, -53.0, -51.0, -77.0, -58.0, -86.0, -65.0, -89.0, -50.0, -82.0, -80.0, -49.0, -59.0,
        ];
        assert_eq!(opened_at(&left, &[-20.0; 28]), None);
    }

    #[test]
    fn someone_talking_over_the_reply_opens_it() {
        let left = [-99.0, -80.0, -85.0, -90.0, -33.0, -42.0, -27.0, -27.0];
        assert_eq!(opened_at(&left, &[-20.0; 8]), Some(4));
        // Quiet voice, louder echo.
        let left = [-99.0, -80.0, -85.0, -90.0, -43.0, -41.0, -49.0];
        assert_eq!(opened_at(&left, &[-18.0; 7]), Some(4));
    }

    #[test]
    fn a_canceller_that_does_not_work_keeps_the_microphone_muted() {
        // The same speech on both sides, with pauses and one chunk of delay.
        let raw = [-60.0, -22.0, -20.0, -25.0, -60.0, -62.0, -21.0, -24.0, -60.0, -23.0, -20.0, -61.0, -22.0, -20.0];
        let mut late = vec![-60.0];
        late.extend_from_slice(&raw[..raw.len() - 1]);
        assert_eq!(opened_at(&raw, &raw), None);
        assert_eq!(opened_at(&late, &raw), None);
    }

    #[test]
    fn headphones_have_no_echo_to_remove() {
        let mut clean = [-70.0; 14];
        clean[12] = -30.0;
        clean[13] = -28.0;
        assert_eq!(opened_at(&clean, &clean), Some(12));
    }

    #[test]
    fn opening_sends_the_beginning_of_the_sentence_and_a_false_alarm_mutes_again() {
        let mut ear = Listener::default();
        let raw = Some((-20.0, -20.0));
        for _ in 0..5 {
            assert!(ear.hear(true, sound(-90.0), raw).muted);
        }
        let opened = ear.hear(true, sound(-30.0), raw);
        assert!(!opened.muted);
        assert_eq!(opened.samples.len(), PREROLL * 240);
        let after: Vec<bool> = (0..FALSE_ALARM).map(|_| ear.hear(true, sound(-90.0), raw).muted).collect();
        assert!(!after[0] && after[FALSE_ALARM as usize - 1]);
    }

    #[test]
    fn a_false_alarm_teaches_how_loud_the_leftovers_get() {
        let mut ear = Listener::default();
        let raw = Some((-17.0, -17.0));
        let reply = |ear: &mut Listener, peak: f32| {
            let levels = [-90.0, -90.0, -90.0, -90.0, peak, peak, -90.0];
            levels.iter().any(|db| !ear.hear(true, sound(*db), raw).muted)
        };
        assert!(reply(&mut ear, -40.0));
        for _ in 0..FALSE_ALARM {
            ear.hear(true, sound(-90.0), raw);
        }
        assert!(!ear.open);
        assert!(!reply(&mut ear, -40.0), "the same leftovers opened it again");
        assert!(reply(&mut ear, -30.0), "a person is still heard");
    }

    #[test]
    fn without_a_canceller_the_microphone_is_muted_while_dive_talks() {
        let mut ear = Listener::default();
        assert!(ear.hear(true, sound(-20.0), None).muted);
        assert!(ear.hear(true, sound(-20.0), None).muted);
        assert!(!ear.hear(false, sound(-20.0), None).muted);
    }

    #[test]
    fn the_device_name_is_quoted_in_the_configuration() {
        assert!(canceller_config("ear", Some("alsa \"x\"")).contains(r#"target.object = "alsa \"x\"""#));
        assert!(!canceller_config("ear", None).contains("target.object"));
    }

    #[test]
    fn a_test_never_opens_the_microphone() {
        crate::daemon::tests::stack::stays_within("ears::a_test_never_opens_the_microphone", a_test_never_opens_the_microphone_now);
    }

    async fn a_test_never_opens_the_microphone_now() {
        assert!(Recorder::open(None, 16_000, "test").err().unwrap().to_string().contains("in tests"));
        assert_eq!(start_canceller(None).await.err().as_deref(), Some("no microphone in tests"));
    }
}
