// SPDX-License-Identifier: GPL-3.0-or-later
//! One-shot window capture over `hyprland-toplevel-export-v1` (Hyprland) or
//! `ext-image-copy-capture-v1` + `ext-foreign-toplevel-list-v1` (`lume-comp`
//! and other Wayland compositors implementing the staging capture protocols).
//!
//! # Cost and why captures are never `live`
//!
//! Every capture is strictly **one-shot**: there is no continuous stream mode.
//! On Hyprland, a continuous (`live`) screencopy subscription forces the
//! compositor to repaint the window's entire monitor on every refresh cycle,
//! stalling pointer movement and burning GPU time even on an idle desktop. Even
//! on compositors with offscreen toplevel capture (`lume-comp`), keeping an
//! active capture session alive wastes compositor resources when no preview is
//! visible.
//!
//! Captures run serially on a dedicated thread with its own Wayland connection
//! (`WAYLAND_DISPLAY`). During a short capture burst (e.g. opening Alt+Tab or
//! hovering an app group in the Dock), the worker reuses a single sealed
//! anonymous `memfd` / `wl_shm_pool`, reusable CPU downscale scratch buffers,
//! and (on `ext-image-copy-capture-v1`) a single `ext-foreign-toplevel-list-v1`
//! snapshot. Once the queue stays quiet for `BURST_IDLE_GRACE` (150 ms), all
//! transient SHM pools, scratch memory, and protocol objects are immediately
//! destroyed and flushed to the compositor, leaving idle CPU, SHM RSS, and
//! Wayland traffic at zero.
//!
//! # Pixel format
//!
//! Returned [`Frame`]s are tightly packed **RGBA8** with **straight
//! (unpremultiplied) alpha**, `stride = width * 4`, in top-to-bottom row order
//! (honoring `y_invert` / buffer transform flags). Wayland `wl_shm` buffers
//! with an alpha channel carry premultiplied pixels; downscaling averages them
//! in premultiplied space before unpremultiplying to avoid dark fringes around
//! translucent edges. Opaque formats (`XRGB8888`, `XBGR8888`, etc.) output
//! `alpha = 255`.

use std::collections::VecDeque;
use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, mpsc as std_mpsc};
use std::thread;
use std::time::{Duration, Instant};

use memmap2::MmapOptions;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
use tokio::sync::oneshot;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_output;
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

#[allow(
    dead_code,
    non_camel_case_types,
    non_upper_case_globals,
    unused_imports,
    unused_unsafe,
    unused_variables,
    clippy::all
)]
pub(crate) mod ext_protocol {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        mod ftl {
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("./protocols/ext-foreign-toplevel-list-v1.xml");
        }
        mod src {
            use super::ftl::*;
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("./protocols/ext-image-capture-source-v1.xml");
        }
        mod cap {
            use super::src::*;
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("./protocols/ext-image-copy-capture-v1.xml");
        }
        pub use cap::*;
        pub use ftl::*;
        pub use src::*;
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("./protocols/ext-foreign-toplevel-list-v1.xml");
    wayland_scanner::generate_client_code!("./protocols/ext-image-capture-source-v1.xml");
    wayland_scanner::generate_client_code!("./protocols/ext-image-copy-capture-v1.xml");
}

use self::ext_protocol::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(1);
const INIT_TIMEOUT: Duration = Duration::from_secs(2);
/// Keep transient SHM pool, scratch buffers, and toplevel list alive across
/// back-to-back grabs in the same Alt+Tab / Dock burst, then drop & flush so
/// idle memory and Wayland traffic return to zero.
const BURST_IDLE_GRACE: Duration = Duration::from_millis(150);

/// A captured window frame, converted and CPU-downscaled.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// RGBA8, straight alpha, stride = width*4.
    pub rgba: Arc<Vec<u8>>,
}

struct RequestQueue {
    state: Mutex<QueueState>,
    wake: Condvar,
}

#[derive(Default)]
struct QueueState {
    items: VecDeque<CaptureRequest>,
    closed: bool,
}

impl RequestQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(QueueState::default()),
            wake: Condvar::new(),
        })
    }

    fn push(&self, req: CaptureRequest) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return false;
        }
        guard.items.push_back(req);
        self.wake.notify_one();
        true
    }

    fn close(&self) {
        let drained = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            std::mem::take(&mut guard.items)
        };
        self.wake.notify_all();
        drop(drained);
    }

    /// Blocks until a request arrives, `timeout` elapses (when `Some`), or the
    /// queue is closed with no pending items.
    fn recv(&self, timeout: Option<Duration>) -> RecvStatus {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(req) = guard.items.pop_front() {
                return RecvStatus::Item(req);
            }
            if guard.closed {
                return RecvStatus::Closed;
            }
            match timeout {
                None => {
                    guard = self.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
                Some(dur) => {
                    let (g, res) = self.wake.wait_timeout(guard, dur).unwrap_or_else(|e| e.into_inner());
                    guard = g;
                    if let Some(req) = guard.items.pop_front() {
                        return RecvStatus::Item(req);
                    }
                    if guard.closed {
                        return RecvStatus::Closed;
                    }
                    if res.timed_out() {
                        return RecvStatus::IdleTimeout;
                    }
                }
            }
        }
    }
}

enum RecvStatus {
    Item(CaptureRequest),
    IdleTimeout,
    Closed,
}

/// Shared sender guard so the worker thread shuts down cleanly when the last
/// [`Capturer`] clone drops.
struct CapturerInner {
    queue: Arc<RequestQueue>,
}

impl Drop for CapturerInner {
    fn drop(&mut self) {
        self.queue.close();
    }
}

/// A handle to the capture thread; cheap to clone.
///
/// Requests are processed serially on the worker thread; when all clones are
/// dropped, the thread destroys its Wayland managers and exits.
#[derive(Clone)]
pub struct Capturer {
    inner: Arc<CapturerInner>,
}

impl std::fmt::Debug for Capturer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Capturer(..)")
    }
}

struct CaptureRequest {
    address: String,
    app_id: String,
    title: String,
    max: u32,
    deadline: Instant,
    reply: oneshot::Sender<Option<Frame>>,
}

impl Capturer {
    /// Connects to the compositor on its own Wayland connection (`WAYLAND_DISPLAY`),
    /// in a dedicated thread.
    ///
    /// Supports both `hyprland-toplevel-export-v1` (Hyprland) and
    /// `ext-image-copy-capture-v1` + `ext-foreign-toplevel-list-v1` (`lume-comp`
    /// and standard Wayland compositors).
    ///
    /// Returns `None` when the compositor cannot be reached or lacks both
    /// capture protocols or `wl_shm`.
    pub fn new() -> Option<Capturer> {
        let queue = RequestQueue::new();
        let worker_queue = Arc::clone(&queue);
        let (init_tx, init_rx) = std_mpsc::sync_channel::<bool>(1);

        let spawned = thread::Builder::new()
            .name("lume-capture".into())
            .spawn(move || worker_main(init_tx, worker_queue));

        if let Err(err) = spawned {
            log::warn!("capture thread spawn failed: {err}");
            return None;
        }

        match init_rx.recv() {
            Ok(true) => Some(Capturer { inner: Arc::new(CapturerInner { queue }) }),
            _ => None,
        }
    }

    #[cfg(test)]
    fn new_with_conn(conn: Connection) -> Option<Capturer> {
        let queue = RequestQueue::new();
        let worker_queue = Arc::clone(&queue);
        let (init_tx, init_rx) = std_mpsc::sync_channel::<bool>(1);

        thread::Builder::new()
            .name("lume-capture-test".into())
            .spawn(move || worker_main_with(conn, init_tx, &worker_queue))
            .ok()?;

        match init_rx.recv() {
            Ok(true) => Some(Capturer { inner: Arc::new(CapturerInner { queue }) }),
            _ => None,
        }
    }

    /// Captures one frame of the window at `address` (Hyprland's `"0x55d1..."`
    /// hex address, or an `ext-foreign-toplevel-list-v1` identifier).
    ///
    /// Prefer [`Self::grab_window`] when `app_id` and `title` are known so
    /// compositors using `ext-image-copy-capture-v1` (such as `lume-comp`) can
    /// reliably match the toplevel handle.
    pub async fn grab(&self, address: &str, max: u32) -> Option<Frame> {
        self.grab_window(address, "", "", max).await
    }

    /// Captures one frame of the window identified by `address`, `app_id`, and
    /// `title`.
    ///
    /// The image is downscaled on the CPU with an exact area-weighted box
    /// filter so neither side exceeds `max` pixels while preserving aspect
    /// ratio (smaller windows are not upscaled). Returns `None` on invalid
    /// input, failure (window gone or protocol `failed`), or if the capture
    /// does not finish within ~1 s.
    ///
    /// Callers should only invoke this on demand (never in a continuous `live`
    /// loop).
    pub async fn grab_window(&self, address: &str, app_id: &str, title: &str, max: u32) -> Option<Frame> {
        if max == 0 || (address.trim().is_empty() && app_id.trim().is_empty() && title.trim().is_empty()) {
            return None;
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        let req = CaptureRequest {
            address: address.to_string(),
            app_id: app_id.to_string(),
            title: title.to_string(),
            max,
            deadline: Instant::now() + CAPTURE_TIMEOUT,
            reply: reply_tx,
        };
        if !self.inner.queue.push(req) {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendKind {
    Hyprland,
    ExtImageCopy,
}

struct CloseOnDrop<'a>(&'a RequestQueue);

impl Drop for CloseOnDrop<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}

fn worker_main(init_tx: std_mpsc::SyncSender<bool>, req_queue: Arc<RequestQueue>) {
    let _close = CloseOnDrop(&req_queue);
    let Some(conn) = connect_wayland() else {
        let _ = init_tx.send(false);
        return;
    };
    worker_main_with(conn, init_tx, &req_queue);
}

fn worker_main_with(conn: Connection, init_tx: std_mpsc::SyncSender<bool>, req_queue: &RequestQueue) {
    let _close = CloseOnDrop(req_queue);

    let mut queue: EventQueue<WaylandState> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = WaylandState::default();

    let display = conn.display();
    let registry = display.get_registry(&qh, ());

    if !roundtrip_timeout(&mut queue, &conn, &mut state, Instant::now() + INIT_TIMEOUT) {
        let _ = init_tx.send(false);
        return;
    }

    let backend = if state.shm.is_some() && state.hypr_manager.is_some() {
        Some(BackendKind::Hyprland)
    } else if state.shm.is_some()
        && state.ext_toplevel_list_global.is_some()
        && state.ext_source_manager.is_some()
        && state.ext_capture_manager.is_some()
    {
        Some(BackendKind::ExtImageCopy)
    } else {
        None
    };

    let Some(backend) = backend else {
        state.destroy_managers();
        let _ = conn.flush();
        let _ = init_tx.send(false);
        return;
    };

    if init_tx.send(true).is_err() {
        state.destroy_managers();
        let _ = conn.flush();
        return;
    }

    let mut next_id: u64 = 1;
    let mut shm_cache: Option<CachedShm> = None;
    let mut scratch = DownscaleScratch::default();

    loop {
        let has_burst_resources = shm_cache.is_some() || state.has_ext_burst() || !scratch.is_empty();
        let timeout = has_burst_resources.then_some(BURST_IDLE_GRACE);

        let req = match req_queue.recv(timeout) {
            RecvStatus::Item(req) => req,
            RecvStatus::IdleTimeout => {
                // Burst finished: release SHM pool, toplevel subscription, and
                // CPU scratch buffers immediately and flush destroy requests to
                // the compositor so idle cost is strictly zero.
                let mut need_flush = false;
                if shm_cache.take().is_some() {
                    need_flush = true;
                }
                if state.clear_ext_burst() {
                    need_flush = true;
                }
                scratch.release();
                if need_flush {
                    let _ = conn.flush();
                }
                continue;
            }
            RecvStatus::Closed => break,
        };

        if req.reply.is_closed() || Instant::now() >= req.deadline {
            let _ = req.reply.send(None);
            continue;
        }

        let capture_id = next_id;
        next_id = next_id.wrapping_add(1);

        let res = match backend {
            BackendKind::Hyprland => match parse_handle(&req.address) {
                Some(handle) => capture_one_hypr(
                    &mut queue,
                    &qh,
                    &conn,
                    &mut state,
                    &mut shm_cache,
                    &mut scratch,
                    capture_id,
                    handle,
                    req.max,
                    req.deadline,
                    &req.reply,
                ),
                None => Ok(None),
            },
            BackendKind::ExtImageCopy => capture_one_ext(
                &mut queue,
                &qh,
                &conn,
                &registry,
                &mut state,
                &mut shm_cache,
                &mut scratch,
                capture_id,
                &req,
            ),
        };

        match res {
            Ok(frame) => {
                let _ = req.reply.send(frame);
            }
            Err(CaptureError::Connection(err)) => {
                log::warn!("wayland capture connection lost: {err}");
                req_queue.close();
                let _ = req.reply.send(None);
                break;
            }
            Err(CaptureError::Io(err)) => {
                log::warn!("capture buffer error: {err}");
                shm_cache = None;
                let _ = conn.flush();
                let _ = req.reply.send(None);
            }
        }
    }

    drop(shm_cache);
    state.clear_ext_burst();
    state.destroy_managers();
    let _ = conn.flush();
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

/// Reusable row accumulators for [`convert_and_downscale`], cleared when idle.
#[derive(Default)]
struct DownscaleScratch {
    hrow: Vec<[u64; 4]>,
    vrow: Vec<[u64; 4]>,
}

impl DownscaleScratch {
    fn is_empty(&self) -> bool {
        self.hrow.capacity() == 0 && self.vrow.capacity() == 0
    }

    fn prepare(&mut self, width: usize) {
        if self.hrow.len() != width {
            self.hrow.resize(width, [0; 4]);
        }
        if self.vrow.len() != width {
            self.vrow.resize(width, [0; 4]);
        }
    }

    fn release(&mut self) {
        self.hrow = Vec::new();
        self.vrow = Vec::new();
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

    /// Lower value is preferred; ARGB8888 and XRGB8888 come first (opaque
    /// formats are preferred over alpha when both exist, skipping per-pixel
    /// alpha unpremultiplication for opaque window buffers).
    fn priority(self) -> u8 {
        match self {
            Self::Xrgb8888 => 0,
            Self::Argb8888 => 1,
            Self::Xbgr8888 => 2,
            Self::Abgr8888 => 3,
            Self::Xrgb2101010 => 4,
            Self::Argb2101010 => 5,
            Self::Xbgr2101010 => 6,
            Self::Abgr2101010 => 7,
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

struct ExtToplevelEntry {
    id: u64,
    handle: ExtForeignToplevelHandleV1,
    identifier: String,
    app_id: String,
    title: String,
    closed: bool,
}

#[derive(Default)]
struct WaylandState {
    shm: Option<(u32, WlShm)>,
    hypr_manager: Option<(u32, HyprlandToplevelExportManagerV1)>,

    // Staging ext-image-copy-capture globals (used on lume-comp & standard Wayland compositors).
    ext_toplevel_list_global: Option<(u32, u32)>,
    ext_source_manager: Option<(u32, ExtForeignToplevelImageCaptureSourceManagerV1)>,
    ext_capture_manager: Option<(u32, ExtImageCopyCaptureManagerV1)>,

    // Active burst-scoped toplevel list (bound on demand during a burst, stopped & destroyed on idle).
    ext_toplevel_list: Option<ExtForeignToplevelListV1>,
    ext_toplevels: Vec<ExtToplevelEntry>,
    next_toplevel_id: u64,

    sync_done: bool,
    active_id: u64,
    phase: CapturePhase,
    chosen: Option<BufferSpec>,
    ext_size: Option<(u32, u32)>,
    ext_format: Option<PixelFormat>,
    y_invert: bool,
}

impl WaylandState {
    fn begin_capture(&mut self, id: u64) {
        self.active_id = id;
        self.phase = CapturePhase::WaitingBuffers;
        self.chosen = None;
        self.ext_size = None;
        self.ext_format = None;
        self.y_invert = false;
    }

    fn end_capture(&mut self) {
        self.phase = CapturePhase::Idle;
        self.chosen = None;
        self.ext_size = None;
        self.ext_format = None;
        self.y_invert = false;
    }

    fn has_ext_burst(&self) -> bool {
        self.ext_toplevel_list.is_some() || !self.ext_toplevels.is_empty()
    }

    /// Stops and destroys the burst-scoped `ext-foreign-toplevel-list-v1` and
    /// all its handles so the compositor never sends title/focus events while
    /// idle. Returns `true` if any Wayland requests were queued.
    fn clear_ext_burst(&mut self) -> bool {
        let mut touched = false;
        for entry in self.ext_toplevels.drain(..) {
            entry.handle.destroy();
            touched = true;
        }
        if let Some(list) = self.ext_toplevel_list.take() {
            list.stop();
            list.destroy();
            touched = true;
        }
        touched
    }

    fn destroy_managers(&mut self) {
        if let Some((_, manager)) = self.hypr_manager.take() {
            manager.destroy();
        }
        if let Some((_, mgr)) = self.ext_source_manager.take() {
            mgr.destroy();
        }
        if let Some((_, mgr)) = self.ext_capture_manager.take() {
            mgr.destroy();
        }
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
                    && state.hypr_manager.is_none()
                {
                    let proxy = registry.bind::<HyprlandToplevelExportManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    state.hypr_manager = Some((name, proxy));
                } else if interface == ExtForeignToplevelListV1::interface().name
                    && state.ext_toplevel_list_global.is_none()
                {
                    // Remember global name/version only; bind lazily during bursts.
                    state.ext_toplevel_list_global = Some((name, version.min(1)));
                } else if interface == ExtForeignToplevelImageCaptureSourceManagerV1::interface().name
                    && state.ext_source_manager.is_none()
                {
                    let proxy = registry.bind::<ExtForeignToplevelImageCaptureSourceManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    state.ext_source_manager = Some((name, proxy));
                } else if interface == ExtImageCopyCaptureManagerV1::interface().name
                    && state.ext_capture_manager.is_none()
                {
                    let proxy = registry.bind::<ExtImageCopyCaptureManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    );
                    state.ext_capture_manager = Some((name, proxy));
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                if state.shm.as_ref().is_some_and(|(n, _)| *n == name) {
                    state.shm = None;
                }
                if state.hypr_manager.as_ref().is_some_and(|(n, _)| *n == name) {
                    state.hypr_manager = None;
                }
                if state.ext_toplevel_list_global.is_some_and(|(n, _)| n == name) {
                    state.ext_toplevel_list_global = None;
                }
                if state.ext_source_manager.as_ref().is_some_and(|(n, _)| *n == name) {
                    state.ext_source_manager = None;
                }
                if state.ext_capture_manager.as_ref().is_some_and(|(n, _)| *n == name) {
                    state.ext_capture_manager = None;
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
delegate_noop!(WaylandState: ignore ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(WaylandState: ignore ExtImageCopyCaptureManagerV1);
delegate_noop!(WaylandState: ignore ExtImageCaptureSourceV1);

impl Dispatch<ExtForeignToplevelListV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            let id = state.next_toplevel_id;
            state.next_toplevel_id = state.next_toplevel_id.wrapping_add(1);
            state.ext_toplevels.push(ExtToplevelEntry {
                id,
                handle: toplevel,
                identifier: String::new(),
                app_id: String::new(),
                title: String::new(),
                closed: false,
            });
        }
    }

    wayland_client::event_created_child!(WaylandState, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.ext_toplevels.iter_mut().find(|e| e.handle == *proxy) else {
            return;
        };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                entry.identifier = identifier;
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                entry.app_id = app_id;
            }
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                entry.title = title;
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                entry.closed = true;
            }
            ext_foreign_toplevel_handle_v1::Event::Done => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, u64> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *id != state.active_id {
            return;
        }
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                if state.phase == CapturePhase::WaitingBuffers && width > 0 && height > 0 {
                    state.ext_size = Some((width, height));
                }
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                if state.phase != CapturePhase::WaitingBuffers {
                    return;
                }
                let WEnum::Value(wl_fmt) = format else {
                    return;
                };
                let Some(fmt) = PixelFormat::from_wl(wl_fmt) else {
                    return;
                };
                let better = state
                    .ext_format
                    .is_none_or(|prev| fmt.priority() < prev.priority());
                if better {
                    state.ext_format = Some(fmt);
                }
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                if state.phase == CapturePhase::WaitingBuffers {
                    if let (Some((width, height)), Some(format)) = (state.ext_size, state.ext_format) {
                        if let Some(stride) = width.checked_mul(4)
                            && i32::try_from(width).is_ok()
                            && i32::try_from(height).is_ok()
                            && i32::try_from(stride).is_ok()
                            && (stride as u64)
                                .checked_mul(height as u64)
                                .is_some_and(|bytes| i32::try_from(bytes).is_ok())
                        {
                            state.chosen = Some(BufferSpec { format, width, height, stride });
                        }
                    }
                    state.phase = CapturePhase::BuffersReady;
                }
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                state.phase = CapturePhase::Failed;
            }
            ext_image_copy_capture_session_v1::Event::DmabufDevice { .. }
            | ext_image_copy_capture_session_v1::Event::DmabufFormat { .. } => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, u64> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if *id != state.active_id {
            return;
        }
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform { transform } => {
                if let WEnum::Value(t) = transform {
                    state.y_invert = matches!(t, wl_output::Transform::Flipped180);
                }
            }
            ext_image_copy_capture_frame_v1::Event::Ready => {
                state.phase = CapturePhase::Ready;
            }
            ext_image_copy_capture_frame_v1::Event::Failed { .. } => {
                state.phase = CapturePhase::Failed;
            }
            ext_image_copy_capture_frame_v1::Event::Damage { .. }
            | ext_image_copy_capture_frame_v1::Event::PresentationTime { .. } => {}
        }
    }
}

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

/// Ensures Hyprland protocol objects created for one capture are destroyed and
/// flushed on every exit path (ready, failed, cancelled, or timed out).
struct HyprCaptureResources<'a> {
    conn: &'a Connection,
    frame: Option<HyprlandToplevelExportFrameV1>,
    buffer: Option<WlBuffer>,
}

impl Drop for HyprCaptureResources<'_> {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        let _ = self.conn.flush();
    }
}

/// Ensures `ext-image-copy-capture-v1` protocol objects created for one capture
/// are destroyed and flushed immediately after the single frame lands (so no
/// capture session ever stays open in idle).
struct ExtCaptureResources<'a> {
    conn: &'a Connection,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    buffer: Option<WlBuffer>,
    session: Option<ExtImageCopyCaptureSessionV1>,
    source: Option<ExtImageCaptureSourceV1>,
}

impl Drop for ExtCaptureResources<'_> {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        if let Some(session) = self.session.take() {
            session.destroy();
        }
        if let Some(source) = self.source.take() {
            source.destroy();
        }
        let _ = self.conn.flush();
    }
}

/// Ensures `shm_cache` holds a memfd/pool of at least `byte_len` bytes and
/// creates a `WlBuffer` for `spec`.
fn allocate_buffer(
    shm: &WlShm,
    qh: &QueueHandle<WaylandState>,
    shm_cache: &mut Option<CachedShm>,
    spec: BufferSpec,
    byte_len: usize,
    pool_size: i32,
) -> Result<WlBuffer, CaptureError> {
    if shm_cache.as_ref().is_none_or(|c| c.cap < byte_len) {
        *shm_cache = None;
        let file = create_shm_file(byte_len as u64)?;
        // SAFETY: private sealed memfd of exact `byte_len` bytes; kept alive inside CachedShm.
        let mmap = unsafe { MmapOptions::new().len(byte_len).map(&file)? };
        let pool = shm.create_pool(file.as_fd(), pool_size, qh, ());
        *shm_cache = Some(CachedShm { file, mmap, pool, cap: byte_len });
    }
    let cached = shm_cache.as_ref().expect("just initialized");
    Ok(cached.pool.create_buffer(
        0,
        spec.width as i32,
        spec.height as i32,
        spec.stride as i32,
        spec.format.to_wl(),
        qh,
        (),
    ))
}

#[allow(clippy::too_many_arguments)]
fn capture_one_hypr(
    queue: &mut EventQueue<WaylandState>,
    qh: &QueueHandle<WaylandState>,
    conn: &Connection,
    state: &mut WaylandState,
    shm_cache: &mut Option<CachedShm>,
    scratch: &mut DownscaleScratch,
    capture_id: u64,
    handle: u32,
    max: u32,
    deadline: Instant,
    reply: &oneshot::Sender<Option<Frame>>,
) -> Result<Option<Frame>, CaptureError> {
    let (Some((_, manager)), Some((_, shm))) = (state.hypr_manager.as_ref(), state.shm.as_ref()) else {
        return Err(CaptureError::Connection("required wayland globals removed".into()));
    };
    let manager = manager.clone();
    let shm = shm.clone();

    state.begin_capture(capture_id);

    let mut res = HyprCaptureResources {
        conn,
        frame: Some(manager.capture_toplevel(0, handle, qh, capture_id)),
        buffer: None,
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

    let buffer = allocate_buffer(&shm, qh, shm_cache, spec, byte_len, pool_size)?;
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

    let cached = shm_cache.as_ref().expect("allocated above");
    let converted = convert_and_downscale_with_scratch(&cached.mmap[..byte_len], spec, y_invert, max, scratch);
    let _ = &cached.file;

    Ok(converted)
}

/// Ensures the burst-scoped `ext-foreign-toplevel-list-v1` is bound and synced.
fn ensure_ext_toplevels(
    queue: &mut EventQueue<WaylandState>,
    qh: &QueueHandle<WaylandState>,
    conn: &Connection,
    registry: &WlRegistry,
    state: &mut WaylandState,
    deadline: Instant,
) -> Result<bool, CaptureError> {
    if state.ext_toplevel_list.is_none() {
        let Some((name, ver)) = state.ext_toplevel_list_global else {
            return Err(CaptureError::Connection("ext_foreign_toplevel_list_v1 removed".into()));
        };
        let list = registry.bind::<ExtForeignToplevelListV1, _, _>(name, ver, qh, ());
        state.ext_toplevel_list = Some(list);
        if !roundtrip_timeout(queue, conn, state, deadline) {
            return Ok(false);
        }
    } else {
        // Drain any pending toplevel title/closed updates that arrived during the burst.
        queue.dispatch_pending(state)?;
    }
    // Prune closed handles.
    let mut i = 0;
    while i < state.ext_toplevels.len() {
        if state.ext_toplevels[i].closed {
            let entry = state.ext_toplevels.swap_remove(i);
            entry.handle.destroy();
        } else {
            i += 1;
        }
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn capture_one_ext(
    queue: &mut EventQueue<WaylandState>,
    qh: &QueueHandle<WaylandState>,
    conn: &Connection,
    registry: &WlRegistry,
    state: &mut WaylandState,
    shm_cache: &mut Option<CachedShm>,
    scratch: &mut DownscaleScratch,
    capture_id: u64,
    req: &CaptureRequest,
) -> Result<Option<Frame>, CaptureError> {
    if !ensure_ext_toplevels(queue, qh, conn, registry, state, req.deadline)? {
        return Ok(None);
    }

    let mut matched = match_ext_toplevel(&state.ext_toplevels, &req.address, &req.app_id, &req.title);
    if matched.is_none() {
        // Window may have just opened or changed title during an existing burst: do one quick sync.
        if roundtrip_timeout(queue, conn, state, req.deadline) {
            matched = match_ext_toplevel(&state.ext_toplevels, &req.address, &req.app_id, &req.title);
        }
    }
    let Some(toplevel_handle) = matched else {
        return Ok(None);
    };

    let (Some((_, source_mgr)), Some((_, capture_mgr)), Some((_, shm))) = (
        state.ext_source_manager.as_ref(),
        state.ext_capture_manager.as_ref(),
        state.shm.as_ref(),
    ) else {
        return Err(CaptureError::Connection("required ext capture globals removed".into()));
    };
    let source_mgr = source_mgr.clone();
    let capture_mgr = capture_mgr.clone();
    let shm = shm.clone();

    state.begin_capture(capture_id);

    let source = source_mgr.create_source(&toplevel_handle, qh, ());
    let session = capture_mgr.create_session(
        &source,
        ext_image_copy_capture_manager_v1::Options::None,
        qh,
        capture_id,
    );

    let mut res = ExtCaptureResources {
        conn,
        frame: None,
        buffer: None,
        session: Some(session),
        source: Some(source),
    };

    while state.phase == CapturePhase::WaitingBuffers {
        if req.reply.is_closed() || !dispatch_step(queue, conn, state, req.deadline)? {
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

    let buffer = allocate_buffer(&shm, qh, shm_cache, spec, byte_len, pool_size)?;
    res.buffer = Some(buffer);

    let frame = res
        .session
        .as_ref()
        .expect("session created above")
        .create_frame(qh, capture_id);
    frame.attach_buffer(res.buffer.as_ref().expect("buffer created above"));
    frame.damage_buffer(0, 0, spec.width as i32, spec.height as i32);
    frame.capture();
    res.frame = Some(frame);

    state.phase = CapturePhase::WaitingCopy;
    while state.phase == CapturePhase::WaitingCopy {
        if req.reply.is_closed() || !dispatch_step(queue, conn, state, req.deadline)? {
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

    let cached = shm_cache.as_ref().expect("allocated above");
    let converted = convert_and_downscale_with_scratch(&cached.mmap[..byte_len], spec, y_invert, req.max, scratch);
    let _ = &cached.file;

    Ok(converted)
}

/// Ranked matching of an `ext-foreign-toplevel-list-v1` entry against
/// `(address, app_id, title)`.
fn match_ext_toplevel_idx<'a>(
    entries: impl Iterator<Item = (usize, &'a str, &'a str, &'a str, bool)>,
    address: &str,
    app_id: &str,
    title: &str,
) -> Option<usize> {
    let addr = address.trim();
    let app = app_id.trim();
    let ttl = title.trim();

    let mut best: Option<(u8, usize)> = None;
    let mut consider = |rank: u8, idx: usize| {
        if best.is_none_or(|(b, _)| rank < b) {
            best = Some((rank, idx));
        }
    };

    for (idx, ident, e_app, e_title, closed) in entries {
        if closed {
            continue;
        }
        if !addr.is_empty() && !ident.is_empty() && ident == addr {
            return Some(idx);
        }
        let app_exact = !app.is_empty() && e_app == app;
        let app_ci = !app.is_empty() && e_app.eq_ignore_ascii_case(app);
        let title_exact = !ttl.is_empty() && e_title == ttl;

        if app_exact && title_exact {
            consider(1, idx);
        } else if app_ci && title_exact {
            consider(2, idx);
        } else if title_exact {
            consider(3, idx);
        } else if app_exact {
            consider(4, idx);
        } else if app_ci {
            consider(5, idx);
        }
    }
    best.map(|(_, idx)| idx)
}

fn match_ext_toplevel(
    entries: &[ExtToplevelEntry],
    address: &str,
    app_id: &str,
    title: &str,
) -> Option<ExtForeignToplevelHandleV1> {
    let idx = match_ext_toplevel_idx(
        entries
            .iter()
            .enumerate()
            .map(|(i, e)| (i, e.identifier.as_str(), e.app_id.as_str(), e.title.as_str(), e.closed)),
        address,
        app_id,
        title,
    )?;
    let _ = entries[idx].id;
    Some(entries[idx].handle.clone())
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

#[cfg(test)]
fn convert_and_downscale(raw: &[u8], spec: BufferSpec, y_invert: bool, max: u32) -> Option<Frame> {
    let mut scratch = DownscaleScratch::default();
    convert_and_downscale_with_scratch(raw, spec, y_invert, max, &mut scratch)
}

/// Converts SHM bytes into straight-alpha RGBA8 and box-downscales so neither
/// side exceeds `max`.
///
/// Uses an exact integer area-weighted separable box filter that streams one
/// horizontally-reduced source row at a time (L1-sized reusable scratch
/// buffers, each source pixel read once) with fixed-point reciprocal
/// normalization to avoid per-pixel 64-bit hardware division.
fn convert_and_downscale_with_scratch(
    raw: &[u8],
    spec: BufferSpec,
    y_invert: bool,
    max: u32,
    scratch: &mut DownscaleScratch,
) -> Option<Frame> {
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

    // 48-bit fixed-point reciprocal for exact division by `total_weight`:
    // `(n * recip) >> 48 == n / total_weight` for all `n <= 255 * total_weight + half_weight`
    // when `total_weight <= 2^28` (supports up to 16K x 16K windows).
    const RECIP_SHIFT: u32 = 48;
    let recip = if total_weight <= (1u64 << 28) {
        Some(((1u128 << RECIP_SHIFT) + (total_weight as u128) - 1) / (total_weight as u128))
    } else {
        None
    };
    let div_weight = |acc: u64| -> u8 {
        let num = acc + half_weight;
        let q = match recip {
            Some(r) => ((num as u128 * r) >> RECIP_SHIFT) as u64,
            None => num / total_weight,
        };
        q.min(255) as u8
    };

    scratch.prepare(dst_w_us);
    let hrow = &mut scratch.hrow;
    let vrow = &mut scratch.vrow;
    let mut cached_sy: Option<usize> = None;

    for dy in 0..dst_h_us {
        for acc in vrow.iter_mut() {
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
                reduce_row_horizontal(src_row, fmt, src_w_u64, dst_w_u64, hrow);
                cached_sy = Some(sy);
            }

            let ry0 = (sy as u64) * dst_h_u64;
            let ry1 = (sy as u64 + 1) * dst_h_u64;
            let wy = y1.min(ry1) - y0.max(ry0);

            if has_alpha {
                for (v, h) in vrow.iter_mut().zip(hrow.iter()) {
                    v[0] += h[0] * wy;
                    v[1] += h[1] * wy;
                    v[2] += h[2] * wy;
                    v[3] += h[3] * wy;
                }
            } else {
                for (v, h) in vrow.iter_mut().zip(hrow.iter()) {
                    v[0] += h[0] * wy;
                    v[1] += h[1] * wy;
                    v[2] += h[2] * wy;
                }
            }
        }

        let dst_row = &mut out[dy * dst_w_us * 4..(dy + 1) * dst_w_us * 4];
        if !has_alpha {
            for (v, d) in vrow.iter().zip(dst_row.chunks_exact_mut(4)) {
                d[0] = div_weight(v[0]);
                d[1] = div_weight(v[1]);
                d[2] = div_weight(v[2]);
                d[3] = 255;
            }
        } else {
            for (v, d) in vrow.iter().zip(dst_row.chunks_exact_mut(4)) {
                let acc_a = v[3];
                if acc_a == 0 {
                    d.fill(0);
                } else if acc_a == opaque_alpha_sum {
                    d[0] = div_weight(v[0]);
                    d[1] = div_weight(v[1]);
                    d[2] = div_weight(v[2]);
                    d[3] = 255;
                } else {
                    let half_a = acc_a / 2;
                    d[0] = ((v[0] * 255 + half_a) / acc_a).min(255) as u8;
                    d[1] = ((v[1] * 255 + half_a) / acc_a).min(255) as u8;
                    d[2] = ((v[2] * 255 + half_a) / acc_a).min(255) as u8;
                    d[3] = div_weight(acc_a);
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

    #[test]
    fn reciprocal_downscale_matches_exact_division_on_hd_and_4k_ratios() {
        for (w, h, max) in [(1920u32, 1080u32, 480u32), (1301, 1115, 360), (777, 513, 256)] {
            let total = w as u64 * h as u64;
            let half = total / 2;
            let recip = ((1u128 << 48) + total as u128 - 1) / total as u128;
            for val in [0u64, 1, 17, 127, 128, 254, 255] {
                let acc = val * total;
                let exact = ((acc + half) / total).min(255) as u8;
                let fast = ((((acc + half) as u128) * recip) >> 48).min(255) as u8;
                assert_eq!(fast, exact, "mismatch for {w}x{h} max={max} val={val}");
            }
        }
    }

    #[test]
    fn matches_ext_toplevels_by_priority() {
        let entries = [
            (0, "id-1", "google-chrome", "Tab A - Google Chrome", false),
            (1, "id-2", "google-chrome", "Tab B - Google Chrome", false),
            (2, "id-3", "asterly-pyxis", "Pyxis", false),
            (3, "id-4", "google-chrome", "Closed Tab", true),
        ];
        // Exact identifier wins immediately.
        assert_eq!(match_ext_toplevel_idx(entries.iter().copied(), "id-2", "", ""), Some(1));
        // Exact (app_id, title) disambiguates multi-window apps.
        assert_eq!(
            match_ext_toplevel_idx(entries.iter().copied(), "win-8", "google-chrome", "Tab B - Google Chrome"),
            Some(1)
        );
        // Case-insensitive app_id + exact title.
        assert_eq!(
            match_ext_toplevel_idx(entries.iter().copied(), "win-8", "Google-Chrome", "Tab A - Google Chrome"),
            Some(0)
        );
        // Closed entries are ignored.
        assert_eq!(
            match_ext_toplevel_idx(entries.iter().copied(), "id-4", "google-chrome", "Closed Tab"),
            Some(0)
        );
        // App-only fallback when title updated.
        assert_eq!(
            match_ext_toplevel_idx(entries.iter().copied(), "win-7", "asterly-pyxis", "Old Title"),
            Some(2)
        );
    }

    #[test]
    fn queue_close_drops_pending_waiters_immediately() {
        let queue = RequestQueue::new();
        let (tx, mut rx) = oneshot::channel();
        assert!(queue.push(CaptureRequest {
            address: "0x1".into(),
            app_id: String::new(),
            title: String::new(),
            max: 64,
            deadline: Instant::now() + CAPTURE_TIMEOUT,
            reply: tx,
        }));
        queue.close();
        assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
        assert!(queue.state.lock().unwrap().items.is_empty());

        let (tx2, _rx2) = oneshot::channel();
        assert!(!queue.push(CaptureRequest {
            address: "0x2".into(),
            app_id: String::new(),
            title: String::new(),
            max: 64,
            deadline: Instant::now() + CAPTURE_TIMEOUT,
            reply: tx2,
        }));
        assert!(queue.state.lock().unwrap().items.is_empty());
    }

    #[test]
    fn connection_loss_closes_queue_and_returns_none_immediately() {
        use std::io::{Read, Write};

        fn push_u32(buf: &mut Vec<u8>, v: u32) {
            buf.extend_from_slice(&v.to_ne_bytes());
        }

        fn encode_global(registry_id: u32, name: u32, iface: &str, version: u32) -> Vec<u8> {
            let str_len = iface.len() + 1;
            let padded = (str_len + 3) & !3;
            let size = (8 + 4 + 4 + padded + 4) as u32;
            let mut msg = Vec::with_capacity(size as usize);
            push_u32(&mut msg, registry_id);
            push_u32(&mut msg, size << 16); // opcode 0: wl_registry::global
            push_u32(&mut msg, name);
            push_u32(&mut msg, str_len as u32);
            msg.extend_from_slice(iface.as_bytes());
            msg.resize(msg.len() + (padded - iface.len()), 0);
            push_u32(&mut msg, version);
            msg
        }

        fn encode_callback_done(callback_id: u32) -> Vec<u8> {
            let mut msg = Vec::with_capacity(12);
            push_u32(&mut msg, callback_id);
            push_u32(&mut msg, 12u32 << 16); // opcode 0: wl_callback::done
            push_u32(&mut msg, 0);
            msg
        }

        let (client_sock, mut server_sock) = UnixStream::pair().unwrap();
        let (drop_tx, drop_rx) = std_mpsc::channel::<()>();
        let server = thread::spawn(move || {
            // Read wl_display::get_registry (12 B) and wl_display::sync (12 B).
            let mut raw = [0u8; 24];
            server_sock.read_exact(&mut raw).unwrap();
            let mut registry_id = 0u32;
            let mut callback_id = 0u32;
            for chunk in raw.chunks_exact(12) {
                let op = u32::from_ne_bytes(chunk[4..8].try_into().unwrap()) & 0xffff;
                let new_id = u32::from_ne_bytes(chunk[8..12].try_into().unwrap());
                if op == 1 {
                    registry_id = new_id;
                } else if op == 0 {
                    callback_id = new_id;
                }
            }
            assert!(registry_id != 0 && callback_id != 0);
            server_sock
                .write_all(&encode_global(registry_id, 1, "wl_shm", 1))
                .unwrap();
            server_sock
                .write_all(&encode_global(
                    registry_id,
                    2,
                    "hyprland_toplevel_export_manager_v1",
                    1,
                ))
                .unwrap();
            server_sock.write_all(&encode_callback_done(callback_id)).unwrap();
            let _ = drop_rx.recv();
            drop(server_sock);
        });

        let conn = Connection::from_socket(client_sock).unwrap();
        let capturer = Capturer::new_with_conn(conn).expect("mock compositor handshake");
        let _ = drop_tx.send(());
        server.join().unwrap();

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            // First grab hits the broken socket and terminates worker_main.
            let first = tokio::time::timeout(
                Duration::from_secs(2),
                capturer.grab_window("0x1", "", "", 64),
            )
            .await
            .expect("first grab must not hang");
            assert!(first.is_none());

            // Subsequent grabs after worker exit must return None immediately and never queue.
            for i in 2..=6 {
                let addr = format!("0x{i}");
                let res = tokio::time::timeout(
                    Duration::from_millis(200),
                    capturer.grab_window(&addr, "", "", 64),
                )
                .await
                .expect("grab after connection loss must return immediately");
                assert!(res.is_none());
            }
            let guard = capturer.inner.queue.state.lock().unwrap();
            assert!(guard.closed, "queue must be closed after worker exit");
            assert!(guard.items.is_empty(), "dead queue must not accumulate requests");
        });
    }
}
