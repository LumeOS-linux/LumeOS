//! Native zero-copy Wayland `ext_image_copy_capture_v1` + GBM DMA-BUF + GStreamer VA-API
//! capture & encode engine for Lume Sidecar.
//!
//! Compared to `wf-recorder` (`zwlr_screencopy_manager_v1`):
//! - **Persistent session**: creates ONE `ext_image_copy_capture_session_v1`, eliminating
//!   Hyprland's 240/sec `screencast>>` IPC spam that stalls bars/shells across all monitors.
//! - **True native compositor damage tracking**: when `HEADLESS-sidecar` has no pixel
//!   changes, Hyprland sleeps inside `frame.capture()` with **0.0% GPU and 0.0% CPU** —
//!   zero `SIGSTOP` hacks, and <1 ms wake on any cursor/window/video update.
//! - **Zero-copy GPU pipeline**: a single persistent linear GBM DMA-BUF is handed directly
//!   from Hyprland -> `vapostproc` (BT.709 limited-range NV12) -> `vah264enc`/`vahevcenc`
//!   (`constrained-baseline`, `b-frames=0`, `cqp`, `target-usage=7`) -> exact 0-ms AU out.

use std::fs::OpenOptions;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use drm_fourcc::{DrmFourcc, DrmModifier};
use gbm::{BufferObject, BufferObjectFlags, Device as GbmDevice, Format as GbmFormat, Modifier};
use gstreamer as gst;
use gstreamer::glib::translate::{FromGlibPtrFull, ToGlibPtr};
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use lume_protocol::SidecarCodec;
use rustix::event::{PollFd, PollFlags, poll};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1, ext_output_image_capture_source_manager_v1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1, ext_image_copy_capture_manager_v1,
    ext_image_copy_capture_session_v1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1,
};

use crate::dmabuf::is_keyframe_au;
use crate::pace::{Pace, QP_STEP};
use crate::encoder::{EncodedUnit, IDLE_IDR_MIN_QUIET, IdrGate, idle_idr_wait};

const GST_FD_MEMORY_FLAG_DONT_CLOSE: u32 = 1 << 2;

#[link(name = "gstallocators-1.0")]
unsafe extern "C" {
    fn gst_dmabuf_allocator_new() -> *mut gst::ffi::GstAllocator;
    fn gst_dmabuf_allocator_alloc_with_flags(
        allocator: *mut gst::ffi::GstAllocator,
        fd: libc::c_int,
        size: usize,
        flags: u32,
    ) -> *mut gst::ffi::GstMemory;
}

pub(crate) fn ensure_wayland_env() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return;
    }
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    for candidate in ["wayland-1", "wayland-0"] {
        if PathBuf::from(&rt).join(candidate).exists() {
            // SAFETY: called once on capture startup before Wayland connection.
            unsafe {
                std::env::set_var("WAYLAND_DISPLAY", candidate);
            }
            return;
        }
    }
}

/// The only encoder elements this zero-copy path drives: `vapostproc` hands them VAMemory.
pub(crate) fn dmabuf_encoder_factory(codec: SidecarCodec) -> &'static str {
    match codec {
        SidecarCodec::H264 => "vah264enc",
        SidecarCodec::Hevc => "vah265enc",
    }
}

/// Checks whether the running Wayland compositor exposes `ext_image_copy_capture_manager_v1`
/// + `zwp_linux_dmabuf_v1`, and `/dev/dri/renderD128` + GStreamer `vapostproc` + the `va`
/// encoder for exactly `codec` are present (the codec the session already agreed on).
pub fn is_available(codec: SidecarCodec) -> bool {
    if !std::path::Path::new("/dev/dri/renderD128").exists() {
        return false;
    }
    if gst::init().is_err() {
        return false;
    }
    if gst::ElementFactory::find("vapostproc").is_none()
        || gst::ElementFactory::find(dmabuf_encoder_factory(codec)).is_none()
    {
        return false;
    }
    ensure_wayland_env();
    let Ok(conn) = Connection::connect_to_env() else {
        return false;
    };
    let mut eq = conn.new_event_queue::<ProbeState>();
    let qh = eq.handle();
    let _reg = conn.display().get_registry(&qh, ());
    let mut state = ProbeState::default();
    if eq.roundtrip(&mut state).is_err() {
        return false;
    }
    state.has_copy_mgr && state.has_source_mgr && state.has_dmabuf
}

#[derive(Default)]
struct ProbeState {
    has_copy_mgr: bool,
    has_source_mgr: bool,
    has_dmabuf: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ProbeState {
    fn event(
        state: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            match interface.as_str() {
                "ext_image_copy_capture_manager_v1" => state.has_copy_mgr = true,
                "ext_output_image_capture_source_manager_v1" => state.has_source_mgr = true,
                "zwp_linux_dmabuf_v1" => state.has_dmabuf = true,
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FormatChoice {
    fourcc: u32,
    gbm_fmt: GbmFormat,
    gst_fmt: gst_video::VideoFormat,
    gst_name: &'static str,
    drm_fourcc_str: &'static str,
    modifier: u64,
}

/// Queries `vapostproc`'s `video/x-raw(memory:DMABuf)` sink pad template to discover
/// the exact `(drm_fourcc_str, modifier)` pairs supported by this machine's VA-API driver.
fn query_vapostproc_dmabuf_formats() -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let Ok(vapost) = gst::ElementFactory::make("vapostproc").build() else {
        return out;
    };
    let Some(pad) = vapost.static_pad("sink") else {
        return out;
    };
    let caps = pad.pad_template_caps();
    for idx in 0..caps.size() {
        let Some(features) = caps.features(idx) else {
            continue;
        };
        if !features.contains("memory:DMABuf") {
            continue;
        }
        let Some(s) = caps.structure(idx) else {
            continue;
        };
        if let Ok(list) = s.get::<gst::List>("drm-format") {
            for val in list.iter() {
                if let Ok(fmt_str) = val.get::<&str>() {
                    if let Some((fourcc, mod_hex)) = fmt_str.split_once(':') {
                        let clean = mod_hex.trim_start_matches("0x").trim_start_matches("0X");
                        if let Ok(m) = u64::from_str_radix(clean, 16) {
                            out.push((fourcc.to_string(), m));
                        }
                    } else {
                        out.push((fmt_str.to_string(), 0));
                    }
                }
            }
        } else if let Ok(fmt_str) = s.get::<&str>("drm-format") {
            if let Some((fourcc, mod_hex)) = fmt_str.split_once(':') {
                let clean = mod_hex.trim_start_matches("0x").trim_start_matches("0X");
                if let Ok(m) = u64::from_str_radix(clean, 16) {
                    out.push((fourcc.to_string(), m));
                }
            } else {
                out.push((fmt_str.to_string(), 0));
            }
        }
    }
    out
}

fn choose_dmabuf_format(formats: &[(u32, Vec<u64>)]) -> Option<FormatChoice> {
    let va_supported = query_vapostproc_dmabuf_formats();
    let candidates: [(DrmFourcc, GbmFormat, gst_video::VideoFormat, &'static str, &'static str); 4] = [
        (DrmFourcc::Xrgb8888, GbmFormat::Xrgb8888, gst_video::VideoFormat::Bgrx, "BGRx", "XR24"),
        (DrmFourcc::Argb8888, GbmFormat::Argb8888, gst_video::VideoFormat::Bgra, "BGRA", "AR24"),
        (DrmFourcc::Xbgr8888, GbmFormat::Xbgr8888, gst_video::VideoFormat::Rgbx, "RGBx", "XB24"),
        (DrmFourcc::Abgr8888, GbmFormat::Abgr8888, gst_video::VideoFormat::Rgba, "RGBA", "AB24"),
    ];
    let linear_mod = u64::from(DrmModifier::Linear);
    let invalid_mod = u64::from(DrmModifier::Invalid);

    // 1. Exact intersection of compositor-advertised modifiers AND vapostproc-supported modifiers.
    for (fourcc_enum, gbm_fmt, gst_fmt, gst_name, drm_fourcc_str) in candidates {
        let code = fourcc_enum as u32;
        let Some((_, comp_mods)) = formats.iter().find(|(f, _)| *f == code) else {
            continue;
        };
        for (va_fourcc, va_mod) in &va_supported {
            if va_fourcc == drm_fourcc_str
                && (comp_mods.is_empty()
                    || comp_mods.contains(va_mod)
                    || comp_mods.contains(&invalid_mod))
            {
                return Some(FormatChoice {
                    fourcc: code,
                    gbm_fmt,
                    gst_fmt,
                    gst_name,
                    drm_fourcc_str,
                    modifier: *va_mod,
                });
            }
        }
    }

    // 2. Fallback to compositor linear modifier.
    for (fourcc_enum, gbm_fmt, gst_fmt, gst_name, drm_fourcc_str) in candidates {
        let code = fourcc_enum as u32;
        if let Some((_, mods)) = formats.iter().find(|(f, _)| *f == code) {
            let modifier = if mods.is_empty() || mods.contains(&linear_mod) {
                linear_mod
            } else {
                mods[0]
            };
            return Some(FormatChoice {
                fourcc: code,
                gbm_fmt,
                gst_fmt,
                gst_name,
                drm_fourcc_str,
                modifier,
            });
        }
    }
    None
}

#[derive(Default)]
struct CaptureState {
    /// (registry global name, proxy, wl_output name)
    outputs: Vec<(u32, wl_output::WlOutput, Option<String>)>,
    dmabuf: Option<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1>,
    source_mgr: Option<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1>,
    copy_mgr: Option<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1>,

    // Session constraints
    buf_width: u32,
    buf_height: u32,
    dmabuf_formats: Vec<(u32, Vec<u64>)>,
    constraints_done: bool,
    constraints_updated: bool,
    session_stopped: bool,

    // Active frame status
    frame_ready: bool,
    frame_failed: Option<u32>,
    frame_pts_ns: Option<u64>,
    frame_damage: Vec<(i32, i32, i32, i32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for CaptureState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_output" => {
                    let out = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        name,
                    );
                    state.outputs.push((name, out, None));
                }
                "zwp_linux_dmabuf_v1" => {
                    let dm = registry.bind::<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    );
                    state.dmabuf = Some(dm);
                }
                "ext_output_image_capture_source_manager_v1" => {
                    let mgr = registry.bind::<
                        ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
                        _,
                        _,
                    >(name, 1, qh, ());
                    state.source_mgr = Some(mgr);
                }
                "ext_image_copy_capture_manager_v1" => {
                    let mgr = registry.bind::<
                        ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
                        _,
                        _,
                    >(name, 1, qh, ());
                    state.copy_mgr = Some(mgr);
                }
                _ => {}
            }
        } else if let wl_registry::Event::GlobalRemove { name } = event
            && let Some(pos) = state.outputs.iter().position(|(n, _, _)| *n == name)
        {
            // A virtual output that went away (resize recreates it): drop our proxy for it.
            let (_, out, _) = state.outputs.remove(pos);
            if out.version() >= 3 {
                out.release();
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for CaptureState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(entry) = state.outputs.iter_mut().find(|(n, _, _)| n == global)
        {
            entry.2 = Some(name);
        }
    }
}

impl CaptureState {
    /// Forgets everything tied to one capture session, keeping the bound globals.
    fn reset_session(&mut self) {
        self.buf_width = 0;
        self.buf_height = 0;
        self.dmabuf_formats.clear();
        self.constraints_done = false;
        self.constraints_updated = false;
        self.session_stopped = false;
        self.frame_ready = false;
        self.frame_failed = None;
        self.frame_pts_ns = None;
        self.frame_damage.clear();
    }
}

impl Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
        _: zwp_linux_dmabuf_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
        _: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1, ()>
    for CaptureState
{
    fn event(
        _: &mut Self,
        _: &ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        _: ext_output_image_capture_source_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_image_capture_source_v1::ExtImageCaptureSourceV1, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        _: ext_image_capture_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1, ()>
    for CaptureState
{
    fn event(
        _: &mut Self,
        _: &ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
        _: ext_image_copy_capture_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1, ()>
    for CaptureState
{
    fn event(
        state: &mut Self,
        _: &ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                if state.constraints_done && (state.buf_width != width || state.buf_height != height)
                {
                    state.constraints_updated = true;
                }
                state.buf_width = width;
                state.buf_height = height;
            }
            ext_image_copy_capture_session_v1::Event::DmabufFormat { format, modifiers } => {
                let mut mods = Vec::with_capacity(modifiers.len() / 8);
                for chunk in modifiers.chunks_exact(8) {
                    mods.push(u64::from_ne_bytes([
                        chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6],
                        chunk[7],
                    ]));
                }
                state.dmabuf_formats.push((format, mods));
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                state.constraints_done = true;
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                state.session_stopped = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Damage {
                x,
                y,
                width,
                height,
            } => {
                if width > 0 && height > 0 {
                    state.frame_damage.push((x, y, width, height));
                }
            }
            ext_image_copy_capture_frame_v1::Event::PresentationTime {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let sec = ((tv_sec_hi as u64) << 32) | (tv_sec_lo as u64);
                state.frame_pts_ns = Some(sec.saturating_mul(1_000_000_000) + tv_nsec as u64);
            }
            ext_image_copy_capture_frame_v1::Event::Ready => {
                state.frame_ready = true;
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                let code = match reason {
                    WEnum::Value(r) => r as u32,
                    WEnum::Unknown(v) => v,
                };
                state.frame_failed = Some(code);
            }
            _ => {}
        }
    }
}

struct GstDmabufEncoder {
    pipeline: gst::Pipeline,
    appsrc: gst_app::AppSrc,
    appsink: gst_app::AppSink,
    allocator: gst::Allocator,
    codec: SidecarCodec,
    width: u32,
    height: u32,
    gst_fmt: gst_video::VideoFormat,
}

impl GstDmabufEncoder {
    fn new(
        codec: SidecarCodec,
        width: u32,
        height: u32,
        bitrate_kbps: u32,
        coarse: u32,
        fmt: FormatChoice,
    ) -> Result<Self, String> {
        gst::init().map_err(|e| format!("gst::init failed: {e}"))?;

        let base_qp: u32 = if bitrate_kbps >= 14_000 {
            18
        } else if bitrate_kbps >= 10_000 {
            20
        } else if bitrate_kbps >= 6_000 {
            22
        } else {
            25
        };
        // HEVC achieves equivalent desktop text sharpness at +3 QP with ~3x smaller
        // access units, speeding up both USB transfer and Qualcomm entropy decode.
        let qp = match codec {
            SidecarCodec::Hevc => base_qp + 3,
            SidecarCodec::H264 => base_qp,
        } + coarse * QP_STEP;

        let enc_factory = dmabuf_encoder_factory(codec);
        let pipeline = gst::Pipeline::new();
        let appsrc = gst_app::AppSrc::builder()
            .name("sidecar-dmabuf-src")
            .is_live(true)
            .format(gst::Format::Time)
            .do_timestamp(false)
            .build();

        // GStreamer 1.24+ `vapostproc` requires `format=DMA_DRM,drm-format=<FOURCC[:MODIFIER]>`
        // for `video/x-raw(memory:DMABuf)` zero-copy import. Using matching transfer `5`
        // (`1:1:5:1` full-range RGB -> `2:3:5:1` TV limited-range BT.709) avoids any
        // sRGB->BT.709 gamma lift and achieves bit-exact RGB parity on Android.
        let drm_fmt_cap = if fmt.modifier == 0 {
            fmt.drm_fourcc_str.to_string()
        } else {
            format!("{}:0x{:016x}", fmt.drm_fourcc_str, fmt.modifier)
        };
        let src_caps_str = format!(
            "video/x-raw(memory:DMABuf),format=DMA_DRM,drm-format={},width={},height={},framerate=0/1,colorimetry=1:1:5:1",
            drm_fmt_cap, width, height
        );
        let src_caps = src_caps_str
            .parse::<gst::Caps>()
            .map_err(|e| format!("invalid appsrc caps '{src_caps_str}': {e}"))?;
        appsrc.set_caps(Some(&src_caps));

        let vapost = gst::ElementFactory::make("vapostproc")
            .name("sidecar-vapost")
            .build()
            .map_err(|e| format!("vapostproc unavailable: {e}"))?;

        let va_caps_elem = gst::ElementFactory::make("capsfilter")
            .name("sidecar-va-caps")
            .build()
            .map_err(|e| format!("capsfilter unavailable: {e}"))?;
        // Match Android SidecarDecoder's COLOR_RANGE_LIMITED + COLOR_STANDARD_BT709!
        // `2:3:5:1` = range:tv(2), matrix:bt709(3), transfer:bt709(5), primaries:bt709(1).
        let va_caps = format!(
            "video/x-raw(memory:VAMemory),format=NV12,width={},height={},colorimetry=2:3:5:1",
            width, height
        )
        .parse::<gst::Caps>()
        .map_err(|e| format!("invalid VA caps: {e}"))?;
        va_caps_elem.set_property("caps", &va_caps);

        let enc = gst::ElementFactory::make(enc_factory)
            .name("sidecar-vaenc")
            .build()
            .map_err(|e| format!("{enc_factory} unavailable: {e}"))?;
        if enc.has_property("rate-control", None) {
            enc.set_property_from_str("rate-control", "cqp");
        }
        if enc.has_property("qpi", None) {
            enc.set_property("qpi", qp);
        }
        if enc.has_property("qpp", None) {
            enc.set_property("qpp", qp);
        }
        if enc.has_property("b-frames", None) {
            enc.set_property("b-frames", 0u32);
        }
        if enc.has_property("ref-frames", None) {
            enc.set_property("ref-frames", 1u32);
        }
        if enc.has_property("target-usage", None) {
            // On AMD Mesa VA-API (radeonsi VCN), target-usage=2 selects the fastest
            // single-pass hardware speed preset (~6.8ms vs ~14.9ms at tu=7!).
            enc.set_property("target-usage", 2u32);
        }
        if enc.has_property("aud", None) {
            enc.set_property("aud", true);
        }
        if enc.has_property("key-int-max", None) {
            enc.set_property("key-int-max", 1024u32);
        }
        if codec == SidecarCodec::H264 && enc.has_property("cabac", None) {
            enc.set_property("cabac", false);
        }

        let out_caps_elem = gst::ElementFactory::make("capsfilter")
            .name("sidecar-out-caps")
            .build()
            .map_err(|e| format!("out capsfilter unavailable: {e}"))?;
        let out_caps_str = match codec {
            SidecarCodec::H264 => {
                "video/x-h264,profile=constrained-baseline,stream-format=byte-stream,alignment=au"
            }
            SidecarCodec::Hevc => {
                "video/x-h265,profile=main,stream-format=byte-stream,alignment=au"
            }
        };
        let out_caps = out_caps_str
            .parse::<gst::Caps>()
            .map_err(|e| format!("invalid out caps: {e}"))?;
        out_caps_elem.set_property("caps", &out_caps);

        let appsink = gst_app::AppSink::builder()
            .name("sidecar-dmabuf-sink")
            .sync(false)
            .drop(false)
            .max_buffers(4)
            .build();

        pipeline
            .add_many([
                appsrc.upcast_ref(),
                &vapost,
                &va_caps_elem,
                &enc,
                &out_caps_elem,
                appsink.upcast_ref(),
            ])
            .map_err(|e| format!("pipeline add_many failed: {e}"))?;

        gst::Element::link_many([
            appsrc.upcast_ref(),
            &vapost,
            &va_caps_elem,
            &enc,
            &out_caps_elem,
            appsink.upcast_ref(),
        ])
        .map_err(|e| format!("pipeline link_many failed: {e}"))?;

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("pipeline failed to enter Playing: {e}"))?;

        // Check for immediate async negotiation errors on the bus.
        if let Some(bus) = pipeline.bus()
            && let Some(msg) = bus.timed_pop_filtered(
                gst::ClockTime::from_mseconds(50),
                &[gst::MessageType::Error],
            )
            && let gst::MessageView::Error(err) = msg.view()
        {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(format!(
                "GStreamer VA-API init error: {} ({:?})",
                err.error(),
                err.debug()
            ));
        }

        let allocator = unsafe {
            let raw = gst_dmabuf_allocator_new();
            if raw.is_null() {
                let _ = pipeline.set_state(gst::State::Null);
                return Err("gst_dmabuf_allocator_new returned null".into());
            }
            gst::Allocator::from_glib_full(raw)
        };

        info!(
            enc_factory,
            width,
            height,
            qp,
            src_caps = %src_caps_str,
            "native zero-copy DMA-BUF GStreamer VA-API encoder ready"
        );

        Ok(Self {
            pipeline,
            appsrc,
            appsink,
            allocator,
            codec,
            width,
            height,
            gst_fmt: fmt.gst_fmt,
        })
    }

    fn force_keyframe(&self) -> bool {
        let ev = gst_video::UpstreamForceKeyUnitEvent::builder()
            .all_headers(true)
            .build();
        // Send upstream through the sink element (not `pad.send_event` on a sink pad,
        // which GStreamer rejects as wrong-direction).
        let ok = self.appsink.send_event(ev);
        debug!(ok, "sent ForceKeyUnit upstream event (DMA-BUF)");
        ok
    }

    fn encode_dmabuf(
        &self,
        fd: libc::c_int,
        offset: usize,
        stride: i32,
        size: usize,
        pts_us: u64,
    ) -> Result<EncodedUnit, String> {
        let mut buf = gst::Buffer::new();
        {
            let buf_mut = buf
                .get_mut()
                .ok_or_else(|| "failed to get mutable GstBuffer".to_string())?;
            let mem = unsafe {
                let raw = gst_dmabuf_allocator_alloc_with_flags(
                    self.allocator.to_glib_none().0,
                    fd,
                    size,
                    GST_FD_MEMORY_FLAG_DONT_CLOSE,
                );
                if raw.is_null() {
                    return Err("gst_dmabuf_allocator_alloc_with_flags returned null".into());
                }
                gst::Memory::from_glib_full(raw)
            };
            buf_mut.append_memory(mem);
            buf_mut.set_pts(gst::ClockTime::from_useconds(pts_us));
            let _ = gst_video::VideoMeta::add_full(
                buf_mut,
                gst_video::VideoFrameFlags::empty(),
                self.gst_fmt,
                self.width,
                self.height,
                &[offset],
                &[stride],
            );
        }

        self.appsrc
            .push_buffer(buf)
            .map_err(|e| format!("appsrc push_buffer failed: {e:?}"))?;

        let sample = self
            .appsink
            .try_pull_sample(gst::ClockTime::from_mseconds(250))
            .ok_or_else(|| {
                if let Some(bus) = self.pipeline.bus()
                    && let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error])
                    && let gst::MessageView::Error(err) = msg.view()
                {
                    return format!(
                        "GStreamer VA-API runtime error: {} ({:?})",
                        err.error(),
                        err.debug()
                    );
                }
                "timed out waiting for encoded AU from appsink".to_string()
            })?;

        let out_buf = sample
            .buffer()
            .ok_or_else(|| "appsink sample had no buffer".to_string())?;
        let map = out_buf
            .map_readable()
            .map_err(|_| "failed mapping encoded AU buffer".to_string())?;
        let data = map.as_slice().to_vec();
        let is_keyframe = is_keyframe_au(self.codec, &data);
        Ok(EncodedUnit {
            pts_us,
            is_keyframe,
            data,
        })
    }
}

impl Drop for GstDmabufEncoder {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

struct GbmCaptureBuffer {
    _bo: BufferObject<()>,
    fd: OwnedFd,
    wl_buf: wl_buffer::WlBuffer,
    stride: u32,
    offset: u32,
    size: usize,
}

/// A GBM buffer ready for `encode_dmabuf`, before any Wayland object is made for it.
struct GbmBo {
    bo: BufferObject<()>,
    fd: OwnedFd,
    stride: u32,
    offset: u32,
    modifier: u64,
    size: usize,
}

fn create_bo(
    gbm: &GbmDevice<std::fs::File>,
    width: u32,
    height: u32,
    fmt: FormatChoice,
) -> Result<GbmBo, String> {
    let bo = if fmt.modifier == 0 {
        gbm.create_buffer_object_with_modifiers::<()>(
            width,
            height,
            fmt.gbm_fmt,
            [Modifier::Linear].into_iter(),
        )
        .or_else(|_| {
            gbm.create_buffer_object::<()>(
                width,
                height,
                fmt.gbm_fmt,
                BufferObjectFlags::RENDERING | BufferObjectFlags::LINEAR,
            )
        })
    } else {
        let mod_val = Modifier::from(fmt.modifier);
        gbm.create_buffer_object_with_modifiers::<()>(
            width,
            height,
            fmt.gbm_fmt,
            [mod_val].into_iter(),
        )
    }
    .map_err(|e| format!("GBM buffer allocation ({width}x{height}) failed: {e}"))?;

    // The packed RGB formats here have one plane; a modifier that adds planes (AMD DCC
    // metadata, for one) cannot be described to `vapostproc` with a one-plane VideoMeta.
    let plane_count = bo.plane_count();
    if plane_count != 1 {
        return Err(format!(
            "GBM buffer with modifier 0x{:x} has {plane_count} planes; only single-plane buffers are supported",
            u64::from(bo.modifier())
        ));
    }
    let fd = bo
        .fd()
        .map_err(|e| format!("GBM buffer fd export failed: {e}"))?;
    let stride = bo.stride();
    let offset = bo.offset(0);
    let modifier = u64::from(bo.modifier());
    // A tiled BO is padded past `stride * height`: ask the kernel for the real dma-buf size.
    let size = dmabuf_size(&fd)
        .filter(|&s| s >= offset as usize + stride as usize * height as usize)
        .ok_or_else(|| format!("GBM buffer ({width}x{height}) has no usable dma-buf size"))?;
    Ok(GbmBo { bo, fd, stride, offset, modifier, size })
}

fn allocate_gbm_buffer(
    gbm: &GbmDevice<std::fs::File>,
    dmabuf: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    qh: &QueueHandle<CaptureState>,
    width: u32,
    height: u32,
    fmt: FormatChoice,
) -> Result<GbmCaptureBuffer, String> {
    let GbmBo { bo, fd, stride, offset, modifier, size } = create_bo(gbm, width, height, fmt)?;

    let params = dmabuf.create_params(qh, ());
    params.add(
        fd.as_fd(),
        0,
        offset,
        stride,
        (modifier >> 32) as u32,
        (modifier & 0xffff_ffff) as u32,
    );
    let wl_buf = params.create_immed(
        width as i32,
        height as i32,
        fmt.fourcc,
        zwp_linux_buffer_params_v1::Flags::empty(),
        qh,
        (),
    );
    // The params object is single-use; the wl_buffer lives on without it.
    params.destroy();

    debug!(
        width,
        height,
        stride,
        offset,
        modifier = format!("0x{modifier:x}"),
        size,
        "allocated persistent GBM DMA-BUF capture buffer"
    );

    Ok(GbmCaptureBuffer {
        _bo: bo,
        fd,
        wl_buf,
        stride,
        offset,
        size,
    })
}

/// What one headless run of the zero-copy encoder did (see [`headless_probe`]).
#[derive(Debug)]
pub struct ProbeReport {
    pub vapostproc_formats: Vec<(String, u64)>,
    pub format: &'static str,
    pub modifier: u64,
    pub stride: u32,
    pub offset: u32,
    pub size: usize,
    pub linear_size: usize,
    pub filled: bool,
    pub encoder: &'static str,
    pub units: u32,
    pub keyframes: u32,
    pub bytes: usize,
}

/// Runs this module's own GBM + `vapostproc` + `va*enc` code with no compositor: the buffers
/// get the format and modifier a compositor offering what `vapostproc` takes would agree on,
/// are filled with a picture, and are encoded `frames` times. Every encoded unit goes to `out`.
/// For proving the zero-copy path on real hardware without a screen.
pub fn headless_probe(
    codec: SidecarCodec,
    width: u32,
    height: u32,
    frames: u32,
    out: &mut dyn std::io::Write,
) -> Result<ProbeReport, String> {
    gst::init().map_err(|e| format!("gst::init failed: {e}"))?;
    let va = query_vapostproc_dmabuf_formats();
    let mut offered: Vec<(u32, Vec<u64>)> = Vec::new();
    for (fourcc, code) in [
        ("XR24", DrmFourcc::Xrgb8888),
        ("AR24", DrmFourcc::Argb8888),
        ("XB24", DrmFourcc::Xbgr8888),
        ("AB24", DrmFourcc::Abgr8888),
    ] {
        let mods: Vec<u64> = va.iter().filter(|(f, _)| f == fourcc).map(|(_, m)| *m).collect();
        if !mods.is_empty() {
            offered.push((code as u32, mods));
        }
    }
    let fmt = choose_dmabuf_format(&offered)
        .ok_or_else(|| format!("no DMA-BUF format vapostproc takes: {va:?}"))?;
    let render = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/dri/renderD128")
        .map_err(|e| format!("failed to open /dev/dri/renderD128: {e}"))?;
    let gbm = GbmDevice::new(render).map_err(|e| format!("gbm::Device::new failed: {e}"))?;
    let mut bufs = [
        create_bo(&gbm, width, height, fmt)?,
        create_bo(&gbm, width, height, fmt)?,
    ];
    let mut filled = true;
    for (i, b) in bufs.iter_mut().enumerate() {
        filled &= fill_test_picture(&mut b.bo, width, height, i as u32).is_ok();
    }
    let encoder = GstDmabufEncoder::new(codec, width, height, 12_000, 0, fmt)?;
    let mut report = ProbeReport {
        vapostproc_formats: va,
        format: fmt.drm_fourcc_str,
        modifier: bufs[0].modifier,
        stride: bufs[0].stride,
        offset: bufs[0].offset,
        size: bufs[0].size,
        linear_size: bufs[0].stride as usize * height as usize,
        filled,
        encoder: dmabuf_encoder_factory(codec),
        units: 0,
        keyframes: 0,
        bytes: 0,
    };
    for n in 0..frames {
        let b = &bufs[(n % 2) as usize];
        let unit = encoder.encode_dmabuf(
            b.fd.as_raw_fd(),
            b.offset as usize,
            b.stride as i32,
            b.size,
            u64::from(n) * 16_667,
        )?;
        report.units += 1;
        report.keyframes += u32::from(unit.is_keyframe);
        report.bytes += unit.data.len();
        out.write_all(&unit.data)
            .map_err(|e| format!("writing the encoded unit failed: {e}"))?;
    }
    drop(encoder);
    drop(bufs);
    Ok(report)
}

/// Colour bars that move with `phase`, written through a GBM mapping (which detiles).
fn fill_test_picture(bo: &mut BufferObject<()>, width: u32, height: u32, phase: u32) -> Result<(), String> {
    const BARS: [u32; 8] = [
        0xffff_ffff, 0xffff_ff00, 0xff00_ffff, 0xff00_ff00, 0xffff_00ff, 0xffff_0000, 0xff00_00ff, 0xff00_0000,
    ];
    bo.map_mut(0, 0, width, height, |m| {
        let stride = m.stride() as usize;
        let buf = m.buffer_mut();
        for y in 0..height as usize {
            for x in 0..width as usize {
                let bar = ((x * 8 / width as usize) + phase as usize) % 8;
                let px = if y < height as usize / 8 { 0xff80_8080 } else { BARS[bar] };
                let at = y * stride + x * 4;
                if let Some(dst) = buf.get_mut(at..at + 4) {
                    dst.copy_from_slice(&px.to_le_bytes());
                }
            }
        }
    })
    .map_err(|e| format!("GBM map failed: {e}"))
}

/// Size of a dma-buf as the kernel sees it (`lseek(fd, 0, SEEK_END)`), padding included.
fn dmabuf_size(fd: &OwnedFd) -> Option<usize> {
    // SAFETY: plain syscall on a descriptor we own; seeking a dma-buf does not move any data.
    let end = unsafe { libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_END) };
    unsafe {
        libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_SET);
    }
    (end > 0).then_some(end as usize)
}

/// Clamps a compositor damage rectangle strictly inside `[0..max_w, 0..max_h]`
/// so `ext_image_copy_capture_frame_v1::damage_buffer` never triggers `invalid_buffer_damage`.
fn clamp_damage_rect(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    max_w: u32,
    max_h: u32,
) -> Option<(i32, i32, i32, i32)> {
    let mw = max_w as i32;
    let mh = max_h as i32;
    let x0 = x.clamp(0, mw);
    let y0 = y.clamp(0, mh);
    let x1 = x.saturating_add(w).clamp(0, mw);
    let y1 = y.saturating_add(h).clamp(0, mh);
    let cw = x1 - x0;
    let ch = y1 - y0;
    if cw > 0 && ch > 0 {
        Some((x0, y0, cw, ch))
    } else {
        None
    }
}

/// At most this many rectangles go back to the compositor as the damage of a buffer.
const MAX_BUFFER_DAMAGE_RECTS: usize = 4;

/// What is stale in the buffer the next frame is copied into: the damage the compositor gave the
/// frame before (the other buffer of two holds the one before that), clamped to the buffer.
///
/// The compositor answers with what changed on the output *and* what the client said was stale,
/// so echoing its rectangles one by one made the list grow by every frame for the whole session:
/// the trail of everything the pointer ever touched, one copy per rectangle and frame. After a
/// minute a frame cost the GPU ~190 ms instead of ~3 (F62, measured on the gr08). More than a few
/// rectangles become the one that covers them all: still everything that may be stale, never a
/// growing list. `None` means the whole buffer.
fn next_buffer_damage(
    reported: &[(i32, i32, i32, i32)],
    width: u32,
    height: u32,
) -> Option<Vec<(i32, i32, i32, i32)>> {
    let rects: Vec<_> = reported
        .iter()
        .filter_map(|&(x, y, w, h)| clamp_damage_rect(x, y, w, h, width, height))
        .collect();
    // Nothing, or the whole buffer, either way: the whole buffer (`None`).
    if rects.is_empty() || rects.iter().any(|&(x, y, w, h)| x == 0 && y == 0 && w == width as i32 && h == height as i32) {
        return None;
    }
    if rects.len() <= MAX_BUFFER_DAMAGE_RECTS {
        return Some(rects);
    }
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for (x, y, w, h) in rects {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x + w);
        y1 = y1.max(y + h);
    }
    if x0 == 0 && y0 == 0 && x1 == width as i32 && y1 == height as i32 {
        return None;
    }
    Some(vec![(x0, y0, x1 - x0, y1 - y0)])
}

/// The share of a `width` x `height` buffer that `rects` cover, in percent (overlaps counted
/// twice, capped at 100). Tells a frame where only the pointer moved from one drawn anew whole.
fn damage_percent(rects: &[(i32, i32, i32, i32)], width: u32, height: u32) -> f32 {
    let full = width as f64 * height as f64;
    if full <= 0.0 {
        return 0.0;
    }
    let area: f64 = rects
        .iter()
        .filter_map(|&(x, y, w, h)| clamp_damage_rect(x, y, w, h, width, height))
        .map(|(_, _, w, h)| w as f64 * h as f64)
        .sum();
    (100.0 * area / full).min(100.0) as f32
}

/// `CLOCK_MONOTONIC` in nanoseconds: the clock of the compositor's `presentation_time`.
fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    (ts.tv_sec as u64).saturating_mul(1_000_000_000) + ts.tv_nsec as u64
}

/// What the compositor delivered in the last second: how much of each frame changed and how long
/// from drawing it (`presentation_time`) to `ready` (its GPU work and the copy included).
#[derive(Default)]
struct DeliveryStats {
    frames: u32,
    damage_pct_sum: f32,
    full_frames: u32,
    comp_lat_sum_ms: f32,
    comp_lat_max_ms: f32,
    comp_lat_n: u32,
    gap_max_ms: f32,
    rects_max: usize,
}

impl DeliveryStats {
    fn frame(&mut self, rects: usize, damage_pct: f32, comp_lat_ms: Option<f32>, gap_ms: Option<f32>) {
        self.frames += 1;
        self.rects_max = self.rects_max.max(rects);
        self.damage_pct_sum += damage_pct;
        if damage_pct >= 99.0 {
            self.full_frames += 1;
        }
        if let Some(lat) = comp_lat_ms {
            self.comp_lat_sum_ms += lat;
            self.comp_lat_max_ms = self.comp_lat_max_ms.max(lat);
            self.comp_lat_n += 1;
        }
        if let Some(gap) = gap_ms {
            self.gap_max_ms = self.gap_max_ms.max(gap);
        }
    }
}

/// Runs the native `ext_image_copy_capture_v1` -> GBM DMA-BUF -> GStreamer VA-API loop
/// on a dedicated OS thread (because Wayland queues & GBM BOs are thread-local).
pub fn run_ext_capture_blocking(
    output_name: String,
    codec: SidecarCodec,
    bitrate_kbps: u32,
    au_tx: mpsc::Sender<EncodedUnit>,
    idr_gate: Arc<IdrGate>,
    stop: Arc<AtomicBool>,
    pace: Option<Arc<Pace>>,
) -> Result<(), String> {
    ensure_wayland_env();
    let conn = Connection::connect_to_env()
        .map_err(|e| format!("Wayland connect failed: {e}"))?;

    let render_file = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/dri/renderD128")
        .map_err(|e| format!("failed to open /dev/dri/renderD128: {e}"))?;
    let gbm = GbmDevice::new(render_file)
        .map_err(|e| format!("gbm::Device::new failed: {e}"))?;

    let started = Instant::now();
    // A virtual output made for this session may reach this connection a moment after it exists.
    let mut missing_output = 0u32;

    // One queue, one registry and one bind per global for the whole session: a resize only
    // rebuilds the capture session and its buffers, so nothing piles up on the connection.
    let mut eq = conn.new_event_queue::<CaptureState>();
    let qh = eq.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = CaptureState::default();
    eq.roundtrip(&mut state)
        .map_err(|e| format!("Wayland initial roundtrip failed: {e}"))?;

    let dmabuf = state
        .dmabuf
        .clone()
        .ok_or_else(|| "compositor missing zwp_linux_dmabuf_v1".to_string())?;
    let source_mgr = state
        .source_mgr
        .clone()
        .ok_or_else(|| "compositor missing ext_output_image_capture_source_manager_v1".to_string())?;
    let copy_mgr = state
        .copy_mgr
        .clone()
        .ok_or_else(|| "compositor missing ext_image_copy_capture_manager_v1".to_string())?;

    // Outer loop cleanly rebuilds the session on output resize / constraint updates.
    while !stop.load(Ordering::Relaxed) {
        state.reset_session();
        // Picks up outputs that appeared or went away (and their names) since the last session.
        eq.roundtrip(&mut state)
            .map_err(|e| format!("Wayland output roundtrip failed: {e}"))?;

        let Some(target_output) = state
            .outputs
            .iter()
            .find(|(_, _, name)| name.as_deref() == Some(output_name.as_str()))
            .map(|(_, o, _)| o.clone())
        else {
            missing_output += 1;
            if missing_output > 20 {
                return Err(format!("Wayland output '{output_name}' not found"));
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };

        let source = source_mgr.create_source(&target_output, &qh, ());
        let session = copy_mgr.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::PaintCursors,
            &qh,
            (),
        );

        let deadline = Instant::now() + Duration::from_secs(2);
        while !state.constraints_done && !state.session_stopped && Instant::now() < deadline {
            eq.roundtrip(&mut state)
                .map_err(|e| format!("session constraints roundtrip failed: {e}"))?;
        }
        if state.session_stopped || !state.constraints_done || state.buf_width == 0 {
            source.destroy();
            session.destroy();
            return Err("ext_image_copy_capture session did not provide buffer constraints".into());
        }

        let fmt = choose_dmabuf_format(&state.dmabuf_formats)
            .ok_or_else(|| format!("no supported DMA-BUF format in {:?}", state.dmabuf_formats))?;

        let cap_bufs = [
            allocate_gbm_buffer(&gbm, &dmabuf, &qh, state.buf_width, state.buf_height, fmt)?,
            allocate_gbm_buffer(&gbm, &dmabuf, &qh, state.buf_width, state.buf_height, fmt)?,
        ];
        let (width, height) = (state.buf_width, state.buf_height);
        let encoder_for = |coarse| GstDmabufEncoder::new(codec, width, height, bitrate_kbps, coarse, fmt);
        let mut coarse = pace.as_ref().map_or(0, |p| p.coarse());
        let mut encoder = encoder_for(coarse)?;

        info!(
            %output_name,
            width = state.buf_width,
            height = state.buf_height,
            format = fmt.gst_name,
            modifier = format!("0x{:x}", fmt.modifier),
            "started native double-buffered damage-driven ext_image_copy_capture DMA-BUF pipeline"
        );

        let full_rect = (0i32, 0i32, state.buf_width as i32, state.buf_height as i32);
        let mut slot_initialized = [false, false];
        let mut armed: usize = 0;
        let mut last_pts_us: u64 = 0;
        let mut last_frame_ready_at: Option<Instant> = None;
        let mut enc_sum_ms: f32 = 0.0;
        let mut enc_max_ms: f32 = 0.0;
        let mut enc_frames: u32 = 0;
        let mut enc_win = Instant::now();
        let mut delivery = DeliveryStats::default();

        // Arm frame 0 on slot 0.
        state.frame_ready = false;
        state.frame_failed = None;
        state.frame_pts_ns = None;
        state.frame_damage.clear();
        let mut active_frame = session.create_frame(&qh, ());
        active_frame.attach_buffer(&cap_bufs[armed].wl_buf);
        active_frame.damage_buffer(full_rect.0, full_rect.1, full_rect.2, full_rect.3);
        active_frame.capture();
        if let Err(e) = conn.flush() {
            active_frame.destroy();
            for b in &cap_bufs {
                b.wl_buf.destroy();
            }
            session.destroy();
            source.destroy();
            return Err(format!("initial Wayland flush failed: {e}"));
        }

        while !stop.load(Ordering::Relaxed)
            && !state.session_stopped
            && !state.constraints_updated
        {
            // Block in kernel poll() until compositor signals damage + ready (0.0% CPU/GPU idle!).
            let mut idle_enc_err: Option<String> = None;
            while !stop.load(Ordering::Relaxed)
                && !state.frame_ready
                && state.frame_failed.is_none()
                && !state.session_stopped
                && !state.constraints_updated
            {
                if let Err(e) = eq.dispatch_pending(&mut state) {
                    warn!(error = %e, "Wayland dispatch_pending failed");
                    state.session_stopped = true;
                    break;
                }
                if state.frame_ready || state.frame_failed.is_some() || state.session_stopped {
                    break;
                }
                let last_slot = 1 - armed;
                let poll_now = Instant::now();
                let poll_wait = if slot_initialized[last_slot]
                    && let Some(last_at) = last_frame_ready_at
                    && let Some(rem) = idle_idr_wait(
                        last_at,
                        idr_gate.time_until_ready(poll_now),
                        poll_now,
                        IDLE_IDR_MIN_QUIET,
                    )
                {
                    rem.min(Duration::from_millis(50))
                } else {
                    Duration::from_millis(50)
                };
                if let Some(guard) = eq.prepare_read() {
                    let fd = guard.connection_fd();
                    let mut pfd = [PollFd::new(&fd, PollFlags::IN)];
                    let _ = poll(
                        &mut pfd,
                        Some(&rustix::event::Timespec {
                            tv_sec: 0,
                            tv_nsec: poll_wait.as_nanos() as _,
                        }),
                    );
                    match guard.read() {
                        Ok(_) => {}
                        Err(wayland_client::backend::WaylandError::Io(io_err))
                            if io_err.kind() == std::io::ErrorKind::WouldBlock
                                || io_err.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) => {
                            warn!(error = %e, "Wayland read error");
                            state.session_stopped = true;
                            break;
                        }
                    }
                    let _ = eq.dispatch_pending(&mut state);
                }

                // While genuinely idle (>= IDLE_IDR_MIN_QUIET since the last real frame),
                // re-encode the last captured DMA-BUF as an IDR keyframe if requested.
                let now = Instant::now();
                if !stop.load(Ordering::Relaxed)
                    && !state.frame_ready
                    && state.frame_failed.is_none()
                    && !state.session_stopped
                    && !state.constraints_updated
                    && slot_initialized[last_slot]
                    && last_frame_ready_at.is_some_and(|t| {
                        idle_idr_wait(t, idr_gate.time_until_ready(now), now, IDLE_IDR_MIN_QUIET)
                            == Some(Duration::ZERO)
                    })
                    && idr_gate.take_if_ready(now)
                {
                    let wanted = pace.as_ref().map_or(0, |p| p.coarse());
                    if wanted != coarse {
                        match encoder_for(wanted) {
                            Ok(new) => (encoder, coarse) = (new, wanted),
                            Err(e) => {
                                idle_enc_err = Some(e);
                                break;
                            }
                        }
                    }
                    let ok = encoder.force_keyframe();
                    info!(
                        ok,
                        idr_requests = idr_gate.request_count(),
                        idr_forced = idr_gate.forced_count(),
                        path = "ext_dmabuf",
                        idle = true,
                        "forced IDR keyframe from last frame while idle"
                    );
                    let pts_us = (started.elapsed().as_micros() as u64)
                        .max(last_pts_us.saturating_add(1));
                    let buf = &cap_bufs[last_slot];
                    match encoder.encode_dmabuf(
                        buf.fd.as_raw_fd(),
                        buf.offset as usize,
                        buf.stride as i32,
                        buf.size,
                        pts_us,
                    ) {
                        Ok(unit) => {
                            last_pts_us = pts_us;
                            if let Some(pace) = &pace {
                                pace.sending(unit.data.len());
                            }
                            if au_tx.blocking_send(unit).is_err() {
                                stop.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, "idle DMA-BUF GStreamer IDR encode failed");
                            idle_enc_err = Some(e);
                            break;
                        }
                    }
                }
            }

            active_frame.destroy();

            if let Some(e) = idle_enc_err {
                for b in &cap_bufs {
                    b.wl_buf.destroy();
                }
                session.destroy();
                source.destroy();
                return Err(e);
            }

            if stop.load(Ordering::Relaxed) || state.session_stopped || state.constraints_updated {
                break;
            }
            if let Some(reason) = state.frame_failed {
                debug!(reason, "ext_image_copy_capture frame failed; reconfiguring");
                if reason == 1 {
                    break;
                }
                slot_initialized = [false, false];
                std::thread::sleep(Duration::from_millis(16));
                state.frame_ready = false;
                state.frame_failed = None;
                state.frame_damage.clear();
                active_frame = session.create_frame(&qh, ());
                active_frame.attach_buffer(&cap_bufs[armed].wl_buf);
                active_frame.damage_buffer(full_rect.0, full_rect.1, full_rect.2, full_rect.3);
                active_frame.capture();
                let _ = conn.flush();
                continue;
            }
            if !state.frame_ready {
                break;
            }

            let ready_slot = armed;
            slot_initialized[ready_slot] = true;
            let ready_at = Instant::now();
            let gap_ms = last_frame_ready_at.map(|t| (ready_at - t).as_secs_f32() * 1000.0);
            last_frame_ready_at = Some(ready_at);
            let damage_rects = std::mem::take(&mut state.frame_damage);
            let comp_lat_ms = state
                .frame_pts_ns
                .map(|pts| monotonic_ns().saturating_sub(pts) as f32 / 1e6);
            delivery.frame(
                damage_rects.len(),
                damage_percent(&damage_rects, state.buf_width, state.buf_height),
                comp_lat_ms,
                gap_ms,
            );

            // IMMEDIATELY arm the NEXT capture on the opposite buffer BEFORE encoding
            // `ready_slot` (~0.05 ms) so Hyprland never misses a 60 Hz VSync! With a pace, only
            // once the next frame may go: it then has the screen as it is at that moment.
            let next_slot = 1 - ready_slot;
            armed = next_slot;
            state.frame_ready = false;
            state.frame_failed = None;
            state.frame_pts_ns = None;
            let stale = if slot_initialized[next_slot] {
                next_buffer_damage(&damage_rects, state.buf_width, state.buf_height)
            } else {
                None
            };
            let stale = stale.unwrap_or_else(|| vec![full_rect]);
            let arm = || {
                let frame = session.create_frame(&qh, ());
                frame.attach_buffer(&cap_bufs[next_slot].wl_buf);
                for &(x, y, w, h) in &stale {
                    frame.damage_buffer(x, y, w, h);
                }
                frame.capture();
                let sent = conn.flush();
                (frame, sent)
            };
            if pace.is_none() {
                let sent;
                (active_frame, sent) = arm();
                if let Err(e) = sent {
                    warn!(error = %e, "Wayland flush failed while arming next frame");
                    active_frame.destroy();
                    break;
                }
            }

            let wanted = pace.as_ref().map_or(0, |p| p.coarse());
            if wanted != coarse {
                match encoder_for(wanted) {
                    Ok(new) => (encoder, coarse) = (new, wanted),
                    // The one there is goes on.
                    Err(e) => warn!(error = %e, wanted, "no encoder for the way's rate"),
                }
            }

            if idr_gate.take_if_ready(Instant::now()) {
                let ok = encoder.force_keyframe();
                info!(
                    ok,
                    idr_requests = idr_gate.request_count(),
                    idr_forced = idr_gate.forced_count(),
                    path = "ext_dmabuf",
                    idle = false,
                    "forced IDR keyframe"
                );
            }

            let pts_us = (started.elapsed().as_micros() as u64)
                .max(last_pts_us.saturating_add(1));
            let t_enc = Instant::now();
            let buf = &cap_bufs[ready_slot];
            match encoder.encode_dmabuf(
                buf.fd.as_raw_fd(),
                buf.offset as usize,
                buf.stride as i32,
                buf.size,
                pts_us,
            ) {
                Ok(unit) => {
                    last_pts_us = pts_us;
                    let enc_ms = t_enc.elapsed().as_secs_f32() * 1000.0;
                    enc_sum_ms += enc_ms;
                    if enc_ms > enc_max_ms {
                        enc_max_ms = enc_ms;
                    }
                    enc_frames += 1;
                    if enc_win.elapsed() >= Duration::from_secs(1) {
                        let d = std::mem::take(&mut delivery);
                        info!(
                            enc_avg_ms = format!("{:.2}", enc_sum_ms / enc_frames as f32),
                            enc_max_ms = format!("{:.2}", enc_max_ms),
                            frames = enc_frames,
                            damage_avg_pct = format!("{:.1}", d.damage_pct_sum / d.frames.max(1) as f32),
                            full_frames = d.full_frames,
                            damage_rects_max = d.rects_max,
                            comp_lat_avg_ms = format!("{:.1}", d.comp_lat_sum_ms / d.comp_lat_n.max(1) as f32),
                            comp_lat_max_ms = format!("{:.1}", d.comp_lat_max_ms),
                            ready_gap_max_ms = format!("{:.1}", d.gap_max_ms),
                            "host VA-API encode latency"
                        );
                        enc_sum_ms = 0.0;
                        enc_max_ms = 0.0;
                        enc_frames = 0;
                        enc_win = Instant::now();
                    }
                    if let Some(pace) = &pace {
                        // Counted here and not when it is written: the next one may be taken
                        // before that.
                        pace.sending(unit.data.len());
                    }
                    if au_tx.blocking_send(unit).is_err() {
                        stop.store(true, Ordering::Relaxed);
                        active_frame.destroy();
                        break;
                    }
                    if let Some(pace) = &pace {
                        if !pace.wait(&stop) {
                            break;
                        }
                        let sent;
                        (active_frame, sent) = arm();
                        if let Err(e) = sent {
                            warn!(error = %e, "Wayland flush failed while arming next frame");
                            break;
                        }
                    }
                }
                Err(e) => {
                    warn!(error = %e, "DMA-BUF GStreamer encode failed");
                    active_frame.destroy();
                    for b in &cap_bufs {
                        b.wl_buf.destroy();
                    }
                    session.destroy();
                    source.destroy();
                    return Err(e);
                }
            }
        }

        // The inner loop can leave with a frame still armed (stop, stopped session or new
        // constraints after the next capture was queued). Destroying an already destroyed
        // proxy is a no-op in wayland-client, so this covers every way out.
        active_frame.destroy();
        for b in &cap_bufs {
            b.wl_buf.destroy();
        }
        session.destroy();
        source.destroy();
        let _ = conn.flush();
        drop(encoder);
        drop(cap_bufs);

        if !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(60));
        }
    }

    for (_, out, _) in state.outputs.drain(..) {
        if out.version() >= 3 {
            out.release();
        }
    }
    if dmabuf.version() >= 3 {
        dmabuf.destroy();
    }
    source_mgr.destroy();
    copy_mgr.destroy();
    let _ = conn.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_zero_copy_encoder_is_the_first_gpu_choice_for_each_codec() {
        for codec in [SidecarCodec::Hevc, SidecarCodec::H264] {
            assert_eq!(
                crate::encoder::hardware_candidates(codec)[0],
                dmabuf_encoder_factory(codec)
            );
        }
    }

    #[test]
    fn damage_percent_tells_a_pointer_frame_from_a_whole_one() {
        // The pointer: two 48x48 squares (where it was, where it is) on 1920x1200.
        let pointer = damage_percent(&[(100, 100, 48, 48), (140, 100, 48, 48)], 1920, 1200);
        assert!(pointer > 0.0 && pointer < 0.5, "{pointer}");
        assert_eq!(damage_percent(&[(0, 0, 1920, 1200)], 1920, 1200), 100.0);
        // Overlaps never pass 100, and what is outside doesn't count.
        assert_eq!(damage_percent(&[(0, 0, 1920, 1200), (0, 0, 10, 10)], 1920, 1200), 100.0);
        assert_eq!(damage_percent(&[(5000, 0, 10, 10)], 1920, 1200), 0.0);
        let mut d = DeliveryStats::default();
        d.frame(1, 100.0, Some(4.0), None);
        d.frame(3, 0.2, Some(80.0), Some(150.0));
        assert_eq!((d.frames, d.full_frames, d.comp_lat_max_ms, d.gap_max_ms), (2, 1, 80.0, 150.0));
        assert_eq!(d.rects_max, 3);
    }

    /// The compositor answers with its damage and the client's: echoing it as it came made the
    /// list grow by every frame (F62). Fed back like the capture loop does, it stays bounded.
    #[test]
    fn the_damage_sent_back_does_not_grow_with_every_frame() {
        let (w, h) = (1920u32, 1200u32);
        let mut sent: Vec<(i32, i32, i32, i32)> = Vec::new();
        for frame in 0..2000i32 {
            // The pointer moves: where it was and where it is.
            let x = (frame * 7) % 1800;
            let mut reported = vec![(x, 300, 48, 48), (x + 7, 300, 48, 48)];
            // The compositor adds what the client said was stale (`captured_frames`).
            reported.extend(sent.iter().copied());
            sent = next_buffer_damage(&reported, w, h).unwrap_or_else(|| vec![(0, 0, w as i32, h as i32)]);
            assert!(sent.len() <= MAX_BUFFER_DAMAGE_RECTS, "frame {frame}: {} rects", sent.len());
        }
        // Still everything that may be stale: covers the last pointer rectangle.
        let x = (1999 * 7) % 1800;
        assert!(sent.iter().any(|&(sx, sy, sw, sh)| sx <= x && sy <= 300 && sx + sw >= x + 55 && sy + sh >= 348));
        // Few small rectangles go back as they are, nothing means the whole buffer.
        assert_eq!(next_buffer_damage(&[(10, 10, 5, 5)], w, h), Some(vec![(10, 10, 5, 5)]));
        assert_eq!(next_buffer_damage(&[], w, h), None);
        assert_eq!(next_buffer_damage(&[(-5, -5, 3000, 3000)], w, h), None);
        assert_eq!(next_buffer_damage(&[(10, 10, 5, 5), (0, 0, 1920, 1200)], w, h), None);
    }

    #[test]
    fn more_than_four_go_back_as_the_box_around_all_of_them() {
        let (w, h) = (1920u32, 1200u32);
        // Far apart, in opposite corners and the middle: one box that covers every one.
        let scattered = [(5, 6, 10, 10), (1800, 20, 30, 30), (900, 600, 8, 8), (40, 1100, 20, 20), (1700, 1000, 50, 40)];
        let sent = next_buffer_damage(&scattered, w, h).unwrap();
        assert_eq!(sent, vec![(5, 6, 1825, 1114)]);
        for &(x, y, rw, rh) in &scattered {
            let (bx, by, bw, bh) = sent[0];
            assert!(bx <= x && by <= y && bx + bw >= x + rw && by + bh >= y + rh, "({x},{y}) left out");
        }
        // Spread corner to corner, the box is the whole buffer: nothing to send (`None`).
        let corners = [(0, 0, 4, 4), (1916, 0, 4, 4), (0, 1196, 4, 4), (1916, 1196, 4, 4), (900, 600, 4, 4)];
        assert_eq!(next_buffer_damage(&corners, w, h), None);
    }

    #[test]
    fn clamps_overhanging_and_negative_damage_rects() {
        assert_eq!(
            clamp_damage_rect(-20, -10, 100, 50, 1920, 1200),
            Some((0, 0, 80, 40))
        );
        assert_eq!(
            clamp_damage_rect(1900, 1180, 100, 100, 1920, 1200),
            Some((1900, 1180, 20, 20))
        );
        assert_eq!(clamp_damage_rect(2000, 10, 50, 50, 1920, 1200), None);
        assert_eq!(clamp_damage_rect(10, 10, 0, 50, 1920, 1200), None);
    }
}
