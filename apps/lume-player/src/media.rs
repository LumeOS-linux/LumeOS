// SPDX-License-Identifier: GPL-3.0-only
//! One opened file: COSMIC Player's playbin pipeline (`cosmic_player::video`:
//! scaletempo for speed changes, automatic rotation, the malformed-gap probe)
//! and what the pipeline carries: audio and subtitle tracks, duration.

use std::cell::Cell;
use std::time::Duration;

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
}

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
        match self.video.pipeline().query_position::<gst::ClockTime>() {
            Some(at) => self.at.set(Duration::from(at).as_secs_f64()),
            None => log::debug!("the pipeline does not say where it is: {:.3} s", self.at.get()),
        }
        self.at.get()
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
            Ok(()) => self.at.set(to.as_secs_f64()),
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
        let from = self.position();
        self.set_paused(true);
        if !self.video.eos() {
            self.video.pipeline().send_event(gst::event::Step::new(gst::format::Buffers::from_u64(1), 1.0, true, false));
            self.at.set((from + self.frame()).min(self.duration().max(from)));
        }
    }

    /// One frame back (paused), as mpv's `,`: an exact seek.
    pub fn step_back(&mut self) {
        if !self.has_video() {
            return;
        }
        let from = self.position();
        self.set_paused(true);
        self.seek(frame_before(from, self.frame(), self.duration()), true);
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

/// A time in the middle of the frame before the one at `from`: at its very
/// start, rounding could give the one before that. Matroska rounds to the
/// millisecond, so `from` may be that much before its frame. The last frame
/// stays on screen at the end, so that is the one shown there.
fn frame_before(from: f64, frame: f64, duration: f64) -> f64 {
    let from = if duration > 0.0 { from.min(duration - frame / 2.0) } else { from };
    let shown = ((from + 0.001) / frame).floor();
    ((shown - 0.5) * frame).max(0.0)
}

/// Whether nothing is left to be seen from `secs` on: a frame before the end
/// is not it.
fn at_end(secs: f64, duration: f64) -> bool {
    secs > 0.0 && secs >= duration - 0.001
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
    use super::{at_end, frame_before};

    #[test]
    fn the_end_is_where_nothing_is_left() {
        assert!(at_end(525.0, 525.0) && at_end(530.0, 525.0));
        // The frame before, as `step_back` asks for it.
        for fps in [24.0, 30.0, 120.0, 240.0] {
            assert!(!at_end(frame_before(525.0, 1.0 / fps, 525.0), 525.0), "{fps}");
        }
        assert!(!at_end(520.0, 525.0) && !at_end(0.0, 0.1) && !at_end(0.0, 0.0));
    }

    #[test]
    fn stepping_back_goes_through_every_frame() {
        for fps in [10.0, 24000.0 / 1001.0, 30.0, 60.0, 240.0] {
            let frame = 1.0 / fps;
            let shown = |at: f64| (at / frame) as i32;
            let long = 2000.0 * frame;
            let mut at = 1000.0 * frame;
            for n in (0..1000).rev() {
                at = frame_before(at, frame, long);
                assert_eq!(shown(at), n, "{fps}");
            }
            assert_eq!(frame_before(at, frame, long), 0.0);
            // From inside of a frame, as when it is paused while playing.
            assert_eq!(shown(frame_before(500.7 * frame, frame, long)), 499, "{fps}");
            // From its start, rounded to the millisecond, as in Matroska.
            for n in 1..1000 {
                let start = (f64::from(n) * frame * 1000.0).round() / 1000.0;
                assert_eq!(shown(frame_before(start, frame, long)), n - 1, "{fps}");
            }
            // From the end, where the last one is on screen, 1999.
            assert_eq!(shown(frame_before(long, frame, long)), 1998, "{fps}");
        }
    }
}
