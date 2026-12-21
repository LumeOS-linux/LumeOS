//! Low-latency hardware-accelerated H.265 / H.264 encoder powered by GStreamer.
//!
//! Selects the best available GPU encoder on the host, and only a GPU one:
//! - HEVC: `vah265enc` (AMD/Intel VA-API) -> `vaapih265enc` -> `nvh265enc`
//! - H.264: `vah264enc` (AMD/Intel VA-API) -> `vaapih264enc` -> `nvh264enc`
//!
//! There is no automatic CPU fallback: CPU video does not hold 60 fps at tablet sizes and takes
//! cores from the desktop. Without a GPU encoder the session is refused with [`NO_GPU_ENCODER`].
//! The software encoders (`x264enc`, `openh264enc`) are only for the bench, behind
//! `LUME_SIDECAR_SWENC=1` / `LUME_SIDECAR_VIDEO=shm` (a VM with no GPU).
//!
//! Configured strictly for real-time Sidecar streaming:
//! - Zero B-frames (`b-frames=0`) for minimal reordering latency
//! - Inline VPS/SPS/PPS headers before every IDR (`config-interval=-1`)
//! - On-demand IDR keyframes via upstream `GstForceKeyUnit`
//! - Live bitrate updates without tearing down the pipeline

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use lume_protocol::SidecarCodec;
use tracing::{debug, info, warn};

use crate::capture::{CapturedFrame, PixelFormat};

static GST_INIT: OnceLock<Result<(), String>> = OnceLock::new();

fn ensure_gst_init() -> Result<(), String> {
    GST_INIT
        .get_or_init(|| gst::init().map_err(|e| format!("gstreamer init failed: {e}")))
        .clone()
}

#[derive(Debug)]
pub struct EncodedUnit {
    pub pts_us: u64,
    pub is_keyframe: bool,
    pub data: Vec<u8>,
}

#[derive(Clone)]
struct SharedBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

/// Vertically oriented, reference-counted raw frame shared between `encode_worker`
/// (which keeps the last frame for idle IDR regeneration) and GStreamer's `appsrc`
/// with zero pixel copies per frame.
#[derive(Clone)]
pub struct SharedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
    data: SharedBytes,
}

impl SharedFrame {
    pub fn from_captured(frame: CapturedFrame) -> (Self, u64) {
        let mut raw = frame.data;
        if frame.y_invert {
            flip_vertical_in_place(&mut raw, frame.stride as usize, frame.height as usize);
        }
        let shared = Self {
            width: frame.width,
            height: frame.height,
            stride: frame.stride,
            format: frame.format,
            data: SharedBytes(Arc::new(raw)),
        };
        (shared, frame.pts_us)
    }

    pub fn gst_format_name(&self) -> &'static str {
        self.format.gst_format_name()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoftwareEncoderPref {
    Auto,
    X264,
    OpenH264,
}

/// Minimum interval between client-requested forced IDR keyframes.
///
/// When a slow or saturated client decoder drops frames (e.g. `SidecarDecoder`'s
/// 35 ms input-buffer poll timeout), it can request an IDR on every frame (~20-30/s).
/// Coalescing requests and capping forced IDRs to at most one per 500 ms (2 Hz) breaks
/// the IDR-storm feedback loop while letting isolated drops recover immediately (0 ms
/// on the first request) or within 500 ms on consecutive drops.
pub const KEYFRAME_MIN_INTERVAL: Duration = Duration::from_millis(500);

/// Minimum quiet period since the last real captured frame before an idle IDR replay
/// of the cached last frame may fire. Keeps active 24-120 Hz animation from triggering
/// duplicate stale-frame replays between normal frames: during motion, pending IDR
/// requests wait for the next fresh frame instead.
pub const IDLE_IDR_MIN_QUIET: Duration = Duration::from_millis(200);

/// Returns how long to wait before an idle IDR replay is allowed, given the timestamp
/// of the last real captured frame and the `IdrGate` cooldown (`idr_ready_in`).
///
/// - `None`: no IDR request is pending.
/// - `Some(Duration::ZERO)`: both the IDR throttle and the quiet period (`>= min_quiet`)
///   have elapsed, so replaying the cached last frame as an IDR is allowed now.
/// - `Some(wait)`: wait at least `wait` so any fresh frame arriving during animation
///   takes precedence over an idle replay.
pub fn idle_idr_wait(
    last_frame_at: Instant,
    idr_ready_in: Option<Duration>,
    now: Instant,
    min_quiet: Duration,
) -> Option<Duration> {
    let idr_rem = idr_ready_in?;
    let quiet_rem = min_quiet.saturating_sub(now.saturating_duration_since(last_frame_at));
    Some(idr_rem.max(quiet_rem))
}

/// Pure coalescing + rate-limiting state machine for client IDR requests.
#[derive(Debug)]
pub struct KeyframeThrottle {
    min_interval: Duration,
    pending: bool,
    last_issued: Option<Instant>,
    requests: u64,
    issued: u64,
}

impl KeyframeThrottle {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            pending: false,
            last_issued: None,
            requests: 0,
            issued: 0,
        }
    }

    /// Records a client IDR request, coalescing duplicates while one is already pending
    /// or inside the cooldown window.
    pub fn request(&mut self) {
        self.requests = self.requests.saturating_add(1);
        self.pending = true;
    }

    /// Consumes a pending IDR request if the minimum spacing since the last forced IDR
    /// has elapsed. Returns `true` when the encoder should issue an IDR now.
    pub fn take_if_ready(&mut self, now: Instant) -> bool {
        if !self.pending {
            return false;
        }
        if let Some(last) = self.last_issued
            && now.saturating_duration_since(last) < self.min_interval
        {
            return false;
        }
        self.pending = false;
        self.last_issued = Some(now);
        self.issued = self.issued.saturating_add(1);
        true
    }

    /// Remaining cooldown before a pending request can fire, or `None` if nothing is pending.
    pub fn time_until_ready(&self, now: Instant) -> Option<Duration> {
        if !self.pending {
            return None;
        }
        match self.last_issued {
            Some(last) => {
                Some(self.min_interval.saturating_sub(now.saturating_duration_since(last)))
            }
            None => Some(Duration::ZERO),
        }
    }

    pub fn requests(&self) -> u64 {
        self.requests
    }

    pub fn issued(&self) -> u64 {
        self.issued
    }
}

/// Thread-safe IDR request coalescer and rate limiter shared between the TCP reader,
/// encoder paths (`ext_capture` and `encode_worker`), and stream telemetry.
#[derive(Debug)]
pub struct IdrGate {
    inner: Mutex<KeyframeThrottle>,
    requests: AtomicU64,
    forced: AtomicU64,
}

impl IdrGate {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            inner: Mutex::new(KeyframeThrottle::new(min_interval)),
            requests: AtomicU64::new(0),
            forced: AtomicU64::new(0),
        }
    }

    pub fn record_request(&self) {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.request();
    }

    pub fn take_if_ready(&self, now: Instant) -> bool {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.take_if_ready(now) {
            self.forced.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub fn time_until_ready(&self, now: Instant) -> Option<Duration> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.time_until_ready(now)
    }

    pub fn request_count(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    pub fn forced_count(&self) -> u64 {
        self.forced.load(Ordering::Relaxed)
    }
}

impl Default for IdrGate {
    fn default() -> Self {
        Self::new(KEYFRAME_MIN_INTERVAL)
    }
}

pub struct VideoEncoder {
    pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    appsink: gst_app::AppSink,
    encoder: gst::Element,
    codec: SidecarCodec,
    encoder_name: String,
    width: u32,
    height: u32,
    format: String,
    frame_duration_ns: u64,
}

impl VideoEncoder {
    /// Checks which codec is best supported on this host given client preferences.
    /// The first codec the client accepts that a GPU encoder here can make; `None` when the
    /// host has no GPU encoder for any of them (the session is then refused, see [`NO_GPU_ENCODER`]).
    pub fn pick_codec(preferred: &[SidecarCodec]) -> Option<SidecarCodec> {
        let _ = ensure_gst_init();
        pick_hardware_codec(preferred, |c| find_encoder_factory(c).is_some())
    }

    /// Selects a codec for the explicit software-encoding proof path (`LUME_SIDECAR_SWENC=1` /
    /// `LUME_SIDECAR_VIDEO=shm`), ignoring VA-API/NVENC plugins and preferring H.264 whenever
    /// accepted by the client for speed and Android MediaCodec compatibility.
    pub fn pick_software_codec(preferred: &[SidecarCodec], pref: SoftwareEncoderPref) -> SidecarCodec {
        let _ = ensure_gst_init();
        let wants_h264 = preferred.is_empty() || preferred.contains(&SidecarCodec::H264);
        if wants_h264 && find_software_encoder_factory(SidecarCodec::H264, pref).is_some() {
            return SidecarCodec::H264;
        }
        for &c in preferred {
            if find_software_encoder_factory(c, pref).is_some() {
                return c;
            }
        }
        SidecarCodec::H264
    }

    pub fn new(
        codec: SidecarCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        pixel_format: &str,
    ) -> Result<Self, String> {
        Self::new_internal(codec, width, height, fps, bitrate_kbps, pixel_format, None)
    }

    pub fn new_software(
        codec: SidecarCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        pixel_format: &str,
        pref: SoftwareEncoderPref,
    ) -> Result<Self, String> {
        Self::new_internal(codec, width, height, fps, bitrate_kbps, pixel_format, Some(pref))
    }

    fn new_internal(
        codec: SidecarCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        pixel_format: &str,
        software_pref: Option<SoftwareEncoderPref>,
    ) -> Result<Self, String> {
        ensure_gst_init()?;
        let fps = fps.clamp(15, 120);
        let bitrate_kbps = bitrate_kbps.clamp(1_000, 100_000);

        let (enc_name, parser_name, out_mime) = match software_pref {
            Some(pref) => select_software_chain(codec, pref)?,
            None => select_chain(codec)?,
        };
        info!(
            ?codec,
            encoder = %enc_name,
            software_only = software_pref.is_some(),
            width,
            height,
            fps,
            bitrate_kbps,
            pixel_format,
            "initializing GStreamer Sidecar encoder"
        );

        let pipeline = gst::Pipeline::new();
        let appsrc = gst_app::AppSrc::builder()
            .name("src")
            .is_live(true)
            .format(gst::Format::Time)
            .block(false)
            .build();
        if appsrc.has_property("max-buffers", None) {
            appsrc.set_property("max-buffers", 2u64);
        }
        if appsrc.has_property("leaky-type", None) {
            appsrc.set_property_from_str("leaky-type", "downstream");
        }

        let src_caps = gst::Caps::builder("video/x-raw")
            .field("format", pixel_format)
            .field("width", width as i32)
            .field("height", height as i32)
            .field("framerate", gst::Fraction::new(fps as i32, 1))
            .build();
        appsrc.set_caps(Some(&src_caps));

        // Prefer GPU color conversion (vapostproc: BGRA -> NV12 in VAMemory) when using VA-API
        // to eliminate ~15-30 ms of CPU BGRA->NV12 conversion per frame.
        let use_va_postproc = software_pref.is_none()
            && enc_name.starts_with("va")
            && gst::ElementFactory::find("vapostproc").is_some();
        // openh264enc only accepts I420; x264enc and x265enc accept I420 natively as well.
        let sw_yuv_format = if enc_name == "openh264enc" || software_pref.is_some() {
            "I420"
        } else {
            "NV12"
        };

        let (convert, enc_in_caps) = if use_va_postproc {
            let vp = gst::ElementFactory::make("vapostproc")
                .name("conv")
                .build()
                .map_err(|e| format!("failed to create vapostproc: {e}"))?;
            let caps = gst::ElementFactory::make("capsfilter")
                .name("enc_caps")
                .property(
                    "caps",
                    gst::Caps::builder("video/x-raw")
                        .features(["memory:VAMemory"])
                        .field("format", "NV12")
                        .build(),
                )
                .build()
                .map_err(|e| format!("failed to create enc_caps: {e}"))?;
            info!("using GPU vapostproc (BGRA -> VAMemory NV12)");
            (vp, caps)
        } else {
            let vc = gst::ElementFactory::make("videoconvert")
                .name("conv")
                .build()
                .map_err(|e| format!("failed to create videoconvert: {e}"))?;
            let caps = gst::ElementFactory::make("capsfilter")
                .name("enc_caps")
                .property(
                    "caps",
                    gst::Caps::builder("video/x-raw")
                        .field("format", sw_yuv_format)
                        .build(),
                )
                .build()
                .map_err(|e| format!("failed to create enc_caps: {e}"))?;
            (vc, caps)
        };

        let encoder = gst::ElementFactory::make(&enc_name)
            .name("enc")
            .build()
            .map_err(|e| format!("failed to create encoder {enc_name}: {e}"))?;
        configure_encoder(&encoder, &enc_name, bitrate_kbps, fps);

        let parser = gst::ElementFactory::make(parser_name)
            .name("parse")
            .build()
            .map_err(|e| format!("failed to create parser {parser_name}: {e}"))?;
        if parser.has_property("config-interval", None) {
            parser.set_property("config-interval", -1i32);
        }

        let out_caps_builder = gst::Caps::builder(out_mime)
            .field("stream-format", "byte-stream")
            .field("alignment", "au");
        let out_caps_built = if software_pref.is_some() && codec == SidecarCodec::H264 {
            out_caps_builder
                .field("profile", "constrained-baseline")
                .build()
        } else {
            out_caps_builder.build()
        };
        let out_caps = gst::ElementFactory::make("capsfilter")
            .name("out_caps")
            .property("caps", out_caps_built)
            .build()
            .map_err(|e| format!("failed to create out_caps: {e}"))?;

        // NEVER drop encoded P-frames after the encoder (dropping a single P-frame
        // corrupts all following frames until the next IDR keyframe -> visual artifacts).
        // Frame dropping happens strictly upstream at raw capture before encode.
        let appsink = gst_app::AppSink::builder()
            .name("sink")
            .sync(false)
            .max_buffers(8)
            .drop(false)
            .build();

        pipeline
            .add_many([
                appsrc.upcast_ref(),
                &convert,
                &enc_in_caps,
                &encoder,
                &parser,
                &out_caps,
                appsink.upcast_ref(),
            ])
            .map_err(|e| format!("pipeline add_many failed: {e}"))?;

        gst::Element::link_many([
            appsrc.upcast_ref(),
            &convert,
            &enc_in_caps,
            &encoder,
            &parser,
            &out_caps,
            appsink.upcast_ref(),
        ])
        .map_err(|e| format!("pipeline link_many failed: {e}"))?;

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("failed to start GStreamer pipeline ({enc_name}): {e}"))?;

        Ok(Self {
            pipeline,
            appsrc,
            appsink,
            encoder,
            codec,
            encoder_name: enc_name,
            width,
            height,
            format: pixel_format.to_string(),
            frame_duration_ns: 1_000_000_000u64 / fps as u64,
        })
    }

    pub fn codec(&self) -> SidecarCodec {
        self.codec
    }

    pub fn encoder_name(&self) -> &str {
        &self.encoder_name
    }

    pub fn matches_frame(&self, frame: &CapturedFrame) -> bool {
        self.width == frame.width
            && self.height == frame.height
            && self.format == frame.format.gst_format_name()
    }

    pub fn matches_shared_frame(&self, frame: &SharedFrame) -> bool {
        self.width == frame.width
            && self.height == frame.height
            && self.format == frame.gst_format_name()
    }

    /// Pushes a raw captured frame into the encoder.
    pub fn push_frame(&self, frame: CapturedFrame) -> Result<(), String> {
        let (shared, pts_us) = SharedFrame::from_captured(frame);
        self.push_shared_frame(&shared, pts_us)
    }

    /// Pushes a shared, already-oriented frame into the encoder without copying pixel data.
    pub fn push_shared_frame(&self, frame: &SharedFrame, pts_us: u64) -> Result<(), String> {
        let mut buffer = gst::Buffer::from_slice(frame.data.clone());
        {
            let buf_ref = buffer
                .get_mut()
                .ok_or_else(|| "buffer not writable".to_string())?;
            buf_ref.set_pts(gst::ClockTime::from_useconds(pts_us));
            buf_ref.set_duration(gst::ClockTime::from_nseconds(self.frame_duration_ns));
        }
        self.appsrc
            .push_buffer(buffer)
            .map(|_| ())
            .map_err(|e| format!("appsrc push_buffer failed: {e:?}"))
    }

    /// Clones the underlying `AppSink` so a dedicated pull thread can drain encoded
    /// access units in parallel with `push_frame` with zero polling sleep.
    pub fn appsink(&self) -> gst_app::AppSink {
        self.appsink.clone()
    }

    /// Pulls the next encoded Annex-B Access Unit (blocking up to `timeout`).
    pub fn pull_unit(&self, timeout: std::time::Duration) -> Option<EncodedUnit> {
        pull_unit_from_sink(&self.appsink, timeout)
    }

    /// Requests an immediate IDR keyframe from the encoder (e.g. on client recovery).
    pub fn force_keyframe(&self) -> bool {
        let ev = gst_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build();
        // Send upstream through the sink element (not `pad.send_event` on a sink pad, which
        // rejects upstream events as wrong-direction).
        let ok = self.appsink.send_event(ev);
        debug!(ok, "sent ForceKeyUnit upstream event");
        ok
    }

    /// Updates encoder target bitrate dynamically without interrupting the stream.
    pub fn set_bitrate(&self, bitrate_kbps: u32) {
        let kbps = bitrate_kbps.clamp(1_000, 100_000);
        if self.encoder.has_property("bitrate", None) {
            let prop_val = encoder_bitrate_property_value(&self.encoder_name, kbps);
            self.encoder.set_property("bitrate", prop_val);
            info!(kbps, encoder = %self.encoder_name, "updated live bitrate");
        }
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        let _ = self.appsrc.end_of_stream();
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn encoder_bitrate_property_value(name: &str, bitrate_kbps: u32) -> u32 {
    if name == "openh264enc" {
        bitrate_kbps.saturating_mul(1_000)
    } else {
        bitrate_kbps
    }
}

fn software_candidates(codec: SidecarCodec, pref: SoftwareEncoderPref) -> &'static [&'static str] {
    match (codec, pref) {
        (SidecarCodec::Hevc, _) => &["x265enc"],
        (SidecarCodec::H264, SoftwareEncoderPref::OpenH264) => &["openh264enc", "x264enc"],
        (SidecarCodec::H264, SoftwareEncoderPref::Auto | SoftwareEncoderPref::X264) => {
            &["x264enc", "openh264enc"]
        }
    }
}

fn find_software_encoder_factory(codec: SidecarCodec, pref: SoftwareEncoderPref) -> Option<String> {
    for &name in software_candidates(codec, pref) {
        if gst::ElementFactory::find(name).is_some() {
            return Some(name.to_string());
        }
    }
    None
}

/// Why a session is refused when the host has no GPU encoder: shown on the tablet and the PC.
pub const NO_GPU_ENCODER: &str = "Este PC não tem codificador de vídeo na placa (VA-API: vah265enc/vah264enc). \
O Sidecar não codifica vídeo na CPU. Instale o plugin VA do GStreamer (gst-plugins-bad, elemento \
«va») e o driver VA da placa (mesa-va-drivers / libva-mesa-driver).";

/// GPU encoders only, best first. CPU encoders are never here (see the module docs).
pub fn hardware_candidates(codec: SidecarCodec) -> &'static [&'static str] {
    match codec {
        SidecarCodec::Hevc => &["vah265enc", "vaapih265enc", "nvh265enc"],
        SidecarCodec::H264 => &["vah264enc", "vaapih264enc", "nvh264enc"],
    }
}

/// [`VideoEncoder::pick_codec`] without GStreamer: `has` says whether a GPU encoder exists for a
/// codec. An empty preference list means the client takes either (HEVC first: smaller at the
/// same quality, and faster on the AMD encoders measured).
pub fn pick_hardware_codec(
    preferred: &[SidecarCodec],
    has: impl Fn(SidecarCodec) -> bool,
) -> Option<SidecarCodec> {
    let any = [SidecarCodec::Hevc, SidecarCodec::H264];
    let list: &[SidecarCodec] = if preferred.is_empty() { &any } else { preferred };
    list.iter().copied().find(|&c| has(c))
}

fn find_encoder_factory(codec: SidecarCodec) -> Option<String> {
    for &name in hardware_candidates(codec) {
        if gst::ElementFactory::find(name).is_some() {
            return Some(name.to_string());
        }
    }
    None
}

fn select_chain(codec: SidecarCodec) -> Result<(String, &'static str, &'static str), String> {
    let enc = find_encoder_factory(codec)
        .ok_or_else(|| format!("no GPU encoder for {codec:?}: {NO_GPU_ENCODER}"))?;
    match codec {
        SidecarCodec::Hevc => Ok((enc, "h265parse", "video/x-h265")),
        SidecarCodec::H264 => Ok((enc, "h264parse", "video/x-h264")),
    }
}

fn select_software_chain(
    codec: SidecarCodec,
    pref: SoftwareEncoderPref,
) -> Result<(String, &'static str, &'static str), String> {
    let enc = find_software_encoder_factory(codec, pref)
        .ok_or_else(|| format!("no GStreamer software encoder found for codec {codec:?}"))?;
    match codec {
        SidecarCodec::Hevc => Ok((enc, "h265parse", "video/x-h265")),
        SidecarCodec::H264 => Ok((enc, "h264parse", "video/x-h264")),
    }
}

fn configure_encoder(enc: &gst::Element, name: &str, bitrate_kbps: u32, fps: u32) {
    if enc.has_property("bitrate", None) {
        enc.set_property("bitrate", encoder_bitrate_property_value(name, bitrate_kbps));
    }
    if enc.has_property("b-frames", None) {
        enc.set_property("b-frames", 0u32);
    }
    if enc.has_property("bframes", None) {
        enc.set_property("bframes", 0u32);
    }
    if enc.has_property("key-int-max", None) {
        enc.set_property("key-int-max", fps);
    }
    if enc.has_property("aud", None) {
        enc.set_property("aud", true);
    }
    if name.starts_with("va") {
        // VA-API low-latency tuning: single ref frame, tight CPB buffer, bounded QP.
        if enc.has_property("target-usage", None) {
            enc.set_property("target-usage", 7u32);
        }
        if enc.has_property("rate-control", None) {
            enc.set_property_from_str("rate-control", "vbr");
        }
        if enc.has_property("cpb-size", None) {
            enc.set_property("cpb-size", (bitrate_kbps / 4).max(500));
        }
        if enc.has_property("max-qp", None) {
            enc.set_property("max-qp", 36u32);
        }
        if enc.has_property("num-slices", None) {
            enc.set_property("num-slices", 1u32);
        }
    } else if name == "x264enc" {
        if enc.has_property("tune", None) {
            enc.set_property_from_str("tune", "zerolatency");
        }
        if enc.has_property("speed-preset", None) {
            enc.set_property_from_str("speed-preset", "ultrafast");
        }
        if enc.has_property("byte-stream", None) {
            enc.set_property("byte-stream", true);
        }
        if enc.has_property("sliced-threads", None) {
            // Keep sliced-threads=true with threads>1: frame-level threading buffers 3 frames
            // (~100 ms at 30 fps) and holds the last frames on idle screens.
            enc.set_property("sliced-threads", true);
        }
        if enc.has_property("threads", None) {
            enc.set_property("threads", 4u32);
        }
        if enc.has_property("key-int-max", None) {
            enc.set_property("key-int-max", fps * 2);
        }
    } else if name == "openh264enc" {
        if enc.has_property("complexity", None) {
            enc.set_property_from_str("complexity", "low");
        }
        if enc.has_property("rate-control", None) {
            enc.set_property_from_str("rate-control", "bitrate");
        }
        if enc.has_property("usage-type", None) {
            enc.set_property_from_str("usage-type", "screen");
        }
        if enc.has_property("gop-size", None) {
            enc.set_property("gop-size", fps * 2);
        }
        if enc.has_property("multi-thread", None) {
            enc.set_property("multi-thread", 4u32);
        }
    } else if name == "x265enc" {
        if enc.has_property("tune", None) {
            enc.set_property_from_str("tune", "zerolatency");
        }
        if enc.has_property("speed-preset", None) {
            enc.set_property_from_str("speed-preset", "ultrafast");
        }
    } else {
        warn!(encoder = %name, "using default properties for encoder");
    }
}

/// Extracts an encoded buffer's PTS in microseconds in running-time space.
///
/// `GstVideoEncoder`-based encoders (notably `x264enc`) shift output buffer PTS by a large
/// `min_pts` offset (e.g. +1000 h) while shifting `segment.start` by the same amount.
/// Converting via `segment.to_running_time` strips that offset cleanly even if upstream
/// drops frames, without needing a fragile FIFO rewrite.
fn sample_pts_us(sample: &gst::Sample, buffer: &gst::BufferRef) -> u64 {
    let raw_pts = buffer.pts();
    let running = sample
        .segment()
        .and_then(|seg| seg.downcast_ref::<gst::ClockTime>())
        .and_then(|seg| seg.to_running_time(raw_pts));
    running.or(raw_pts).map(|t| t.useconds()).unwrap_or(0)
}

pub fn pull_unit_from_sink(
    appsink: &gst_app::AppSink,
    timeout: std::time::Duration,
) -> Option<EncodedUnit> {
    let gst_timeout = gst::ClockTime::from_nseconds(timeout.as_nanos() as u64);
    let sample = appsink.try_pull_sample(gst_timeout)?;
    let buffer = sample.buffer()?;
    let is_keyframe = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
    let pts_us = sample_pts_us(&sample, buffer);
    let map = buffer.map_readable().ok()?;
    Some(EncodedUnit {
        pts_us,
        is_keyframe,
        data: map.as_slice().to_vec(),
    })
}

fn flip_vertical_in_place(buf: &mut [u8], stride: usize, height: usize) {
    if stride == 0 || height < 2 || buf.len() < stride * height {
        return;
    }
    let mut tmp = vec![0u8; stride];
    for row in 0..(height / 2) {
        let top = row * stride;
        let bot = (height - 1 - row) * stride;
        tmp.copy_from_slice(&buf[top..top + stride]);
        buf.copy_within(bot..bot + stride, top);
        buf[bot..bot + stride].copy_from_slice(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flip_vertical_swaps_rows_cleanly() {
        let mut img = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        flip_vertical_in_place(&mut img, 4, 3);
        assert_eq!(img, vec![9, 10, 11, 12, 5, 6, 7, 8, 1, 2, 3, 4]);
    }

    #[test]
    fn a_picked_codec_always_has_a_gpu_encoder_here() {
        // Hosts without a GPU (the bench VMs) pick nothing; with one, the pick is real.
        if let Some(c) = VideoEncoder::pick_codec(&[SidecarCodec::Hevc, SidecarCodec::H264]) {
            let enc = find_encoder_factory(c).expect("picked without an encoder");
            assert!(hardware_candidates(c).contains(&enc.as_str()));
        }
    }

    #[test]
    fn software_candidates_honor_encoder_preference_and_bitrate_units() {
        assert_eq!(
            software_candidates(SidecarCodec::H264, SoftwareEncoderPref::Auto),
            &["x264enc", "openh264enc"]
        );
        assert_eq!(
            software_candidates(SidecarCodec::H264, SoftwareEncoderPref::OpenH264),
            &["openh264enc", "x264enc"]
        );
        assert_eq!(encoder_bitrate_property_value("x264enc", 8_000), 8_000);
        assert_eq!(encoder_bitrate_property_value("openh264enc", 8_000), 8_000_000);
    }

    #[test]
    fn keyframe_throttle_coalesces_bursts_and_caps_rate() {
        let mut th = KeyframeThrottle::new(KEYFRAME_MIN_INTERVAL);
        let t0 = Instant::now();

        assert!(!th.take_if_ready(t0));
        assert_eq!(th.time_until_ready(t0), None);

        // Multiple requests before consumption coalesce into a single immediate IDR.
        for _ in 0..5 {
            th.request();
        }
        assert_eq!(th.time_until_ready(t0), Some(Duration::ZERO));
        assert!(th.take_if_ready(t0));
        assert!(!th.take_if_ready(t0));
        assert_eq!(th.requests(), 5);
        assert_eq!(th.issued(), 1);

        // Requests during the 500 ms cooldown coalesce and wait until the interval elapses.
        th.request();
        assert!(!th.take_if_ready(t0 + Duration::from_millis(100)));
        th.request();
        assert_eq!(
            th.time_until_ready(t0 + Duration::from_millis(200)),
            Some(Duration::from_millis(300))
        );
        assert!(!th.take_if_ready(t0 + Duration::from_millis(499)));

        // Coalesced request fires once when the cooldown ends; no extra IDR without new request.
        assert!(th.take_if_ready(t0 + Duration::from_millis(500)));
        assert!(!th.take_if_ready(t0 + Duration::from_millis(501)));
        assert_eq!(th.time_until_ready(t0 + Duration::from_millis(600)), None);
        assert_eq!(th.requests(), 7);
        assert_eq!(th.issued(), 2);

        // Simulated 20 req/s stall for 2.0 s after cooldown: at most 4 forced IDRs.
        let base = t0 + Duration::from_secs(2);
        let before = th.issued();
        for step in 0..40 {
            let now = base + Duration::from_millis(step * 50);
            th.request();
            let _ = th.take_if_ready(now);
        }
        assert_eq!(th.issued() - before, 4);
    }

    #[test]
    fn idr_gate_counts_requests_and_forced_idrs() {
        let gate = IdrGate::new(KEYFRAME_MIN_INTERVAL);
        let t0 = Instant::now();
        gate.record_request();
        gate.record_request();
        assert!(gate.take_if_ready(t0));
        gate.record_request();
        assert!(!gate.take_if_ready(t0 + Duration::from_millis(100)));
        assert!(gate.take_if_ready(t0 + KEYFRAME_MIN_INTERVAL));
        assert_eq!(gate.request_count(), 3);
        assert_eq!(gate.forced_count(), 2);
    }

    #[test]
    fn idle_idr_does_not_fire_during_30fps_animation() {
        let t0 = Instant::now();
        // Simulate 30 frames arriving every 33 ms with an always-ready IDR request:
        // checking between frames must never authorize an idle replay.
        for frame_idx in 0..30u64 {
            let last_frame_at = t0 + Duration::from_millis(frame_idx * 33);
            for offset_ms in [0u64, 10, 20, 32] {
                let now = last_frame_at + Duration::from_millis(offset_ms);
                let wait = idle_idr_wait(
                    last_frame_at,
                    Some(Duration::ZERO),
                    now,
                    IDLE_IDR_MIN_QUIET,
                );
                assert!(
                    wait.is_some_and(|d| d > Duration::ZERO),
                    "unexpected idle replay at frame {frame_idx} +{offset_ms}ms: {wait:?}"
                );
            }
        }
    }

    #[test]
    fn idle_idr_waits_for_both_quiet_period_and_throttle() {
        let t0 = Instant::now();
        assert_eq!(idle_idr_wait(t0, None, t0 + Duration::from_secs(1), IDLE_IDR_MIN_QUIET), None);
        assert_eq!(
            idle_idr_wait(t0, Some(Duration::ZERO), t0 + Duration::from_millis(50), IDLE_IDR_MIN_QUIET),
            Some(Duration::from_millis(150))
        );
        assert_eq!(
            idle_idr_wait(t0, Some(Duration::ZERO), t0 + Duration::from_millis(199), IDLE_IDR_MIN_QUIET),
            Some(Duration::from_millis(1))
        );
        assert_eq!(
            idle_idr_wait(t0, Some(Duration::ZERO), t0 + IDLE_IDR_MIN_QUIET, IDLE_IDR_MIN_QUIET),
            Some(Duration::ZERO)
        );
        // Quiet period elapsed, but IDR throttle still has 300 ms remaining.
        assert_eq!(
            idle_idr_wait(
                t0,
                Some(Duration::from_millis(300)),
                t0 + Duration::from_millis(250),
                IDLE_IDR_MIN_QUIET,
            ),
            Some(Duration::from_millis(300))
        );
    }

    #[test]
    fn sample_pts_us_strips_segment_running_time_offset() {
        ensure_gst_init().unwrap();

        // Simulate x264enc shifting both segment.start and buffer PTS by +1000 hours.
        let offset = gst::ClockTime::from_seconds(3_600_000);
        let orig_us = 123_456u64;
        let mut seg = gst::FormattedSegment::<gst::ClockTime>::new();
        seg.set_start(offset);
        let mut buf = gst::Buffer::new();
        buf.get_mut()
            .unwrap()
            .set_pts(offset + gst::ClockTime::from_useconds(orig_us));
        let sample = gst::Sample::builder().buffer(&buf).segment(&seg).build();
        assert_eq!(sample_pts_us(&sample, sample.buffer().unwrap()), orig_us);

        // Unshifted time segment preserves PTS directly.
        let zero_seg = gst::FormattedSegment::<gst::ClockTime>::new();
        let mut buf2 = gst::Buffer::new();
        buf2.get_mut()
            .unwrap()
            .set_pts(gst::ClockTime::from_useconds(55_000));
        let sample2 = gst::Sample::builder()
            .buffer(&buf2)
            .segment(&zero_seg)
            .build();
        assert_eq!(sample_pts_us(&sample2, sample2.buffer().unwrap()), 55_000);

        // Missing segment falls back to raw buffer PTS.
        let mut buf3 = gst::Buffer::new();
        buf3.get_mut()
            .unwrap()
            .set_pts(gst::ClockTime::from_useconds(77_000));
        let sample3 = gst::Sample::builder().buffer(&buf3).build();
        assert_eq!(sample_pts_us(&sample3, sample3.buffer().unwrap()), 77_000);
    }

    #[test]
    fn the_cpu_encoders_are_never_a_normal_choice() {
        for codec in [SidecarCodec::Hevc, SidecarCodec::H264] {
            for name in hardware_candidates(codec) {
                assert!(
                    !["x264enc", "x265enc", "openh264enc"].contains(name),
                    "{name} is a CPU encoder in the GPU list for {codec:?}"
                );
            }
        }
        assert_eq!(hardware_candidates(SidecarCodec::Hevc)[0], "vah265enc");
        assert_eq!(hardware_candidates(SidecarCodec::H264)[0], "vah264enc");
    }

    #[test]
    fn without_a_gpu_encoder_there_is_no_codec_to_pick() {
        let both = [SidecarCodec::Hevc, SidecarCodec::H264];
        assert_eq!(pick_hardware_codec(&both, |_| false), None);
        assert_eq!(pick_hardware_codec(&both, |_| true), Some(SidecarCodec::Hevc));
        // Only H.264 on the GPU: the client's second choice, never a CPU HEVC.
        assert_eq!(
            pick_hardware_codec(&both, |c| c == SidecarCodec::H264),
            Some(SidecarCodec::H264)
        );
        // A client that takes only HEVC, on a GPU with only H.264: refused, not downgraded.
        assert_eq!(pick_hardware_codec(&[SidecarCodec::Hevc], |c| c == SidecarCodec::H264), None);
        // No preference: HEVC first.
        assert_eq!(pick_hardware_codec(&[], |_| true), Some(SidecarCodec::Hevc));
    }
}
