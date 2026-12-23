// SPDX-License-Identifier: GPL-3.0-only
//! Seek bar thumbnail preview: a lazy worker thread owning a second muted,
//! video-only GStreamer playbin pipeline for the current video file.
//!
//! Nothing runs until the pointer hovers the video seek bar. Requests are
//! debounced by the UI, coalesced by the worker (stale requests are dropped),
//! fulfilled with fast keyframe seeks (`accurate = false`), and cached for the
//! last few rounded seconds. The worker tears down its pipeline and exits when
//! the file changes or after 30 seconds with no requests.

use std::collections::VecDeque;
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use cosmic::widget::image;
use cosmic_player::iced_video_player::gst::prelude::*;
use cosmic_player::iced_video_player::{gst, gst_app};
use tokio::sync::oneshot;

/// Logical width of the preview thumbnail in pixels (height follows aspect ratio).
pub const PREVIEW_WIDTH: u32 = 192;
/// Minimum/maximum height guards against malformed aspect ratios.
const MIN_HEIGHT: u32 = 24;
const MAX_HEIGHT: u32 = 384;
/// Fallback height when the source video reports no dimensions.
const DEFAULT_HEIGHT: u32 = 108;

/// Wait this long after the last pointer motion before decoding a new frame.
const DEBOUNCE: Duration = Duration::from_millis(120);
/// Shut down the worker and drop its pipeline after this long without requests.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Number of recent rounded-second thumbnails kept in memory for the current file.
const CACHE_CAPACITY: usize = 16;

/// Preroll timeout when opening the preview pipeline.
const OPEN_TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(5);
/// Timeout waiting for a keyframe seek to preroll.
const SEEK_TIMEOUT: gst::ClockTime = gst::ClockTime::from_mseconds(1500);
/// Timeout pulling the already-prerolled frame from appsink.
const PULL_TIMEOUT: gst::ClockTime = gst::ClockTime::from_mseconds(200);

const GST_PLAY_FLAG_VIDEO: i32 = 1 << 0;
const GST_PLAY_FLAG_AUDIO: i32 = 1 << 1;
const GST_PLAY_FLAG_TEXT: i32 = 1 << 2;

/// Matches `iced_widget::Slider::DEFAULT_MAX_HANDLE_WIDTH` so hover timestamps
/// line up with the clickable rail.
const SLIDER_HANDLE_WIDTH: f32 = 26.0;

/// What the view needs to draw the preview card.
#[derive(Clone)]
pub struct Active {
    pub secs: f64,
    pub pointer_x: f32,
    pub frame: Option<Frame>,
}

/// One decoded thumbnail ready for `widget::image`.
#[derive(Clone, Debug)]
pub struct Frame {
    pub handle: image::Handle,
    pub width: u32,
    pub height: u32,
}

/// Decoded frame returned by the worker for a request.
#[derive(Clone, Debug)]
pub struct Ready {
    pub generation: u64,
    pub secs: u64,
    pub frame: Frame,
}

/// Result delivered from the worker back to the app.
#[derive(Clone, Debug)]
pub enum Outcome {
    Ready(Ready),
    /// One seek produced no frame; later timestamps may still succeed.
    Miss { generation: u64, secs: u64 },
    /// The preview pipeline could not open this file; stop trying until reset.
    Failed { generation: u64 },
}

/// Action returned by [`Preview::on_debounce`].
pub enum Debounce {
    None,
    Rearm(Duration),
    Wait {
        rx: oneshot::Receiver<Outcome>,
        generation: u64,
        secs: u64,
    },
}

struct Request {
    url: url::Url,
    secs: u64,
    generation: u64,
    video_size: (i32, i32),
    reply: oneshot::Sender<Outcome>,
}

#[derive(Clone, Copy)]
struct Hover {
    secs: f64,
    bucket: u64,
    pointer_x: f32,
    moved_at: Instant,
}

struct CachedFrame {
    secs: u64,
    frame: Frame,
}

/// UI-side preview coordinator: debounce, 16-frame LRU cache, lazy worker channel.
#[derive(Default)]
pub struct Preview {
    generation: u64,
    hover: Option<Hover>,
    /// One debounce timer in flight at most (same pattern as `hide_armed`).
    debounce_armed: bool,
    /// Rounded second currently being decoded by the worker.
    in_flight: Option<u64>,
    /// Set if the preview pipeline failed to open the current file.
    disabled: bool,
    cache: VecDeque<CachedFrame>,
    /// Dropping this closes the channel and exits the worker immediately.
    tx: Option<mpsc::Sender<Request>>,
}

impl Preview {
    /// Whether the pointer is currently hovering the video seek bar.
    pub fn is_active(&self) -> bool {
        self.hover.is_some()
    }

    /// Snapshot for rendering the preview card, if currently hovering.
    pub fn active(&self) -> Option<Active> {
        let hover = self.hover?;
        let frame = self.cache_get(hover.bucket).cloned();
        Some(Active { secs: hover.secs, pointer_x: hover.pointer_x, frame })
    }

    /// Keeps the card aligned with the latest window-space pointer coordinate.
    pub fn set_pointer_x(&mut self, pointer_x: f32) {
        if let Some(hover) = &mut self.hover {
            hover.pointer_x = pointer_x;
        }
    }

    /// Updates hover state from a slider-relative `x` and `slider_width`.
    /// Returns a delay when a new debounce timer should be armed.
    pub fn on_move(&mut self, x: f32, slider_width: f32, duration: f64, pointer_x: f32) -> Option<Duration> {
        if !duration.is_finite() || duration <= 0.0 || !slider_width.is_finite() || slider_width <= 0.0 {
            return None;
        }
        let secs = slider_secs(x, slider_width, handle_width(), duration);
        let bucket = secs.round().max(0.0) as u64;
        self.hover = Some(Hover { secs, bucket, pointer_x, moved_at: Instant::now() });

        if self.cache_touch(bucket) || self.disabled || self.in_flight == Some(bucket) {
            return None;
        }
        if !self.debounce_armed {
            self.debounce_armed = true;
            return Some(DEBOUNCE);
        }
        None
    }

    /// Hides the preview card; the worker stays warm until idle timeout or file change.
    pub fn exit(&mut self) {
        self.hover = None;
    }

    /// Tears down the worker and clears cached frames when the file changes or closes.
    pub fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.hover = None;
        self.in_flight = None;
        self.disabled = false;
        self.cache.clear();
        self.tx = None;
    }

    /// Called when the debounce timer fires; either rearms or dispatches to the worker.
    pub fn on_debounce(&mut self, url: Option<&url::Url>, video_size: Option<(i32, i32)>) -> Debounce {
        self.debounce_armed = false;
        let (Some(hover), Some(url), Some(video_size)) = (self.hover, url, video_size) else {
            return Debounce::None;
        };
        if self.disabled || self.cache_get(hover.bucket).is_some() || self.in_flight == Some(hover.bucket) {
            return Debounce::None;
        }
        let left = DEBOUNCE.saturating_sub(hover.moved_at.elapsed());
        if !left.is_zero() {
            self.debounce_armed = true;
            return Debounce::Rearm(left);
        }

        let generation = self.generation;
        let secs = hover.bucket;
        let (reply_tx, reply_rx) = oneshot::channel();
        let req = Request {
            url: url.clone(),
            secs,
            generation,
            video_size,
            reply: reply_tx,
        };
        if self.send(req) {
            self.in_flight = Some(secs);
            Debounce::Wait { rx: reply_rx, generation, secs }
        } else {
            Debounce::None
        }
    }

    /// Applies a worker reply, ignoring anything from an older generation.
    pub fn on_outcome(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Ready(ready) => {
                if ready.generation != self.generation {
                    return;
                }
                if self.in_flight == Some(ready.secs) {
                    self.in_flight = None;
                }
                self.cache_insert(ready.secs, ready.frame);
            }
            Outcome::Miss { generation, secs } => {
                if generation == self.generation && self.in_flight == Some(secs) {
                    self.in_flight = None;
                }
            }
            Outcome::Failed { generation } => {
                if generation == self.generation {
                    self.disabled = true;
                    self.in_flight = None;
                    self.tx = None;
                }
            }
        }
    }

    fn send(&mut self, req: Request) -> bool {
        if let Some(tx) = &self.tx {
            match tx.send(req) {
                Ok(()) => return true,
                // Worker exited on idle timeout; respawn below with the same request.
                Err(mpsc::SendError(req)) => {
                    self.tx = None;
                    return self.spawn_and_send(req);
                }
            }
        }
        self.spawn_and_send(req)
    }

    fn spawn_and_send(&mut self, req: Request) -> bool {
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("lume-player-preview".into())
            .spawn(move || worker_loop(rx));
        if let Err(err) = spawned {
            log::warn!("failed to spawn preview worker thread: {err}");
            return false;
        }
        if tx.send(req).is_err() {
            log::warn!("preview worker exited before accepting request");
            return false;
        }
        self.tx = Some(tx);
        true
    }

    fn cache_get(&self, secs: u64) -> Option<&Frame> {
        self.cache.iter().find(|entry| entry.secs == secs).map(|entry| &entry.frame)
    }

    /// Marks `secs` as most recently used; returns `true` if it was cached.
    fn cache_touch(&mut self, secs: u64) -> bool {
        let Some(pos) = self.cache.iter().position(|entry| entry.secs == secs) else {
            return false;
        };
        if let Some(entry) = self.cache.remove(pos) {
            self.cache.push_back(entry);
        }
        true
    }

    fn cache_insert(&mut self, secs: u64, frame: Frame) {
        if let Some(pos) = self.cache.iter().position(|entry| entry.secs == secs) {
            self.cache.remove(pos);
        }
        self.cache.push_back(CachedFrame { secs, frame });
        while self.cache.len() > CACHE_CAPACITY {
            self.cache.pop_front();
        }
    }
}

/// How wide the seek bar's knob is, in the look in use.
fn handle_width() -> f32 {
    if crate::nevoa::on() { lume_ui::tokens::now().slider.tahoe_knob.0 } else { SLIDER_HANDLE_WIDTH }
}

/// Converts a slider-relative `x` to seconds, matching `iced_widget::Slider`'s
/// handle-inset rail geometry.
pub fn slider_secs(x: f32, width: f32, handle: f32, duration: f64) -> f64 {
    if !duration.is_finite() || duration <= 0.0 || !width.is_finite() || width <= 0.0 {
        return 0.0;
    }
    let handle = handle.min(width);
    let track = width - handle;
    let frac = if track > 0.0 {
        f64::from((x - handle / 2.0) / track).clamp(0.0, 1.0)
    } else {
        f64::from(x / width).clamp(0.0, 1.0)
    };
    (frac * duration).clamp(0.0, duration)
}

/// Computes target thumbnail `(width, height)` for a source video size: 192 px
/// wide, height proportional and even (clean for YUV 4:2:0 scaling).
fn target_size(video_size: (i32, i32)) -> (u32, u32) {
    let (vw, vh) = video_size;
    if vw <= 0 || vh <= 0 {
        return (PREVIEW_WIDTH, DEFAULT_HEIGHT);
    }
    let raw_h = (f64::from(PREVIEW_WIDTH) * f64::from(vh)) / f64::from(vw);
    let even_h = ((raw_h / 2.0).round() as u32).saturating_mul(2).clamp(MIN_HEIGHT, MAX_HEIGHT);
    (PREVIEW_WIDTH, even_h)
}

fn worker_loop(rx: mpsc::Receiver<Request>) {
    let mut pipeline: Option<PreviewPipeline> = None;

    while let Some(mut req) = recv_latest(&rx) {
        while pipeline.as_ref().is_none_or(|p| p.url != req.url) {
            // Drop any previous pipeline before opening a new one.
            drop(pipeline.take());
            let (w, h) = target_size(req.video_size);
            match PreviewPipeline::open(&req.url, w, h) {
                Ok(opened) => pipeline = Some(opened),
                Err(err) => {
                    log::warn!("failed to open preview pipeline for {}: {err}", req.url);
                    let _ = req.reply.send(Outcome::Failed { generation: req.generation });
                    return;
                }
            }
            // Opening may have taken a while; skip straight to the latest request.
            match drain_latest(&rx, req) {
                Some(latest) => req = latest,
                None => return,
            }
        }

        let outcome = match pipeline.as_ref().and_then(|p| p.frame_at(req.secs)) {
            Some(frame) => Outcome::Ready(Ready {
                generation: req.generation,
                secs: req.secs,
                frame,
            }),
            None => Outcome::Miss { generation: req.generation, secs: req.secs },
        };
        let _ = req.reply.send(outcome);
    }
    // `pipeline` drops here, setting GStreamer state to Null before the thread exits.
}

/// Blocks up to `IDLE_TIMEOUT` for a request, then coalesces to the newest pending one.
fn recv_latest(rx: &mpsc::Receiver<Request>) -> Option<Request> {
    let first = match rx.recv_timeout(IDLE_TIMEOUT) {
        Ok(req) => req,
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
    };
    drain_latest(rx, first)
}

/// Drains queued requests and returns only the last one, or `None` if disconnected.
fn drain_latest(rx: &mpsc::Receiver<Request>, mut latest: Request) -> Option<Request> {
    loop {
        match rx.try_recv() {
            Ok(newer) => latest = newer,
            Err(TryRecvError::Empty) => return Some(latest),
            Err(TryRecvError::Disconnected) => return None,
        }
    }
}

/// Dedicated muted, video-only playbin pipeline kept permanently in `PAUSED`.
struct PreviewPipeline {
    url: url::Url,
    pipeline: gst::Pipeline,
    sink: gst_app::AppSink,
    duration: Option<gst::ClockTime>,
}

impl PreviewPipeline {
    fn open(url: &url::Url, width: u32, height: u32) -> Result<Self, String> {
        gst::init().map_err(|e| format!("gst init: {e}"))?;

        let pipeline = gst::ElementFactory::make("playbin")
            .build()
            .map_err(|e| format!("playbin: {e}"))?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "playbin is not a pipeline".to_string())?;

        pipeline.set_property("uri", url.as_str());
        pipeline.set_property("mute", true);
        disable_audio_and_text(&pipeline);

        // Match cosmic_player's HTTP user-agent for remote streams.
        pipeline.connect("element-setup", false, |vals| {
            if let Some(elem) = vals.get(1).and_then(|v| v.get::<gst::Element>().ok())
                && let Some(factory) = elem.factory()
                && factory.name() == "souphttpsrc"
            {
                elem.set_property(
                    "user-agent",
                    "Mozilla/5.0 (X11; Linux x86_64; rv:142.0) Gecko/20100101 Firefox/142.0",
                );
            }
            None
        });

        let (video_sink, sink) = build_video_sink(width, height)?;
        pipeline.set_property("video-sink", &video_sink);

        // Stay in PAUSED: never plays in the background and prerolls on every seek.
        if let Err(err) = pipeline.set_state(gst::State::Paused) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(format!("set_state(Paused): {err}"));
        }
        let (state_res, _, _) = pipeline.state(OPEN_TIMEOUT);
        if let Err(err) = state_res {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(format!("preroll: {err}"));
        }

        // Consume the t=0 preroll sample so subsequent seeks wait for their own frame.
        let _ = sink.try_pull_preroll(PULL_TIMEOUT);
        let duration = pipeline.query_duration::<gst::ClockTime>();
        let preview = Self { url: url.clone(), pipeline, sink, duration };
        preview.drain_bus();
        Ok(preview)
    }

    fn frame_at(&self, secs: u64) -> Option<Frame> {
        while self.sink.try_pull_preroll(gst::ClockTime::ZERO).is_some() {}

        let mut target = gst::ClockTime::from_seconds(secs);
        if let Some(dur) = self.duration.or_else(|| self.pipeline.query_duration::<gst::ClockTime>()) {
            // Stay just inside EOF so keyframe seeks near the end still produce a frame.
            let max = dur.saturating_sub(gst::ClockTime::from_mseconds(100));
            if target > max {
                target = max;
            }
        }

        // Keyframe seek (accurate = false): fast, never decodes intermediate frames.
        if let Err(err) = self.pipeline.seek_simple(
            gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT | gst::SeekFlags::SNAP_BEFORE,
            target,
        ) {
            log::warn!("preview seek to {secs}s failed: {err}");
            return None;
        }

        let (state_res, _, _) = self.pipeline.state(SEEK_TIMEOUT);
        self.drain_bus();
        if let Err(err) = state_res {
            log::warn!("preview preroll at {secs}s failed: {err}");
            return None;
        }

        let sample = self.sink.try_pull_preroll(PULL_TIMEOUT)?;
        sample_to_frame(&sample)
    }

    fn drain_bus(&self) {
        let Some(bus) = self.pipeline.bus() else {
            return;
        };
        while let Some(msg) = bus.pop() {
            if let gst::MessageView::Error(err) = msg.view() {
                log::warn!("preview pipeline error: {}", err.error());
            }
        }
    }
}

impl Drop for PreviewPipeline {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// Clears playbin's audio and subtitle flags so it decodes only the video stream.
fn disable_audio_and_text(pipeline: &gst::Pipeline) {
    let value = pipeline.property_value("flags");
    let Some(mut flags) = value.transform::<i32>().ok().and_then(|v| v.get::<i32>().ok()) else {
        log::warn!("preview playbin flags are not an int");
        return;
    };
    flags = (flags | GST_PLAY_FLAG_VIDEO) & !(GST_PLAY_FLAG_AUDIO | GST_PLAY_FLAG_TEXT);
    match gst::glib::Value::from(flags).transform_with_type(value.type_()) {
        Ok(value) => pipeline.set_property("flags", value),
        Err(err) => log::warn!("failed to set preview playbin flags: {err}"),
    }
}

/// Video sink bin: scales in YUV first, converts the tiny thumbnail to RGBA,
/// applies automatic rotation, and delivers to a non-syncing appsink.
fn build_video_sink(width: u32, height: u32) -> Result<(gst::Bin, gst_app::AppSink), String> {
    let scale = gst::ElementFactory::make("videoscale")
        .property("add-borders", false)
        .build()
        .map_err(|e| format!("videoscale: {e}"))?;
    let convert = gst::ElementFactory::make("videoconvert")
        .build()
        .map_err(|e| format!("videoconvert: {e}"))?;
    let flip = gst::ElementFactory::make("videoflip")
        .property_from_str("method", "automatic")
        .build()
        .ok();
    let sink = gst::ElementFactory::make("appsink")
        .name("preview_sink")
        .build()
        .map_err(|e| format!("appsink: {e}"))?
        .downcast::<gst_app::AppSink>()
        .map_err(|_| "appsink cast failed".to_string())?;

    let caps = gst::Caps::builder("video/x-raw")
        .field("format", "RGBA")
        .field("width", width as i32)
        .field("height", height as i32)
        .build();
    sink.set_caps(Some(&caps));
    sink.set_drop(true);
    sink.set_max_buffers(1);
    sink.set_property("sync", false);
    sink.set_property("enable-last-sample", false);

    let bin = gst::Bin::new();
    let sink_elem = sink.upcast_ref::<gst::Element>();
    if let Some(flip) = &flip {
        bin.add_many([&scale, &convert, flip, sink_elem]).map_err(|e| format!("bin add: {e}"))?;
        gst::Element::link_many([&scale, &convert, flip, sink_elem]).map_err(|e| format!("bin link: {e}"))?;
    } else {
        bin.add_many([&scale, &convert, sink_elem]).map_err(|e| format!("bin add: {e}"))?;
        gst::Element::link_many([&scale, &convert, sink_elem]).map_err(|e| format!("bin link: {e}"))?;
    }

    let sink_pad = scale.static_pad("sink").ok_or_else(|| "videoscale has no sink pad".to_string())?;
    let ghost = gst::GhostPad::with_target(&sink_pad).map_err(|e| format!("ghost pad: {e}"))?;
    bin.add_pad(&ghost).map_err(|e| format!("add ghost pad: {e}"))?;

    Ok((bin, sink))
}

fn sample_to_frame(sample: &gst::Sample) -> Option<Frame> {
    let caps = sample.caps()?;
    let structure = caps.structure(0)?;
    let width = structure.get::<i32>("width").ok()?;
    let height = structure.get::<i32>("height").ok()?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let (w, h) = (width as u32, height as u32);
    let buffer = sample.buffer()?;
    let map = buffer.map_readable().ok()?;
    let bytes = map.as_slice();
    let row_bytes = (w as usize).checked_mul(4)?;
    let expected = row_bytes.checked_mul(h as usize)?;
    if bytes.len() < expected {
        log::warn!("preview frame buffer too small: {} < {expected}", bytes.len());
        return None;
    }
    let pixels = if bytes.len() == expected {
        bytes.to_vec()
    } else {
        let stride = bytes.len() / h as usize;
        if stride < row_bytes {
            return None;
        }
        let mut out = Vec::with_capacity(expected);
        for row in 0..h as usize {
            let start = row * stride;
            out.extend_from_slice(&bytes[start..start + row_bytes]);
        }
        out
    };
    Some(Frame { handle: image::Handle::from_rgba(w, h, pixels), width: w, height: h })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_size_keeps_aspect_and_even_height() {
        assert_eq!(target_size((1920, 1080)), (192, 108));
        assert_eq!(target_size((640, 480)), (192, 144));
        assert_eq!(target_size((2560, 1080)), (192, 82));
        assert_eq!(target_size((1080, 1920)), (192, 342));
        assert_eq!(target_size((0, 0)), (192, 108));
    }

    #[test]
    fn slider_secs_matches_inset_rail() {
        let w = 226.0; // track = 200 px, inset = 13 px on each side
        assert_eq!(slider_secs(0.0, w, SLIDER_HANDLE_WIDTH, 100.0), 0.0);
        assert_eq!(slider_secs(13.0, w, SLIDER_HANDLE_WIDTH, 100.0), 0.0);
        assert!((slider_secs(113.0, w, SLIDER_HANDLE_WIDTH, 100.0) - 50.0).abs() < 1e-6);
        assert_eq!(slider_secs(213.0, w, SLIDER_HANDLE_WIDTH, 100.0), 100.0);
        assert_eq!(slider_secs(226.0, w, SLIDER_HANDLE_WIDTH, 100.0), 100.0);
    }

    /// The preview says the time the seek bar goes to when pressed there, in
    /// the look in use and in the new one.
    #[test]
    fn slider_secs_follows_the_knob_of_the_look() {
        let new = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set.slider.tahoe_knob.0;
        assert!(new > 0.0 && new != SLIDER_HANDLE_WIDTH);
        assert_eq!(handle_width(), if crate::nevoa::on() { new } else { SLIDER_HANDLE_WIDTH });
        let w = 200.0 + new;
        assert_eq!(slider_secs(new / 2.0, w, new, 100.0), 0.0);
        assert!((slider_secs(new / 2.0 + 100.0, w, new, 100.0) - 50.0).abs() < 1e-6);
        assert_eq!(slider_secs(w - new / 2.0, w, new, 100.0), 100.0);
    }

    #[test]
    fn cache_evicts_oldest_past_capacity() {
        let mut preview = Preview::default();
        let make = || Frame { handle: image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]), width: 1, height: 1 };
        for s in 0..(CACHE_CAPACITY as u64 + 4) {
            preview.cache_insert(s, make());
        }
        assert_eq!(preview.cache.len(), CACHE_CAPACITY);
        assert!(preview.cache_get(0).is_none());
        assert!(preview.cache_get(3).is_none());
        assert!(preview.cache_get(4).is_some());
        assert!(preview.cache_get(CACHE_CAPACITY as u64 + 3).is_some());
    }

    /// Decodes real frames from a short generated clip (skipped when the
    /// GStreamer elements to make it are missing).
    #[test]
    fn pipeline_returns_frames_at_seconds() {
        if gst::init().is_err() {
            return;
        }
        let Ok(make) = gst::parse::launch(
            "videotestsrc num-buffers=90 pattern=ball ! video/x-raw,width=320,height=180,framerate=30/1 \
             ! jpegenc ! avimux ! filesink name=out",
        ) else {
            return;
        };
        let Ok(make) = make.downcast::<gst::Pipeline>() else { return };
        let path = std::env::temp_dir().join(format!("lume-preview-{}.avi", std::process::id()));
        if let Some(out) = make.by_name("out") {
            out.set_property("location", path.to_str().unwrap_or_default());
        }
        let _ = make.set_state(gst::State::Playing);
        if let Some(bus) = make.bus() {
            let _ = bus.timed_pop_filtered(
                gst::ClockTime::from_seconds(10),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            );
        }
        let _ = make.set_state(gst::State::Null);

        let url = url::Url::from_file_path(&path).expect("absolute temp path");
        let (w, h) = target_size((320, 180));
        let preview = PreviewPipeline::open(&url, w, h).expect("preview pipeline opens");
        for secs in [0, 1, 2, 9] {
            let frame = preview.frame_at(secs).expect("a frame");
            assert_eq!((frame.width, frame.height), (192, 108));
        }
        drop(preview);
        let _ = std::fs::remove_file(&path);
    }
}
