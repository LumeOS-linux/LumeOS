// SPDX-License-Identifier: GPL-3.0-or-later
//! One-shot Hyprland window capture over `hyprland-toplevel-export-v1`.
//!
//! # Cost and why captures are never `live`
//!
//! Every capture is strictly **one-shot**: there is no continuous stream mode.
//! On Hyprland, a continuous (`live`) screencopy subscription forces the
//! compositor to repaint the window's entire monitor on every refresh cycle,
//! stalling pointer movement and burning GPU time even on an idle desktop. Even
//! a single one-shot frame triggers one full-monitor repaint and typically
//! takes 20–50 ms to land (and up to ~33 MB of transient SHM backing for a 4K
//! window), so frontends should gate requests behind hover dwell and never
//! poll in a tight loop.
//!
//! Captures run serially on a dedicated thread with its own Wayland connection
//! (`WAYLAND_DISPLAY`). While idle, the thread blocks on its request channel
//! with zero CPU use, zero Wayland traffic, and no retained SHM buffers: each
//! capture allocates a sealed anonymous `memfd`, converts and downscales the
//! pixels on the CPU, and immediately destroys the frame, buffer, and pool
//! before flushing the socket.
//!
//! # Pixel format
//!
//! Returned [`Frame`]s are tightly packed **RGBA8** with **straight
//! (unpremultiplied) alpha**, `stride = width * 4`, in top-to-bottom row order
//! (honoring the protocol's `y_invert` flag). Wayland `wl_shm` buffers with an
//! alpha channel carry premultiplied pixels; downscaling averages them in
//! premultiplied space before unpremultiplying to avoid dark fringes around
//! translucent edges. Opaque formats (`XRGB8888`, `XBGR8888`, etc.) output
//! `alpha = 255`.

use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, mpsc as std_mpsc};
use std::thread;
use std::time::{Duration, Instant};

use memmap2::MmapOptions;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
use tokio::sync::{mpsc, oneshot};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
};
use wayland_protocols_hyprland::toplevel_export::v1::client::hyprland_toplevel_export_frame_v1::{
    self, HyprlandToplevelExportFrameV1,
};
use wayland_protocols_hyprland::toplevel_export::v1::client::hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1;

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(1);
const INIT_TIMEOUT: Duration = Duration::from_secs(2);

/// A captured window frame, converted and CPU-downscaled.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// RGBA8, straight alpha, stride = width*4.
    pub rgba: Arc<Vec<u8>>,
}

/// A handle to the capture thread; cheap to clone.
///
/// Requests are processed serially on the worker thread; when all clones are
/// dropped, the thread destroys its Wayland manager and exits.
#[derive(Clone)]
pub struct Capturer {
    tx: mpsc::UnboundedSender<CaptureRequest>,
}

impl std::fmt::Debug for Capturer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Capturer(..)")
    }
}

struct CaptureRequest {
    handle: u32,
    max: u32,
    deadline: Instant,
    reply: oneshot::Sender<Option<Frame>>,
}

impl Capturer {
    /// Connects to the compositor on its own wayland connection (`WAYLAND_DISPLAY`),
    /// in a dedicated thread.
    ///
    /// Returns `None` when the compositor cannot be reached or lacks
    /// `hyprland_toplevel_export_manager_v1` or `wl_shm`.
    pub fn new() -> Option<Capturer> {
        let (req_tx, req_rx) = mpsc::unbounded_channel();
        let (init_tx, init_rx) = std_mpsc::sync_channel::<bool>(1);

        let spawned = thread::Builder::new()
            .name("lume-capture".into())
            .spawn(move || worker_main(init_tx, req_rx));

        if let Err(err) = spawned {
            log::warn!("capture thread spawn failed: {err}");
            return None;
        }

        match init_rx.recv() {
            Ok(true) => Some(Capturer { tx: req_tx }),
            _ => None,
        }
    }

    /// Captures one frame of the window at `address` (hyprctl's `"0x55d1..."`
    /// form; the protocol takes the low 32 bits as `handle` in
    /// `capture_toplevel`).
    ///
    /// The image is downscaled on the CPU with an area-weighted box filter so
    /// neither side exceeds `max` pixels while preserving aspect ratio (smaller
    /// windows are not upscaled). Returns `None` on invalid input, failure
    /// (window gone or protocol `failed`), or if the capture does not finish
    /// within ~1 s.
    ///
    /// Because each capture triggers a repaint of the window's monitor on
    /// Hyprland, callers should only invoke this on demand (never in a `live`
    /// loop).
    pub async fn grab(&self, address: &str, max: u32) -> Option<Frame> {
        if max == 0 {
            return None;
        }
        let handle = parse_handle(address)?;
        let (reply_tx, reply_rx) = oneshot::channel();
        let req = CaptureRequest {
            handle,
            max,
            deadline: Instant::now() + CAPTURE_TIMEOUT,
            reply: reply_tx,
        };
        if self.tx.send(req).is_err() {
            return None;
        }
        reply_rx.await.ok().flatten()
    }
}

/// Parses Hyprland's hex window address (`"0x55d1..."` or bare hex) and takes
/// its low 32 bits as expected by `hyprland_toplevel_export_manager_v1`.
fn parse_handle(address: &str) -> Option<u32> {
    let trimmed = address.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if hex.is_empty() {
        return None;
    }
    let addr = u64::from_str_radix(hex, 16).ok()?;
    if addr == 0 {
        return None;
    }
    Some(addr as u32)
}

/// Connects directly to `WAYLAND_DISPLAY` so this thread owns an independent
/// connection without touching `WAYLAND_SOCKET`.
fn connect_wayland() -> Option<Connection> {
    let display = std::env::var_os("WAYLAND_DISPLAY")?;
    let display_path = PathBuf::from(display);
    let socket_path = if display_path.is_absolute() {
        display_path
    } else {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
        let mut path = PathBuf::from(runtime);
        if !path.is_absolute() {
            return None;
        }
        path.push(display_path);
        path
    };
    let stream = UnixStream::connect(socket_path).ok()?;
    Connection::from_socket(stream).ok()
}

fn worker_main(init_tx: std_mpsc::SyncSender<bool>, mut req_rx: mpsc::UnboundedReceiver<CaptureRequest>) {
    let Some(conn) = connect_wayland() else {
        let _ = init_tx.send(false);
        return;
    };

    let mut queue: EventQueue<WaylandState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = WaylandState::default();

    let display = conn.display();
    let _registry = display.get_registry(&qh, ());

    if !roundtrip_timeout(&mut queue, &conn, &mut state, Instant::now() + INIT_TIMEOUT) {
        let _ = init_tx.send(false);
        return;
    }

    if state.shm.is_none() || state.manager.is_none() {
        if let Some((_, manager)) = state.manager.take() {
            manager.destroy();
            let _ = conn.flush();
        }
        let _ = init_tx.send(false);
        return;
    }

    if init_tx.send(true).is_err() {
        if let Some((_, manager)) = state.manager.take() {
            manager.destroy();
            let _ = conn.flush();
        }
        return;
    }

    let mut next_id: u64 = 1;
    let mut shm_cache: Option<CachedShm> = None;
    while let Some(req) = req_rx.blocking_recv() {
        if req.reply.is_closed() || Instant::now() >= req.deadline {
            let _ = req.reply.send(None);
            if req_rx.is_empty() {
                shm_cache = None;
            }
            continue;
        }

        let capture_id = next_id;
        next_id = next_id.wrapping_add(1);

        match capture_one(
            &mut queue,
            &qh,
            &conn,
            &mut state,
            &mut shm_cache,
            capture_id,
            req.handle,
            req.max,
            req.deadline,
            &req.reply,
        ) {
            Ok(frame) => {
                let _ = req.reply.send(frame);
            }
            Err(CaptureError::Connection(err)) => {
                log::warn!("wayland capture connection lost: {err}");
                let _ = req.reply.send(None);
                break;
            }
            Err(CaptureError::Io(err)) => {
                log::warn!("capture buffer error: {err}");
                shm_cache = None;
                let _ = req.reply.send(None);
            }
        }
        // Release transient SHM backing once the burst finishes so idle RSS stays 0.
        if req_rx.is_empty() {
            shm_cache = None;
        }
    }

    drop(shm_cache);
    if let Some((_, manager)) = state.manager.take() {
        manager.destroy();
        let _ = conn.flush();
    }
}

struct CachedShm {
    file: File,
    mmap: memmap2::Mmap,
    pool: WlShmPool,
    cap: usize,
}

impl Drop for CachedShm {
    fn drop(&mut self) {
        self.pool.destroy();
    }
}

enum CaptureError {
    Connection(String),
    Io(std::io::Error),
}

impl From<WaylandError> for CaptureError {
    fn from(err: WaylandError) -> Self {
        Self::Connection(err.to_string())
    }
}

impl From<DispatchError> for CaptureError {
    fn from(err: DispatchError) -> Self {
        Self::Connection(err.to_string())
    }
}

impl From<std::io::Error> for CaptureError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PixelFormat {
    Argb8888,
    Xrgb8888,
    Abgr8888,
    Xbgr8888,
    Argb2101010,
    Xrgb2101010,
    Abgr2101010,
    Xbgr2101010,
}

impl PixelFormat {
    fn from_wl(fmt: wl_shm::Format) -> Option<Self> {
        match fmt {
            wl_shm::Format::Argb8888 => Some(Self::Argb8888),
            wl_shm::Format::Xrgb8888 => Some(Self::Xrgb8888),
            wl_shm::Format::Abgr8888 => Some(Self::Abgr8888),
            wl_shm::Format::Xbgr8888 => Some(Self::Xbgr8888),
            wl_shm::Format::Argb2101010 => Some(Self::Argb2101010),
            wl_shm::Format::Xrgb2101010 => Some(Self::Xrgb2101010),
            wl_shm::Format::Abgr2101010 => Some(Self::Abgr2101010),
            wl_shm::Format::Xbgr2101010 => Some(Self::Xbgr2101010),
            _ => None,
        }
    }

    fn to_wl(self) -> wl_shm::Format {
        match self {
            Self::Argb8888 => wl_shm::Format::Argb8888,
            Self::Xrgb8888 => wl_shm::Format::Xrgb8888,
            Self::Abgr8888 => wl_shm::Format::Abgr8888,
            Self::Xbgr8888 => wl_shm::Format::Xbgr8888,
            Self::Argb2101010 => wl_shm::Format::Argb2101010,
            Self::Xrgb2101010 => wl_shm::Format::Xrgb2101010,
            Self::Abgr2101010 => wl_shm::Format::Abgr2101010,
            Self::Xbgr2101010 => wl_shm::Format::Xbgr2101010,
        }
    }

    /// Lower value is preferred; ARGB8888 and XRGB8888 come first.
    fn priority(self) -> u8 {
        match self {
            Self::Argb8888 => 0,
            Self::Xrgb8888 => 1,
            Self::Abgr8888 => 2,
            Self::Xbgr8888 => 3,
            Self::Argb2101010 => 4,
            Self::Xrgb2101010 => 5,
            Self::Abgr2101010 => 6,
            Self::Xbgr2101010 => 7,
        }
    }

    fn has_alpha(self) -> bool {
        matches!(
            self,
            Self::Argb8888 | Self::Abgr8888 | Self::Argb2101010 | Self::Abgr2101010
        )
    }

    /// Decodes one 4-byte little-endian pixel into `[r, g, b, a]` (premultiplied
    /// when `has_alpha()`, otherwise opaque with `a = 255`).
    #[inline(always)]
    fn decode_px(self, px: [u8; 4]) -> [u8; 4] {
        match self {
            Self::Argb8888 => [px[2], px[1], px[0], px[3]],
            Self::Xrgb8888 => [px[2], px[1], px[0], 255],
            Self::Abgr8888 => [px[0], px[1], px[2], px[3]],
            Self::Xbgr8888 => [px[0], px[1], px[2], 255],
            Self::Argb2101010 | Self::Xrgb2101010 => {
                let v = u32::from_le_bytes(px);
                let r = (((v >> 20) & 0x3ff) >> 2) as u8;
                let g = (((v >> 10) & 0x3ff) >> 2) as u8;
                let b = ((v & 0x3ff) >> 2) as u8;
                let a = if matches!(self, Self::Argb2101010) {
                    (((v >> 30) & 0x3) * 85) as u8
                } else {
                    255
                };
                [r, g, b, a]
            }
            Self::Abgr2101010 | Self::Xbgr2101010 => {
                let v = u32::from_le_bytes(px);
                let b = (((v >> 20) & 0x3ff) >> 2) as u8;
                let g = (((v >> 10) & 0x3ff) >> 2) as u8;
                let r = ((v & 0x3ff) >> 2) as u8;
                let a = if matches!(self, Self::Abgr2101010) {
                    (((v >> 30) & 0x3) * 85) as u8
                } else {
                    255
                };
                [r, g, b, a]
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct BufferSpec {
    format: PixelFormat,
    width: u32,
    height: u32,
    stride: u32,
}

impl BufferSpec {
    fn byte_len(self) -> Option<usize> {
        usize::try_from((self.stride as u64).checked_mul(self.height as u64)?).ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CapturePhase {
    #[default]
    Idle,
    WaitingBuffers,
    BuffersReady,
    WaitingCopy,
    Ready,
    Failed,
}

#[derive(Default)]
struct WaylandState {
    shm: Option<(u32, WlShm)>,
    manager: Option<(u32, HyprlandToplevelExportManagerV1)>,
    sync_done: bool,
    active_id: u64,
    phase: CapturePhase,
    chosen: Option<BufferSpec>,
    y_invert: bool,
}

impl WaylandState {
    fn begin_capture(&mut self, id: u64) {
        self.active_id = id;
        self.phase = CapturePhase::WaitingBuffers;
        self.chosen = None;
        self.y_invert = false;
    }

    fn end_capture(&mut self) {
        self.phase = CapturePhase::Idle;
        self.chosen = None;
        self.y_invert = false;
    }
}

impl Dispatch<WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                if interface == WlShm::interface().name && state.shm.is_none() {
                    let proxy = registry.bind::<WlShm, _, _>(name, version.min(1), qh, ());
                    state.shm = Some((name, proxy));
                } else if interface == HyprlandToplevelExportManagerV1::interface().name
                    && state.manager.is_none()
                {
                    let proxy = registry.bind::<HyprlandToplevelExportManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    state.manager = Some((name, proxy));
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                if state.shm.as_ref().is_some_and(|(n, _)| *n == name) {
                    state.shm = None;
                }
                if state.manager.as_ref().is_some_and(|(n, _)| *n == name) {
                    state.manager = None;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            state.sync_done = true;
        }
    }
}

delegate_noop!(WaylandState: ignore WlShm);
delegate_noop!(WaylandState: ignore WlShmPool);
delegate_noop!(WaylandState: ignore WlBuffer);
delegate_noop!(WaylandState: ignore HyprlandToplevelExportManagerV1);

impl Dispatch<HyprlandToplevelExportFrameV1, u64> for WaylandState {
    fn event(
        state: &mut Self,
        _: &HyprlandToplevelExportFrameV1,
        event: hyprland_toplevel_export_frame_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *id != state.active_id {
            return;
        }
        match event {
            hyprland_toplevel_export_frame_v1::Event::Buffer { format, width, height, stride } => {
                if state.phase != CapturePhase::WaitingBuffers {
                    return;
                }
                let WEnum::Value(wl_fmt) = format else {
                    return;
                };
                let Some(fmt) = PixelFormat::from_wl(wl_fmt) else {
                    return;
                };
                let valid = width > 0
                    && height > 0
                    && i32::try_from(width).is_ok()
                    && i32::try_from(height).is_ok()
                    && i32::try_from(stride).is_ok()
                    && width.checked_mul(4).is_some_and(|min| stride >= min)
                    && (stride as u64)
                        .checked_mul(height as u64)
                        .is_some_and(|bytes| i32::try_from(bytes).is_ok());
                if !valid {
                    return;
                }
                let better = state
                    .chosen
                    .is_none_or(|prev| fmt.priority() < prev.format.priority());
                if better {
                    state.chosen = Some(BufferSpec { format: fmt, width, height, stride });
                }
            }
            hyprland_toplevel_export_frame_v1::Event::BufferDone => {
                if state.phase == CapturePhase::WaitingBuffers {
                    state.phase = CapturePhase::BuffersReady;
                }
            }
            hyprland_toplevel_export_frame_v1::Event::Flags { flags } => {
                state.y_invert = match flags {
                    WEnum::Value(f) => f.contains(hyprland_toplevel_export_frame_v1::Flags::YInvert),
                    WEnum::Unknown(raw) => (raw & 1) != 0,
                };
            }
            hyprland_toplevel_export_frame_v1::Event::Ready { .. } => {
                state.phase = CapturePhase::Ready;
            }
            hyprland_toplevel_export_frame_v1::Event::Failed => {
                state.phase = CapturePhase::Failed;
            }
            hyprland_toplevel_export_frame_v1::Event::LinuxDmabuf { .. }
            | hyprland_toplevel_export_frame_v1::Event::Damage { .. } => {}
            _ => {}
        }
    }
}

/// Ensures protocol objects created for one capture are destroyed and flushed
/// on every exit path (ready, failed, cancelled, or timed out).
struct CaptureResources<'a> {
    conn: &'a Connection,
    frame: Option<HyprlandToplevelExportFrameV1>,
    buffer: Option<WlBuffer>,
    pool: Option<WlShmPool>,
}

impl Drop for CaptureResources<'_> {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        let _ = self.conn.flush();
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_one(
    queue: &mut EventQueue<WaylandState>,
    qh: &QueueHandle<WaylandState>,
    conn: &Connection,
    state: &mut WaylandState,
    shm_cache: &mut Option<CachedShm>,
    capture_id: u64,
    handle: u32,
    max: u32,
    deadline: Instant,
    reply: &oneshot::Sender<Option<Frame>>,
) -> Result<Option<Frame>, CaptureError> {
    let (Some((_, manager)), Some((_, shm))) = (state.manager.as_ref(), state.shm.as_ref()) else {
        return Err(CaptureError::Connection("required wayland globals removed".into()));
    };
    let manager = manager.clone();
    let shm = shm.clone();

    state.begin_capture(capture_id);

    let mut res = CaptureResources {
        conn,
        frame: Some(manager.capture_toplevel(0, handle, qh, capture_id)),
        buffer: None,
        pool: None,
    };

    // Wait for the compositor to advertise supported SHM formats (or fail).
    while state.phase == CapturePhase::WaitingBuffers {
        if reply.is_closed() || !dispatch_step(queue, conn, state, deadline)? {
            state.end_capture();
            return Ok(None);
        }
    }

    if state.phase != CapturePhase::BuffersReady {
        state.end_capture();
        return Ok(None);
    }

    let Some(spec) = state.chosen else {
        state.end_capture();
        return Ok(None);
    };
    let Some(byte_len) = spec.byte_len() else {
        state.end_capture();
        return Ok(None);
    };
    let Ok(pool_size) = i32::try_from(byte_len) else {
        state.end_capture();
        return Ok(None);
    };

    // Reuse SHM memfd + mmap + pool across back-to-back captures in a burst.
    if shm_cache.as_ref().is_none_or(|c| c.cap < byte_len) {
        *shm_cache = None;
        let file = create_shm_file(byte_len as u64)?;
        // SAFETY: private sealed memfd of exact `byte_len` bytes; kept alive inside CachedShm.
        let mmap = unsafe { MmapOptions::new().len(byte_len).map(&file)? };
        let pool = shm.create_pool(file.as_fd(), pool_size, qh, ());
        *shm_cache = Some(CachedShm { file, mmap, pool, cap: byte_len });
    }
    let cached = shm_cache.as_ref().expect("just initialized");
    let buffer = cached.pool.create_buffer(
        0,
        spec.width as i32,
        spec.height as i32,
        spec.stride as i32,
        spec.format.to_wl(),
        qh,
        (),
    );
    res.buffer = Some(buffer);

    state.phase = CapturePhase::WaitingCopy;
    if let (Some(frame), Some(buffer)) = (res.frame.as_ref(), res.buffer.as_ref()) {
        // ignore_damage = 1: copy immediately rather than waiting for new window damage.
        frame.copy(buffer, 1);
    }

    while state.phase == CapturePhase::WaitingCopy {
        if reply.is_closed() || !dispatch_step(queue, conn, state, deadline)? {
            state.end_capture();
            return Ok(None);
        }
    }

    if state.phase != CapturePhase::Ready {
        state.end_capture();
        return Ok(None);
    }

    let y_invert = state.y_invert;
    state.end_capture();

    let converted = convert_and_downscale(&cached.mmap[..byte_len], spec, y_invert, max);
    let _ = &cached.file;

    Ok(converted)
}

fn create_shm_file(size: u64) -> std::io::Result<File> {
    let fd = memfd_create(
        c"lume-capture",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .map_err(std::io::Error::from)?;
    ftruncate(&fd, size).map_err(std::io::Error::from)?;
    fcntl_add_seals(&fd, SealFlags::SHRINK).map_err(std::io::Error::from)?;
    Ok(File::from(fd))
}

fn roundtrip_timeout(
    queue: &mut EventQueue<WaylandState>,
    conn: &Connection,
    state: &mut WaylandState,
    deadline: Instant,
) -> bool {
    state.sync_done = false;
    let _cb = conn.display().sync(&queue.handle(), ());
    while !state.sync_done {
        match dispatch_step(queue, conn, state, deadline) {
            Ok(true) => {}
            Ok(false) | Err(_) => return false,
        }
    }
    true
}

fn duration_to_timespec(d: Duration) -> Timespec {
    Timespec {
        tv_sec: d.as_secs().min(i64::MAX as u64) as _,
        tv_nsec: d.subsec_nanos() as _,
    }
}

fn flush_until(conn: &Connection, deadline: Instant) -> Result<bool, WaylandError> {
    loop {
        match conn.flush() {
            Ok(()) => return Ok(true),
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return Ok(false);
                };
                let fd = conn.as_fd();
                let mut fds = [PollFd::new(&fd, PollFlags::OUT | PollFlags::ERR)];
                let ts = duration_to_timespec(remaining);
                match poll(&mut fds, Some(&ts)) {
                    Ok(0) => return Ok(false),
                    Ok(_) => continue,
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(e) => return Err(WaylandError::Io(e.into())),
                }
            }
            Err(err) => return Err(err),
        }
    }
}

/// Dispatches pending events or polls the Wayland socket up to `deadline`.
/// Returns `Ok(false)` on timeout.
fn dispatch_step(
    queue: &mut EventQueue<WaylandState>,
    conn: &Connection,
    state: &mut WaylandState,
    deadline: Instant,
) -> Result<bool, CaptureError> {
    if queue.dispatch_pending(state)? > 0 {
        return Ok(true);
    }
    if !flush_until(conn, deadline)? {
        return Ok(false);
    }
    let Some(guard) = queue.prepare_read() else {
        queue.dispatch_pending(state)?;
        return Ok(true);
    };

    let readable = loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break false;
        };
        let fd = guard.connection_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN | PollFlags::ERR)];
        let ts = duration_to_timespec(remaining);
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => break false,
            Ok(_) => break true,
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(CaptureError::Connection(e.to_string())),
        }
    };
    if !readable {
        return Ok(false);
    }

    match guard.read() {
        Ok(_) => {}
        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
        Err(err) => return Err(CaptureError::from(err)),
    }
    queue.dispatch_pending(state)?;
    Ok(true)
}

/// Target dimensions keeping aspect ratio so neither side exceeds `max`, never
/// upscaling.
fn scaled_size(src_w: u32, src_h: u32, max: u32) -> Option<(u32, u32)> {
    if src_w == 0 || src_h == 0 || max == 0 {
        return None;
    }
    if src_w <= max && src_h <= max {
        return Some((src_w, src_h));
    }
    if src_w >= src_h {
        let dst_h = ((src_h as u64 * max as u64 + src_w as u64 / 2) / src_w as u64)
            .clamp(1, max as u64) as u32;
        Some((max, dst_h))
    } else {
        let dst_w = ((src_w as u64 * max as u64 + src_h as u64 / 2) / src_h as u64)
            .clamp(1, max as u64) as u32;
        Some((dst_w, max))
    }
}

#[inline(always)]
fn unpremultiply_u8(c: u8, a: u8) -> u8 {
    if a == 0 {
        0
    } else if a == 255 {
        c
    } else {
        (((c as u32) * 255 + (a as u32) / 2) / (a as u32)).min(255) as u8
    }
}

/// Converts SHM bytes into straight-alpha RGBA8 and box-downscales so neither
/// side exceeds `max`.
///
/// Uses an exact integer area-weighted separable box filter that streams one
/// horizontally-reduced source row at a time (L1-sized scratch buffers, each
/// source pixel read once).
fn convert_and_downscale(raw: &[u8], spec: BufferSpec, y_invert: bool, max: u32) -> Option<Frame> {
    let (dst_w, dst_h) = scaled_size(spec.width, spec.height, max)?;
    let src_w = spec.width as usize;
    let src_h = spec.height as usize;
    let stride = spec.stride as usize;
    let needed = stride.checked_mul(src_h)?;
    if raw.len() < needed || stride < src_w.checked_mul(4)? {
        return None;
    }

    let dst_w_us = dst_w as usize;
    let dst_h_us = dst_h as usize;
    let out_len = dst_w_us.checked_mul(dst_h_us)?.checked_mul(4)?;
    let mut out = vec![0u8; out_len];
    let fmt = spec.format;
    let has_alpha = fmt.has_alpha();

    // Fast path: native resolution (no downscale).
    if dst_w == spec.width && dst_h == spec.height {
        for dy in 0..dst_h_us {
            let src_y = if y_invert { src_h - 1 - dy } else { dy };
            let src_row = &raw[src_y * stride..src_y * stride + src_w * 4];
            let dst_row = &mut out[dy * dst_w_us * 4..(dy + 1) * dst_w_us * 4];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                let [r, g, b, a] = fmt.decode_px([s[0], s[1], s[2], s[3]]);
                if !has_alpha || a == 255 {
                    d[0] = r;
                    d[1] = g;
                    d[2] = b;
                    d[3] = 255;
                } else {
                    d[0] = unpremultiply_u8(r, a);
                    d[1] = unpremultiply_u8(g, a);
                    d[2] = unpremultiply_u8(b, a);
                    d[3] = a;
                }
            }
        }
        return Some(Frame { width: dst_w, height: dst_h, rgba: Arc::new(out) });
    }

    // Separable exact area box filter in integer coordinates:
    // - horizontally: each source pixel has width `dst_w`, each output pixel has width `src_w`
    // - vertically: each source row has height `dst_h`, each output row has height `src_h`
    // Total weight per output pixel is exactly `src_w * src_h`.
    let src_w_u64 = spec.width as u64;
    let src_h_u64 = spec.height as u64;
    let dst_w_u64 = dst_w as u64;
    let dst_h_u64 = dst_h as u64;
    let total_weight = src_w_u64 * src_h_u64;
    let half_weight = total_weight / 2;
    let opaque_alpha_sum = total_weight * 255;

    let mut hrow = vec![[0u64; 4]; dst_w_us];
    let mut cached_sy: Option<usize> = None;
    let mut vrow = vec![[0u64; 4]; dst_w_us];

    for dy in 0..dst_h_us {
        for acc in &mut vrow {
            *acc = [0; 4];
        }

        let y0 = (dy as u64) * src_h_u64;
        let y1 = (dy as u64 + 1) * src_h_u64;
        let sy0 = (y0 / dst_h_u64) as usize;
        let sy_last = ((y1 - 1) / dst_h_u64) as usize;

        for sy in sy0..=sy_last {
            if cached_sy != Some(sy) {
                let src_y = if y_invert { src_h - 1 - sy } else { sy };
                let src_row = &raw[src_y * stride..src_y * stride + src_w * 4];
                reduce_row_horizontal(src_row, fmt, src_w_u64, dst_w_u64, &mut hrow);
                cached_sy = Some(sy);
            }

            let ry0 = (sy as u64) * dst_h_u64;
            let ry1 = (sy as u64 + 1) * dst_h_u64;
            let wy = y1.min(ry1) - y0.max(ry0);

            for (v, h) in vrow.iter_mut().zip(hrow.iter()) {
                v[0] += h[0] * wy;
                v[1] += h[1] * wy;
                v[2] += h[2] * wy;
                if has_alpha {
                    v[3] += h[3] * wy;
                }
            }
        }

        let dst_row = &mut out[dy * dst_w_us * 4..(dy + 1) * dst_w_us * 4];
        for (v, d) in vrow.iter().zip(dst_row.chunks_exact_mut(4)) {
            if !has_alpha {
                d[0] = ((v[0] + half_weight) / total_weight).min(255) as u8;
                d[1] = ((v[1] + half_weight) / total_weight).min(255) as u8;
                d[2] = ((v[2] + half_weight) / total_weight).min(255) as u8;
                d[3] = 255;
            } else {
                let acc_a = v[3];
                if acc_a == 0 {
                    d.fill(0);
                } else if acc_a == opaque_alpha_sum {
                    d[0] = ((v[0] + half_weight) / total_weight).min(255) as u8;
                    d[1] = ((v[1] + half_weight) / total_weight).min(255) as u8;
                    d[2] = ((v[2] + half_weight) / total_weight).min(255) as u8;
                    d[3] = 255;
                } else {
                    let half_a = acc_a / 2;
                    d[0] = ((v[0] * 255 + half_a) / acc_a).min(255) as u8;
                    d[1] = ((v[1] * 255 + half_a) / acc_a).min(255) as u8;
                    d[2] = ((v[2] * 255 + half_a) / acc_a).min(255) as u8;
                    d[3] = ((acc_a + half_weight) / total_weight).min(255) as u8;
                }
            }
        }
    }

    Some(Frame { width: dst_w, height: dst_h, rgba: Arc::new(out) })
}

#[inline]
fn reduce_row_horizontal(
    src_row: &[u8],
    fmt: PixelFormat,
    src_w: u64,
    dst_w: u64,
    out: &mut [[u64; 4]],
) {
    // Monomorphized hot paths avoid per-pixel format matching and skip alpha for opaque buffers.
    match fmt {
        PixelFormat::Xrgb8888 => reduce_row_opaque_bgra(src_row, src_w, dst_w, out),
        PixelFormat::Xbgr8888 => reduce_row_opaque_rgba(src_row, src_w, dst_w, out),
        PixelFormat::Argb8888 => reduce_row_alpha_bgra(src_row, src_w, dst_w, out),
        PixelFormat::Abgr8888 => reduce_row_alpha_rgba(src_row, src_w, dst_w, out),
        _ => reduce_row_generic(src_row, fmt, src_w, dst_w, out),
    }
}

#[inline]
fn reduce_row_opaque_bgra(src_row: &[u8], src_w: u64, dst_w: u64, out: &mut [[u64; 4]]) {
    for (dx, slot) in out.iter_mut().enumerate() {
        let x0 = (dx as u64) * src_w;
        let x1 = x0 + src_w;
        let sx0 = (x0 / dst_w) as usize;
        let sx1 = ((x1 - 1) / dst_w) as usize;
        let o0 = sx0 * 4;
        if sx0 == sx1 {
            let w = x1 - x0;
            *slot = [src_row[o0 + 2] as u64 * w, src_row[o0 + 1] as u64 * w, src_row[o0] as u64 * w, 0];
            continue;
        }
        let w_left = (sx0 as u64 + 1) * dst_w - x0;
        let mut r = src_row[o0 + 2] as u64 * w_left;
        let mut g = src_row[o0 + 1] as u64 * w_left;
        let mut b = src_row[o0] as u64 * w_left;
        if sx0 + 1 < sx1 {
            let (mut ir, mut ig, mut ib) = (0u32, 0u32, 0u32);
            for px in src_row[(sx0 + 1) * 4..sx1 * 4].chunks_exact(4) {
                ir += px[2] as u32;
                ig += px[1] as u32;
                ib += px[0] as u32;
            }
            r += ir as u64 * dst_w;
            g += ig as u64 * dst_w;
            b += ib as u64 * dst_w;
        }
        let o1 = sx1 * 4;
        let w_right = x1 - (sx1 as u64) * dst_w;
        r += src_row[o1 + 2] as u64 * w_right;
        g += src_row[o1 + 1] as u64 * w_right;
        b += src_row[o1] as u64 * w_right;
        *slot = [r, g, b, 0];
    }
}

#[inline]
fn reduce_row_opaque_rgba(src_row: &[u8], src_w: u64, dst_w: u64, out: &mut [[u64; 4]]) {
    for (dx, slot) in out.iter_mut().enumerate() {
        let x0 = (dx as u64) * src_w;
        let x1 = x0 + src_w;
        let sx0 = (x0 / dst_w) as usize;
        let sx1 = ((x1 - 1) / dst_w) as usize;
        let o0 = sx0 * 4;
        if sx0 == sx1 {
            let w = x1 - x0;
            *slot = [src_row[o0] as u64 * w, src_row[o0 + 1] as u64 * w, src_row[o0 + 2] as u64 * w, 0];
            continue;
        }
        let w_left = (sx0 as u64 + 1) * dst_w - x0;
        let mut r = src_row[o0] as u64 * w_left;
        let mut g = src_row[o0 + 1] as u64 * w_left;
        let mut b = src_row[o0 + 2] as u64 * w_left;
        if sx0 + 1 < sx1 {
            let (mut ir, mut ig, mut ib) = (0u32, 0u32, 0u32);
            for px in src_row[(sx0 + 1) * 4..sx1 * 4].chunks_exact(4) {
                ir += px[0] as u32;
                ig += px[1] as u32;
                ib += px[2] as u32;
            }
            r += ir as u64 * dst_w;
            g += ig as u64 * dst_w;
            b += ib as u64 * dst_w;
        }
        let o1 = sx1 * 4;
        let w_right = x1 - (sx1 as u64) * dst_w;
        r += src_row[o1] as u64 * w_right;
        g += src_row[o1 + 1] as u64 * w_right;
        b += src_row[o1 + 2] as u64 * w_right;
        *slot = [r, g, b, 0];
    }
}

#[inline]
fn reduce_row_alpha_bgra(src_row: &[u8], src_w: u64, dst_w: u64, out: &mut [[u64; 4]]) {
    for (dx, slot) in out.iter_mut().enumerate() {
        let x0 = (dx as u64) * src_w;
        let x1 = x0 + src_w;
        let sx0 = (x0 / dst_w) as usize;
        let sx1 = ((x1 - 1) / dst_w) as usize;
        let o0 = sx0 * 4;
        if sx0 == sx1 {
            let w = x1 - x0;
            *slot = [
                src_row[o0 + 2] as u64 * w,
                src_row[o0 + 1] as u64 * w,
                src_row[o0] as u64 * w,
                src_row[o0 + 3] as u64 * w,
            ];
            continue;
        }
        let w_left = (sx0 as u64 + 1) * dst_w - x0;
        let mut r = src_row[o0 + 2] as u64 * w_left;
        let mut g = src_row[o0 + 1] as u64 * w_left;
        let mut b = src_row[o0] as u64 * w_left;
        let mut a = src_row[o0 + 3] as u64 * w_left;
        if sx0 + 1 < sx1 {
            let (mut ir, mut ig, mut ib, mut ia) = (0u32, 0u32, 0u32, 0u32);
            for px in src_row[(sx0 + 1) * 4..sx1 * 4].chunks_exact(4) {
                ir += px[2] as u32;
                ig += px[1] as u32;
                ib += px[0] as u32;
                ia += px[3] as u32;
            }
            r += ir as u64 * dst_w;
            g += ig as u64 * dst_w;
            b += ib as u64 * dst_w;
            a += ia as u64 * dst_w;
        }
        let o1 = sx1 * 4;
        let w_right = x1 - (sx1 as u64) * dst_w;
        r += src_row[o1 + 2] as u64 * w_right;
        g += src_row[o1 + 1] as u64 * w_right;
        b += src_row[o1] as u64 * w_right;
        a += src_row[o1 + 3] as u64 * w_right;
        *slot = [r, g, b, a];
    }
}

#[inline]
fn reduce_row_alpha_rgba(src_row: &[u8], src_w: u64, dst_w: u64, out: &mut [[u64; 4]]) {
    for (dx, slot) in out.iter_mut().enumerate() {
        let x0 = (dx as u64) * src_w;
        let x1 = x0 + src_w;
        let sx0 = (x0 / dst_w) as usize;
        let sx1 = ((x1 - 1) / dst_w) as usize;
        let o0 = sx0 * 4;
        if sx0 == sx1 {
            let w = x1 - x0;
            *slot = [
                src_row[o0] as u64 * w,
                src_row[o0 + 1] as u64 * w,
                src_row[o0 + 2] as u64 * w,
                src_row[o0 + 3] as u64 * w,
            ];
            continue;
        }
        let w_left = (sx0 as u64 + 1) * dst_w - x0;
        let mut r = src_row[o0] as u64 * w_left;
        let mut g = src_row[o0 + 1] as u64 * w_left;
        let mut b = src_row[o0 + 2] as u64 * w_left;
        let mut a = src_row[o0 + 3] as u64 * w_left;
        if sx0 + 1 < sx1 {
            let (mut ir, mut ig, mut ib, mut ia) = (0u32, 0u32, 0u32, 0u32);
            for px in src_row[(sx0 + 1) * 4..sx1 * 4].chunks_exact(4) {
                ir += px[0] as u32;
                ig += px[1] as u32;
                ib += px[2] as u32;
                ia += px[3] as u32;
            }
            r += ir as u64 * dst_w;
            g += ig as u64 * dst_w;
            b += ib as u64 * dst_w;
            a += ia as u64 * dst_w;
        }
        let o1 = sx1 * 4;
        let w_right = x1 - (sx1 as u64) * dst_w;
        r += src_row[o1] as u64 * w_right;
        g += src_row[o1 + 1] as u64 * w_right;
        b += src_row[o1 + 2] as u64 * w_right;
        a += src_row[o1 + 3] as u64 * w_right;
        *slot = [r, g, b, a];
    }
}

#[inline]
fn reduce_row_generic(
    src_row: &[u8],
    fmt: PixelFormat,
    src_w: u64,
    dst_w: u64,
    out: &mut [[u64; 4]],
) {
    let read_px = |sx: usize| -> [u64; 4] {
        let off = sx * 4;
        let [r, g, b, a] = fmt.decode_px([
            src_row[off],
            src_row[off + 1],
            src_row[off + 2],
            src_row[off + 3],
        ]);
        [r as u64, g as u64, b as u64, a as u64]
    };

    for (dx, slot) in out.iter_mut().enumerate() {
        let x0 = (dx as u64) * src_w;
        let x1 = (dx as u64 + 1) * src_w;
        let sx0 = (x0 / dst_w) as usize;
        let sx1 = ((x1 - 1) / dst_w) as usize;

        if sx0 == sx1 {
            let p = read_px(sx0);
            let w = x1 - x0;
            *slot = [p[0] * w, p[1] * w, p[2] * w, p[3] * w];
            continue;
        }

        let w_left = (sx0 as u64 + 1) * dst_w - x0;
        let left = read_px(sx0);
        let mut r = left[0] * w_left;
        let mut g = left[1] * w_left;
        let mut b = left[2] * w_left;
        let mut a = left[3] * w_left;

        if sx0 + 1 < sx1 {
            let mut ir = 0u64;
            let mut ig = 0u64;
            let mut ib = 0u64;
            let mut ia = 0u64;
            for sx in (sx0 + 1)..sx1 {
                let p = read_px(sx);
                ir += p[0];
                ig += p[1];
                ib += p[2];
                ia += p[3];
            }
            r += ir * dst_w;
            g += ig * dst_w;
            b += ib * dst_w;
            a += ia * dst_w;
        }

        let w_right = x1 - (sx1 as u64) * dst_w;
        let right = read_px(sx1);
        r += right[0] * w_right;
        g += right[1] * w_right;
        b += right[2] * w_right;
        a += right[3] * w_right;

        *slot = [r, g, b, a];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hyprland_addresses() {
        assert_eq!(parse_handle("0x55d1d161e7b0"), Some(0xd161_e7b0));
        assert_eq!(parse_handle("0X55D1D161E7B0"), Some(0xd161_e7b0));
        assert_eq!(parse_handle("  d161e7b0  "), Some(0xd161_e7b0));
        assert_eq!(parse_handle("0x0"), None);
        assert_eq!(parse_handle(""), None);
        assert_eq!(parse_handle("0x"), None);
        assert_eq!(parse_handle("not-hex"), None);
    }

    #[test]
    fn computes_aspect_preserving_sizes() {
        assert_eq!(scaled_size(1920, 1080, 384), Some((384, 216)));
        assert_eq!(scaled_size(1080, 1920, 384), Some((216, 384)));
        assert_eq!(scaled_size(200, 150, 384), Some((200, 150)));
        assert_eq!(scaled_size(2000, 1, 384), Some((384, 1)));
        assert_eq!(scaled_size(1, 2000, 384), Some((1, 384)));
        assert_eq!(scaled_size(1920, 1080, 0), None);
        assert_eq!(scaled_size(0, 1080, 384), None);
    }

    #[test]
    fn converts_argb_xrgb_and_y_invert_with_stride() {
        // 2x2 image with extra 4-byte row padding (stride = 12).
        // Row 0: opaque red (BGRA: 0,0,255,255), translucent blue premultiplied (BGRA: 102,0,0,128 -> B ~ 203).
        // Row 1: opaque green (BGRA: 0,255,0,255), transparent (0,0,0,0).
        let raw: Vec<u8> = vec![
            0, 0, 255, 255, 102, 0, 0, 128, 99, 99, 99, 99,
            0, 255, 0, 255, 0, 0, 0, 0, 77, 77, 77, 77,
        ];
        let spec = BufferSpec { format: PixelFormat::Argb8888, width: 2, height: 2, stride: 12 };
        let frame = convert_and_downscale(&raw, spec, false, 16).unwrap();
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(&frame.rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&frame.rgba[4..8], &[0, 0, 203, 128]);
        assert_eq!(&frame.rgba[8..12], &[0, 255, 0, 255]);
        assert_eq!(&frame.rgba[12..16], &[0, 0, 0, 0]);

        let flipped = convert_and_downscale(&raw, spec, true, 16).unwrap();
        assert_eq!(&flipped.rgba[0..4], &[0, 255, 0, 255]);
        assert_eq!(&flipped.rgba[8..12], &[255, 0, 0, 255]);

        let xspec = BufferSpec { format: PixelFormat::Xrgb8888, width: 2, height: 2, stride: 12 };
        let opaque = convert_and_downscale(&raw, xspec, false, 16).unwrap();
        assert_eq!(&opaque.rgba[12..16], &[0, 0, 0, 255]);
    }

    #[test]
    fn box_downscales_exact_area_and_premultiplied_alpha() {
        // 3x1 grayscale [0, 100, 200] in XRGB8888 -> 2x1: exact areas [33, 167].
        let raw = vec![
            0, 0, 0, 0,
            100, 100, 100, 0,
            200, 200, 200, 0,
        ];
        let spec = BufferSpec { format: PixelFormat::Xrgb8888, width: 3, height: 1, stride: 12 };
        let frame = convert_and_downscale(&raw, spec, false, 2).unwrap();
        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(&frame.rgba[..], &[33, 33, 33, 255, 167, 167, 167, 255]);

        // 2x2 with one opaque red pixel and three transparent pixels -> 1x1:
        // straight color must stay pure red (255, 0, 0) with 25% alpha (~64), no dark fringe.
        let alpha_raw = vec![
            0, 0, 255, 255, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let aspec = BufferSpec { format: PixelFormat::Argb8888, width: 2, height: 2, stride: 8 };
        let down = convert_and_downscale(&alpha_raw, aspec, false, 1).unwrap();
        assert_eq!((down.width, down.height), (1, 1));
        assert_eq!(&down.rgba[..], &[255, 0, 0, 64]);
    }
}
