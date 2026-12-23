// SPDX-License-Identifier: GPL-3.0-only
//! One opened file: COSMIC Player's playbin pipeline (`cosmic_player::video`:
//! scaletempo for speed changes, automatic rotation, the malformed-gap probe)
//! and what the pipeline carries: audio and subtitle tracks, duration.

use std::cell::Cell;
use std::time::{Duration, Instant};

use cosmic::app::Task;
use cosmic_player::iced_video_player::gst::prelude::*;
use cosmic_player::iced_video_player::{Video, gst};

use crate::Message;

const GST_PLAY_FLAG_VIDEO: i32 = 1 << 0;
const GST_PLAY_FLAG_AUDIO: i32 = 1 << 1;
const GST_PLAY_FLAG_TEXT: i32 = 1 << 2;

/// An audio or subtitle stream of the file, as playbin numbers them.
#[derive(Clone, Debug)]
pub struct Track {
    pub id: i32,
    pub name: String,
}

pub struct Media {
    pub video: Video,
    pub audio: Vec<Track>,
    pub text: Vec<Track>,
    pub current_audio: i32,
    /// `None`: subtitles off.
    pub current_text: Option<i32>,
    /// What was asked for, not what the pipeline is in: it takes a while to
    /// get there, longer after a seek, and says the old state until then.
    paused: bool,
    failed: bool,
    /// The last position known, in seconds: what it said, or was sent to.
    at: Cell<f64>,
    sent: Option<Sent>,
}

/// Where it was sent last. Until there is another frame it is on its way.
struct Sent {
    to: f64,
    /// How many frames there had been.
    frames: u64,
    /// While paused: what is on screen since is what it brought.
    paused: bool,
    until: Until,
}

/// Past the last frame there is none to come: it is not waited for forever.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Until {
    at: Instant,
    /// It is, or goes back from, a step forward: that may be past the end.
    forward: bool,
}

impl Until {
    fn new(now: Instant, forward: bool) -> Self {
        Until { at: now + WAIT, forward }
    }

    /// For a step back from what is waited for until `self`. One seek ends the
    /// other, so that with the key held none may arrive for long: the wait
    /// starts over with each, or it would go on from the frame of long ago.
    fn back(self, now: Instant) -> Self {
        if self.forward { self } else { Until::new(now, false) }
    }
}

/// How long the frame of a seek or a step is waited for.
const WAIT: Duration = Duration::from_secs(2);

impl Media {
    /// Opens `url` (blocks up to 5 s while the pipeline prerolls, as
    /// upstream). On failure, the task asks for the missing codec, if that
    /// was the cause.
    pub fn open(url: &url::Url, volume: f64, muted: bool, speed: f64) -> Result<Self, Task<Message>> {
        let video = cosmic_player::video::new_video(url, cosmic_player::video::VideoSettings::default()).map_err(
            |task| task.map(|action| action.map(|cosmic_player::Message::MissingPlugin(m)| Message::MissingPlugin(m))),
        )?;
        let mut media = Media {
            video,
            audio: Vec::new(),
            text: Vec::new(),
            current_audio: 0,
            current_text: None,
            paused: false,
            failed: false,
            at: Cell::new(0.0),
            sent: None,
        };
        media.read_tracks();
        media.set_volume(volume);
        media.video.set_muted(muted);
        if speed != 1.0 {
            media.set_speed(speed);
        }
        media.update_flags();
        Ok(media)
    }

    fn read_tracks(&mut self) {
        let pipeline = self.video.pipeline();
        let name = |tags: &gst::TagList, fallback: String| {
            if let Some(title) = tags.get::<gst::tags::Title>() {
                title.get().to_string()
            } else if let Some(code) = tags.get::<gst::tags::LanguageCode>() {
                language_name(code.get()).unwrap_or_else(|| code.get().to_string())
            } else {
                fallback
            }
        };
        let n_audio = pipeline.property::<i32>("n-audio");
        self.audio = (0..n_audio)
            .map(|i| {
                let tags: gst::TagList = pipeline.emit_by_name("get-audio-tags", &[&i]);
                Track { id: i, name: name(&tags, format!("Audio {}", i + 1)) }
            })
            .collect();
        self.current_audio = pipeline.property::<i32>("current-audio");
        let n_text = pipeline.property::<i32>("n-text");
        self.text = (0..n_text)
            .map(|i| {
                let tags: gst::TagList = pipeline.emit_by_name("get-text-tags", &[&i]);
                Track { id: i, name: name(&tags, format!("Subtitle {}", i + 1)) }
            })
            .collect();
        let current = pipeline.property::<i32>("current-text");
        self.current_text = (current >= 0).then_some(current);
    }

    pub fn has_video(&self) -> bool {
        self.video.has_video()
    }

    pub fn duration(&self) -> f64 {
        self.video.duration().as_secs_f64()
    }

    /// The pipeline does not know until a seek or a step has settled, and
    /// `Video::position` is 0 then: it is where it was sent.
    pub fn position(&self) -> f64 {
        match self.asked() {
            Some(at) => self.at.set(at),
            None => log::debug!("the pipeline does not say where it is: {:.3} s", self.at.get()),
        }
        self.at.get()
    }

    fn asked(&self) -> Option<f64> {
        self.video.pipeline().query_position::<gst::ClockTime>().map(|at| Duration::from(at).as_secs_f64())
    }

    fn send(&mut self, to: f64, until: Until) {
        self.at.set(to);
        self.sent = Some(Sent { to, frames: self.video.frames(), paused: self.paused, until });
    }

    /// Seeks to `secs` (clamped). `exact` decodes up to the very frame,
    /// otherwise the nearest keyframe (fast, for scrubbing).
    pub fn seek(&mut self, secs: f64, exact: bool) {
        // From the end to the end: it is over still, and playing starts it over.
        if self.video.eos() && at_end(secs, self.duration()) {
            return;
        }
        let to = Duration::try_from_secs_f64(secs.max(0.0)).unwrap_or_default();
        match self.video.seek(to, exact) {
            Ok(()) => self.send(to.as_secs_f64(), Until::new(Instant::now(), false)),
            Err(err) => log::warn!("seek to {secs:.2}s failed: {err}"),
        }
    }

    /// Volume, linear: 1.0 is 100 %, up to `crate::VOLUME_MAX`.
    pub fn set_volume(&mut self, volume: f64) {
        self.video.set_volume(volume.clamp(0.0, crate::VOLUME_MAX));
    }

    pub fn set_speed(&mut self, speed: f64) {
        if let Err(err) = self.video.set_speed(speed) {
            log::warn!("failed to set speed {speed}: {err}");
        }
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool) {
        // One that failed may refuse, and `Video::set_paused` panics then:
        // the pipeline is asked first.
        if self.failed && !self.set_state(paused) {
            self.paused = true;
            return;
        }
        self.paused = paused;
        if !paused {
            self.sent = None;
        }
        self.video.set_paused(paused);
    }

    /// Whether the pipeline takes it.
    fn set_state(&self, paused: bool) -> bool {
        let state = if paused { gst::State::Paused } else { gst::State::Playing };
        self.video.pipeline().set_state(state).inspect_err(|err| log::warn!("the file does not change to {state:?}: {err}")).is_ok()
    }

    /// It gave an error: it is not playing.
    pub fn fail(&mut self) {
        self.failed = true;
        self.set_paused(true);
    }

    // Playbin changes the track a while after it is told to, and until then
    // gives the one before: what is chosen is what was asked for.
    pub fn set_audio(&mut self, id: i32) {
        self.video.pipeline().set_property("current-audio", id);
        self.current_audio = id;
    }

    pub fn set_text(&mut self, id: Option<i32>) {
        if let Some(id) = id {
            self.video.pipeline().set_property("current-text", id);
        }
        self.current_text = id;
        self.update_flags();
    }

    /// One frame forward (paused), as mpv's `.`.
    pub fn step_forward(&mut self) {
        if !self.has_video() {
            return;
        }
        self.set_paused(true);
        if !self.video.eos() {
            let to = step_to(self.seen().0, self.frame(), self.duration());
            self.video.pipeline().send_event(gst::event::Step::new(gst::format::Buffers::from_u64(1), 1.0, true, false));
            self.send(to, Until::new(Instant::now(), true));
        }
    }

    /// One frame back (paused), as mpv's `,`: an exact seek.
    pub fn step_back(&mut self) {
        if !self.has_video() {
            return;
        }
        self.set_paused(true);
        let (middle, start) = self.seen();
        let until = self.on_its_way().and(self.sent.as_ref()).map(|sent| sent.until.back(Instant::now()));
        let sent = self.sent.as_ref().filter(|sent| sent.paused).map(|sent| sent.to);
        self.seek(step_from(middle, self.frame(), start, sent), true);
        if let (Some(until), Some(sent)) = (until, &mut self.sent) {
            sent.until = until;
        }
    }

    /// Where it was sent, while what is on screen is not yet that.
    fn on_its_way(&self) -> Option<f64> {
        let sent = self.sent.as_ref()?;
        let waits = !self.video.eos()
            && Instant::now() < sent.until.at
            && (sent.frames == self.video.frames() || self.asked().is_none());
        waits.then_some(sent.to)
    }

    /// The middle of the frame on screen and when it starts, or only the first
    /// of the one on its way there. From the middle of a frame to that of
    /// another, rounding does not count.
    fn seen(&self) -> (f64, Option<f64>) {
        if let Some(to) = self.on_its_way() {
            return (to, None);
        }
        let Some((start, end)) = self.video.shown() else {
            return (self.position(), None);
        };
        let start = start.as_secs_f64();
        (middle_of(start, end.as_secs_f64(), self.frame()), Some(start))
    }

    /// How long a frame is shown.
    fn frame(&self) -> f64 {
        let fps = self.video.framerate();
        if fps.is_finite() && fps > 0.0 { 1.0 / fps } else { 1.0 / 30.0 }
    }

    /// playbin's flags: video and audio always, text only with a subtitle on.
    fn update_flags(&mut self) {
        let pipeline = self.video.pipeline();
        let value = pipeline.property_value("flags");
        let Some(mut flags) = value.transform::<i32>().ok().and_then(|v| v.get::<i32>().ok()) else {
            log::warn!("playbin flags are not an int");
            return;
        };
        flags |= GST_PLAY_FLAG_VIDEO | GST_PLAY_FLAG_AUDIO;
        if self.current_text.is_some() {
            flags |= GST_PLAY_FLAG_TEXT;
        } else {
            flags &= !GST_PLAY_FLAG_TEXT;
        }
        match gst::glib::Value::from(flags).transform_with_type(value.type_()) {
            Ok(value) => pipeline.set_property("flags", value),
            Err(err) => log::warn!("failed to set playbin flags: {err}"),
        }
    }
}

/// The middle of a frame. It is counted from its end: a seek into it leaves only
/// the rest, that starts later (`Video::shown`).
fn middle_of(start: f64, end: f64, frame: f64) -> f64 {
    if end > start { end - frame / 2.0 } else { start + frame / 2.0 }
}

/// The middle of the frame after the one with its middle at `middle`. Some
/// films do not say how long they are: `duration` is 0 then.
fn step_to(middle: f64, frame: f64, duration: f64) -> f64 {
    let to = middle + frame;
    if duration > 0.0 { to.min(duration) } else { to }
}

/// Where to look for the frame before the one with its middle at `middle`,
/// which is what came of the seek to `sent`. One that is there for longer than
/// is usual starts earlier than that: from its start it is half a frame, but
/// from where that seek cut it, a whole one, and it may take a few of these to
/// get out of it.
///
/// Such a frame may also say that it ends when one usually does. What is
/// sought to after that brings the next one, again: it goes on from there.
fn step_from(middle: f64, frame: f64, start: Option<f64>, sent: Option<f64>) -> f64 {
    let to = middle - frame;
    let Some(start) = start else { return to.max(0.0) };
    if let Some(sent) = sent.filter(|sent| start - sent > frame / 4.0) {
        return (sent - frame).max(0.0);
    }
    // One sought to right at its start is whole all the same.
    let is_long = middle + frame / 2.0 - start > 1.25 * frame;
    let is_cut = is_long && sent.is_some_and(|sent| (sent - start).abs() < 1e-6);
    to.min(start - if is_cut { frame } else { frame / 2.0 }).max(0.0)
}

/// Whether nothing is left to be seen from `secs` on: a frame before the end
/// is not it, nor is anything known of one with no `duration`.
fn at_end(secs: f64, duration: f64) -> bool {
    duration > 0.0 && secs > 0.0 && secs >= duration - 0.001
}

impl Drop for Media {
    fn drop(&mut self) {
        // Upstream pauses before dropping: the pipeline's teardown is quicker
        // from PAUSED.
        self.set_state(true);
    }
}

/// "por" → "Portuguese" (ISO 639 codes as GStreamer's tags carry them).
fn language_name(code: &str) -> Option<String> {
    let code = std::ffi::CString::new(code).ok()?;
    // SAFETY: gst_tag_get_language_name returns a static string or NULL.
    let name = unsafe {
        let ptr = gstreamer_tag::ffi::gst_tag_get_language_name(code.as_ptr());
        if ptr.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr(ptr)
    };
    name.to_str().ok().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Until, WAIT, at_end, middle_of, step_from, step_to};

    #[test]
    fn the_end_is_where_nothing_is_left() {
        assert!(at_end(525.0, 525.0) && at_end(530.0, 525.0));
        // The frame before, as `step_back` asks for it.
        for fps in [24.0, 30.0, 120.0, 240.0] {
            assert!(!at_end(525.0 - 0.5 / fps, 525.0), "{fps}");
        }
        assert!(!at_end(520.0, 525.0) && !at_end(0.0, 0.1) && !at_end(0.0, 0.0));
    }

    #[test]
    fn stepping_back_goes_through_every_frame() {
        for fps in [10.0, 24000.0 / 1001.0, 30.0, 60.0, 240.0] {
            let frame = 1.0 / fps;
            for rounded in [false, true] {
                // Matroska's milliseconds.
                let time = |n: i32| {
                    let at = f64::from(n) * frame;
                    if rounded { (at * 1000.0).round() / 1000.0 } else { at }
                };
                // As it is while playing, and cut by the seek there after that.
                let (mut start, mut cut) = (time(1000), None);
                for n in (0..1000).rev() {
                    let to = step_from(middle_of(start, time(n + 2), frame), frame, Some(start), cut);
                    assert!(time(n) < to && to < time(n + 1), "{fps} {rounded} {n}: {to}");
                    (start, cut) = (to, Some(to));
                }
                assert_eq!(step_from(middle_of(start, time(1), frame), frame, Some(start), cut), 0.0);
            }
        }
        // It is not known for how long: the start is all there is.
        assert!((step_from(middle_of(2.0, 2.0, 0.1), 0.1, Some(2.0), None) - 1.95).abs() < 1e-9);
    }

    #[test]
    fn stepping_back_leaves_a_frame_that_is_there_for_long() {
        let frame = 1.0 / 30.0;
        // Twice as long, two of them in a row, and ten times.
        let long = [1, 1, 2, 1, 2, 2, 1, 10, 1, 1];
        let starts: Vec<f64> =
            long.iter().scan(0, |at, n| Some(f64::from(std::mem::replace(at, *at + n)) * frame)).collect();
        let end = |n: usize| starts[n] + f64::from(long[n]) * frame;
        let mut at = long.len() - 1;
        let (mut start, mut cut) = (starts[at], None);
        let mut taken = vec![0; long.len()];
        while at > 0 {
            taken[at] += 1;
            assert!(taken[at] <= long[at], "{at}: {taken:?}");
            let to = step_from(middle_of(start, end(at), frame), frame, Some(start), cut);
            let there = starts.iter().rposition(|start| *start <= to).unwrap();
            assert!(at - there <= 1, "{at} to {there}");
            (start, cut) = (to, Some(to));
            at = there;
        }
        assert_eq!((taken[9], taken[8], taken[6], taken[1]), (1, 1, 1, 1), "{taken:?}");
        // Come to while playing, the long one is whole, and left at once.
        assert!(step_from(middle_of(starts[7], end(7), frame), frame, Some(starts[7]), None) < starts[7]);
    }

    #[test]
    fn a_frame_sought_to_at_its_very_start_is_one_step_too() {
        for fps in [24000.0 / 1001.0, 30.0, 60.0, 120.0, 240.0] {
            let frame = 1.0 / fps;
            // Matroska's milliseconds.
            let time = |n: i32| (f64::from(n) * frame * 1000.0).round() / 1000.0;
            for n in 1..1000 {
                let start = time(n);
                let to = step_from(middle_of(start, time(n + 1), frame), frame, Some(start), Some(start));
                assert!(time(n - 1) <= to && to < start, "{fps} {n}: {to}");
            }
        }
    }

    #[test]
    fn a_key_held_waits_on_but_not_past_the_end() {
        let start = Instant::now();
        let mut back = Until::new(start, false);
        let mut past = Until::new(start, true);
        for n in 1..=120 {
            let now = start + Duration::from_millis(33) * n;
            back = back.back(now);
            past = past.back(now);
            assert_eq!(back, Until::new(now, false));
        }
        assert_eq!(past.at, start + WAIT);
    }

    #[test]
    fn stepping_back_crosses_what_no_frame_covers() {
        let frame = 1.0 / 30.0;
        // Matroska's: each says that it ends a thirtieth later, but there are
        // none at 120 nor from 151 to 159.
        let there = |n: i32| (100..=170).contains(&n) && n != 120 && !(151..=159).contains(&n);
        let time = |n: i32| (f64::from(n) * frame * 1000.0).round() / 1000.0;
        let (mut at, mut start, mut sent) = (165, time(165), None);
        let (mut seen, mut pressed) = (vec![at], 0);
        while at > 110 {
            pressed += 1;
            assert!(pressed <= 55, "{seen:?}");
            let to = step_from(middle_of(start, time(at) + frame, frame), frame, Some(start), sent);
            // The one that is there then, or the next.
            at = (100..=170).find(|n| there(*n) && to < time(*n) + frame - 1e-3).unwrap();
            start = to.max(time(at));
            sent = Some(to);
            if seen.last() != Some(&at) {
                seen.push(at);
            }
        }
        assert_eq!(seen, (110..=165).rev().filter(|n| there(*n)).collect::<Vec<_>>());
    }

    #[test]
    fn a_step_in_a_film_of_unknown_length_does_not_lead_to_its_start() {
        assert_eq!(step_to(5.0, 0.1, 0.0), 5.1);
        assert_eq!(step_to(5.0, 0.1, 5.05), 5.05);
        assert!(!at_end(5.1, 0.0));
    }
}
