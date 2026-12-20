//! Low-latency hardware-accelerated H.265 / H.264 encoder powered by GStreamer.
//!
//! Automatically selects the best available hardware encoder on the host:
//! - HEVC: `vah265enc` (AMD/Intel VA-API) -> `nvh265enc` -> `x265enc`
//! - H.264: `vah264enc` (AMD/Intel VA-API) -> `nvh264enc` -> `x264enc`
//!
//! Configured strictly for real-time Sidecar streaming:
//! - Zero B-frames (`b-frames=0`) for minimal reordering latency
//! - Inline VPS/SPS/PPS headers before every IDR (`config-interval=-1`)
//! - On-demand IDR keyframes via upstream `GstForceKeyUnit`
//! - Live bitrate updates without tearing down the pipeline

use std::sync::OnceLock;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use lume_protocol::SidecarCodec;
use tracing::{debug, info, warn};

use crate::capture::CapturedFrame;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoftwareEncoderPref {
    Auto,
    X264,
    OpenH264,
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
    pub fn pick_codec(preferred: &[SidecarCodec]) -> SidecarCodec {
        let _ = ensure_gst_init();
        for &c in preferred {
            if find_encoder_factory(c).is_some() {
                return c;
            }
        }
        SidecarCodec::H264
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

    /// Pushes a raw captured frame into the hardware encoder.
    pub fn push_frame(&self, frame: CapturedFrame) -> Result<(), String> {
        let mut raw = frame.data;
        if frame.y_invert {
            flip_vertical_in_place(&mut raw, frame.stride as usize, frame.height as usize);
        }
        let mut buffer = gst::Buffer::from_mut_slice(raw);
        {
            let buf_ref = buffer
                .get_mut()
                .ok_or_else(|| "buffer not writable".to_string())?;
            buf_ref.set_pts(gst::ClockTime::from_useconds(frame.pts_us));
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
    pub fn force_keyframe(&self) {
        let ev = gst_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build();
        // Send upstream through the sink element (not `pad.send_event` on a sink pad, which
        // rejects upstream events as wrong-direction).
        let ok = self.appsink.send_event(ev);
        debug!(ok, "sent ForceKeyUnit upstream event");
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

fn find_encoder_factory(codec: SidecarCodec) -> Option<String> {
    let candidates: &[&str] = match codec {
        SidecarCodec::Hevc => &["vah265enc", "vaapih265enc", "nvh265enc", "x265enc"],
        SidecarCodec::H264 => &["vah264enc", "vaapih264enc", "nvh264enc", "x264enc", "openh264enc"],
    };
    for &name in candidates {
        if gst::ElementFactory::find(name).is_some() {
            return Some(name.to_string());
        }
    }
    None
}

fn select_chain(codec: SidecarCodec) -> Result<(String, &'static str, &'static str), String> {
    let enc = find_encoder_factory(codec)
        .ok_or_else(|| format!("no GStreamer encoder found for codec {codec:?}"))?;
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

pub fn pull_unit_from_sink(
    appsink: &gst_app::AppSink,
    timeout: std::time::Duration,
) -> Option<EncodedUnit> {
    let gst_timeout = gst::ClockTime::from_nseconds(timeout.as_nanos() as u64);
    let sample = appsink.try_pull_sample(gst_timeout)?;
    let buffer = sample.buffer()?;
    let is_keyframe = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
    let pts_us = buffer.pts().map(|t| t.useconds()).unwrap_or(0);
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
    fn host_has_at_least_one_h264_or_hevc_encoder() {
        let chosen = VideoEncoder::pick_codec(&[SidecarCodec::Hevc, SidecarCodec::H264]);
        assert!(matches!(chosen, SidecarCodec::Hevc | SidecarCodec::H264));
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
}
