//! Native Wayland output capturer over `zwlr_screencopy_manager_v1` + `zxdg_output_manager_v1`.
//!
//! Captures any physical or `HEADLESS-*` Hyprland output silently (no portal picker popup!),
//! with the cursor rendered (`overlay_cursor = 1`) and event-driven damage tracking
//! (`copy_with_damage`) so idle screens consume near-zero CPU/GPU while active motion
//! runs smoothly at the output's native refresh rate.

use std::collections::HashMap;
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use memmap2::MmapMut;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
use tracing::{debug, info, warn};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, ZwlrScreencopyFrameV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Bgrx,
    Bgra,
    Rgbx,
    Rgba,
}

impl PixelFormat {
    pub fn gst_format_name(self) -> &'static str {
        match self {
            Self::Bgrx => "BGRx",
            Self::Bgra => "BGRA",
            Self::Rgbx => "RGBx",
            Self::Rgba => "RGBA",
        }
    }

    fn from_wl(fmt: wl_shm::Format) -> Option<Self> {
        match fmt {
            wl_shm::Format::Xrgb8888 => Some(Self::Bgrx),
            wl_shm::Format::Argb8888 => Some(Self::Bgra),
            wl_shm::Format::Xbgr8888 => Some(Self::Rgbx),
            wl_shm::Format::Abgr8888 => Some(Self::Rgba),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
    pub y_invert: bool,
    pub pts_us: u64,
    pub data: Vec<u8>,
}

pub struct OutputCapturer {
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl OutputCapturer {
    /// Starts capturing `output_name` on a dedicated Wayland thread.
    /// Emits frames to `tx` (dropping oldest if the encoder lags).
    pub fn start(
        output_name: String,
        target_fps: u32,
        tx: SyncSender<CapturedFrame>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);

        let join = thread::Builder::new()
            .name(format!("sidecar-cap-{output_name}"))
            .spawn(move || {
                capture_thread(output_name, target_fps.clamp(15, 120), tx, stop_bg, init_tx);
            })
            .map_err(|e| format!("failed to spawn capture thread: {e}"))?;

        match init_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                join: Some(join),
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                let _ = join.join();
                Err("timed out waiting for Wayland screencopy initialization".into())
            }
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for OutputCapturer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn connect_wayland() -> Result<Connection, String> {
    if let Ok(conn) = Connection::connect_to_env() {
        return Ok(conn);
    }
    // Fallback when WAYLAND_DISPLAY is unset (e.g. systemd user unit or SSH shell).
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    for candidate in ["wayland-1", "wayland-0"] {
        let path: PathBuf = PathBuf::from(&rt).join(candidate);
        if path.exists()
            && let Ok(stream) = UnixStream::connect(&path)
            && let Ok(conn) = Connection::from_socket(stream)
        {
            return Ok(conn);
        }
    }
    Err("could not connect to Wayland compositor (WAYLAND_DISPLAY unset or unavailable)".into())
}

struct ShmSlot {
    width: u32,
    height: u32,
    stride: u32,
    wl_format: wl_shm::Format,
    pixel_format: PixelFormat,
    _file: File,
    mmap: MmapMut,
    pool: WlShmPool,
    buffer: WlBuffer,
}

impl Drop for ShmSlot {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingBufferInfo {
    wl_format: wl_shm::Format,
    pixel_format: PixelFormat,
    width: u32,
    height: u32,
    stride: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FramePhase {
    Idle,
    AwaitingBufferInfo,
    AwaitingReady,
    Ready,
    Failed,
}

struct CaptureState {
    shm: Option<WlShm>,
    screencopy: Option<ZwlrScreencopyManagerV1>,
    xdg_output_mgr: Option<ZxdgOutputManagerV1>,
    outputs: HashMap<u32, WlOutput>,
    xdg_outputs: HashMap<u32, ZxdgOutputV1>,
    output_names: HashMap<u32, String>,
    // Active frame tracking
    phase: FramePhase,
    pending_buf: Option<PendingBufferInfo>,
    y_invert: bool,
    ready_ts: Option<(u64, u32)>,
}

impl CaptureState {
    fn new() -> Self {
        Self {
            shm: None,
            screencopy: None,
            xdg_output_mgr: None,
            outputs: HashMap::new(),
            xdg_outputs: HashMap::new(),
            output_names: HashMap::new(),
            phase: FramePhase::Idle,
            pending_buf: None,
            y_invert: false,
            ready_ts: None,
        }
    }

    fn find_output(&self, name: &str) -> Option<WlOutput> {
        for (id, out_name) in &self.output_names {
            if out_name == name {
                return self.outputs.get(id).cloned();
            }
        }
        None
    }
}

delegate_noop!(CaptureState: ignore WlShm);
delegate_noop!(CaptureState: ignore WlShmPool);
delegate_noop!(CaptureState: ignore WlBuffer);
delegate_noop!(CaptureState: ignore ZwlrScreencopyManagerV1);
delegate_noop!(CaptureState: ignore ZxdgOutputManagerV1);

impl Dispatch<WlRegistry, ()> for CaptureState {
    fn event(
        state: &mut Self,
        reg: &WlRegistry,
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
                "wl_shm" => {
                    state.shm = Some(reg.bind::<WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "zwlr_screencopy_manager_v1" => {
                    state.screencopy = Some(
                        reg.bind::<ZwlrScreencopyManagerV1, _, _>(name, version.min(3), qh, ()),
                    );
                }
                "zxdg_output_manager_v1" => {
                    state.xdg_output_mgr =
                        Some(reg.bind::<ZxdgOutputManagerV1, _, _>(name, version.min(3), qh, ()));
                }
                "wl_output" => {
                    let out = reg.bind::<WlOutput, _, _>(name, version.min(4), qh, name);
                    state.outputs.insert(name, out);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlOutput, u32> for CaptureState {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        output_id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            state.output_names.insert(*output_id, name);
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        output_id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_output_v1::Event::Name { name } = event {
            state.output_names.insert(*output_id, name);
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let WEnum::Value(wl_fmt) = format
                    && let Some(pf) = PixelFormat::from_wl(wl_fmt)
                    && state.pending_buf.is_none()
                {
                    state.pending_buf = Some(PendingBufferInfo {
                        wl_format: wl_fmt,
                        pixel_format: pf,
                        width,
                        height,
                        stride,
                    });
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                // Version 3 signals end of supported formats; handled in main loop.
            }
            zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                if let WEnum::Value(f) = flags {
                    state.y_invert = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
                }
            }
            zwlr_screencopy_frame_v1::Event::Ready {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let sec = ((tv_sec_hi as u64) << 32) | (tv_sec_lo as u64);
                state.ready_ts = Some((sec, tv_nsec));
                state.phase = FramePhase::Ready;
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                state.phase = FramePhase::Failed;
            }
            _ => {}
        }
    }
}

fn alloc_shm_slot(
    shm: &WlShm,
    qh: &QueueHandle<CaptureState>,
    info: PendingBufferInfo,
) -> Result<ShmSlot, String> {
    let byte_len = (info.stride as usize)
        .checked_mul(info.height as usize)
        .ok_or_else(|| "frame buffer size overflow".to_string())?;
    let fd = memfd_create(
        "lume-sidecar-shm",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .map_err(|e| format!("memfd_create failed: {e}"))?;
    ftruncate(&fd, byte_len as u64).map_err(|e| format!("ftruncate failed: {e}"))?;
    let _ = fcntl_add_seals(&fd, SealFlags::SHRINK);

    let file = File::from(fd);
    // SAFETY: memfd is sealed against shrinking and exclusively owned by this thread.
    let mmap = unsafe {
        MmapMut::map_mut(&file).map_err(|e| format!("mmap failed: {e}"))?
    };
    let pool = shm.create_pool(file.as_fd(), byte_len as i32, qh, ());
    let buffer = pool.create_buffer(
        0,
        info.width as i32,
        info.height as i32,
        info.stride as i32,
        info.wl_format,
        qh,
        (),
    );
    Ok(ShmSlot {
        width: info.width,
        height: info.height,
        stride: info.stride,
        wl_format: info.wl_format,
        pixel_format: info.pixel_format,
        _file: file,
        mmap,
        pool,
        buffer,
    })
}

fn pump_until<F>(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    stop: &AtomicBool,
    timeout: Duration,
    mut done: F,
) -> Result<bool, String>
where
    F: FnMut(&CaptureState) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        queue
            .dispatch_pending(state)
            .map_err(|e| format!("wayland dispatch_pending error: {e}"))?;
        if done(state) {
            return Ok(true);
        }
        if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
            return Ok(false);
        }
        let _ = conn.flush();
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let remain = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        let ts = Timespec {
            tv_sec: remain.as_secs() as _,
            tv_nsec: remain.subsec_nanos() as _,
        };
        let fd = guard.connection_fd();
        let mut pfds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut pfds, Some(&ts)) {
            Ok(n) if n > 0 => match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(ref io_err))
                    if io_err.kind() == std::io::ErrorKind::WouldBlock
                        || io_err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    return Err(format!("wayland socket read error: {e}"));
                }
            },
            Ok(_) => {
                drop(guard);
            }
            Err(e) => {
                drop(guard);
                if e == rustix::io::Errno::INTR {
                    continue;
                }
                return Err(format!("wayland poll error: {e}"));
            }
        }
    }
}

fn capture_thread(
    output_name: String,
    target_fps: u32,
    tx: SyncSender<CapturedFrame>,
    stop: Arc<AtomicBool>,
    init_tx: SyncSender<Result<(), String>>,
) {
    let conn = match connect_wayland() {
        Ok(c) => c,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };

    let mut queue: EventQueue<CaptureState> = conn.new_event_queue();
    let qh = queue.handle();
    let display = conn.display();
    let _registry = display.get_registry(&qh, ());

    let mut state = CaptureState::new();
    if let Err(e) = queue.roundtrip(&mut state) {
        let _ = init_tx.send(Err(format!("wayland initial roundtrip failed: {e}")));
        return;
    }

    if let Some(mgr) = state.xdg_output_mgr.clone() {
        let ids: Vec<(u32, WlOutput)> = state
            .outputs
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        for (id, out) in ids {
            let xo = mgr.get_xdg_output(&out, &qh, id);
            state.xdg_outputs.insert(id, xo);
        }
        let _ = queue.roundtrip(&mut state);
    }

    let Some(shm) = state.shm.clone() else {
        let _ = init_tx.send(Err("compositor does not expose wl_shm".into()));
        return;
    };
    let Some(screencopy) = state.screencopy.clone() else {
        let _ = init_tx.send(Err(
            "compositor does not expose zwlr_screencopy_manager_v1".into(),
        ));
        return;
    };

    // Wait briefly if Hyprland just spawned HEADLESS-sidecar and hasn't advertised its name yet.
    let mut target_output = state.find_output(&output_name);
    for _ in 0..10 {
        if target_output.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(60));
        let _ = queue.roundtrip(&mut state);
        target_output = state.find_output(&output_name);
    }
    let Some(target_output) = target_output else {
        let known: Vec<String> = state.output_names.values().cloned().collect();
        let _ = init_tx.send(Err(format!(
            "Wayland output '{output_name}' not found (known: {known:?})"
        )));
        return;
    };

    info!(%output_name, target_fps, "Wayland screencopy capture started");
    let _ = init_tx.send(Ok(()));

    let min_interval = Duration::from_secs_f64(1.0 / target_fps as f64);
    let started = Instant::now();
    let mut slot: Option<ShmSlot> = None;
    let mut first_frame = true;

    while !stop.load(Ordering::Relaxed) {
        let loop_start = Instant::now();
        state.phase = FramePhase::AwaitingBufferInfo;
        state.pending_buf = None;
        state.y_invert = false;
        state.ready_ts = None;

        // overlay_cursor = 1 renders the Wayland cursor on the virtual display.
        let frame = screencopy.capture_output(1, &target_output, &qh, ());
        let got_buf = pump_until(
            &conn,
            &mut queue,
            &mut state,
            &stop,
            Duration::from_millis(500),
            |s| s.pending_buf.is_some() || s.phase == FramePhase::Failed,
        );
        if stop.load(Ordering::Relaxed) {
            frame.destroy();
            break;
        }
        match got_buf {
            Ok(true) if state.phase != FramePhase::Failed => {}
            Ok(_) => {
                frame.destroy();
                thread::sleep(Duration::from_millis(30));
                continue;
            }
            Err(e) => {
                warn!(error = %e, "Wayland capture buffer wait failed");
                frame.destroy();
                break;
            }
        }

        let Some(info) = state.pending_buf else {
            frame.destroy();
            continue;
        };

        let need_alloc = match &slot {
            Some(s) => {
                s.width != info.width
                    || s.height != info.height
                    || s.stride != info.stride
                    || s.wl_format != info.wl_format
            }
            None => true,
        };
        if need_alloc {
            slot = None;
            match alloc_shm_slot(&shm, &qh, info) {
                Ok(s) => {
                    debug!(
                        width = s.width,
                        height = s.height,
                        format = s.pixel_format.gst_format_name(),
                        "allocated Wayland SHM capture buffer"
                    );
                    slot = Some(s);
                }
                Err(e) => {
                    warn!(error = %e, "SHM buffer allocation failed");
                    frame.destroy();
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
            }
        }

        let Some(ref s) = slot else {
            frame.destroy();
            continue;
        };

        state.phase = FramePhase::AwaitingReady;
        // First frame captures immediately; subsequent frames wait for compositor damage
        // (with a 1-second timeout so an idle screen stays responsive to stop signals).
        if first_frame || frame.version() < 2 {
            frame.copy(&s.buffer);
        } else {
            frame.copy_with_damage(&s.buffer);
        }

        let ready = pump_until(
            &conn,
            &mut queue,
            &mut state,
            &stop,
            Duration::from_secs(1),
            |st| matches!(st.phase, FramePhase::Ready | FramePhase::Failed),
        );
        frame.destroy();

        if stop.load(Ordering::Relaxed) {
            break;
        }
        match ready {
            Ok(true) if state.phase == FramePhase::Ready => {
                first_frame = false;
                let pts_us = started.elapsed().as_micros() as u64;
                let data = s.mmap[..].to_vec();
                let captured = CapturedFrame {
                    width: s.width,
                    height: s.height,
                    stride: s.stride,
                    format: s.pixel_format,
                    y_invert: state.y_invert,
                    pts_us,
                    data,
                };
                match tx.try_send(captured) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        debug!("encoder busy, dropping stale captured frame");
                    }
                    Err(TrySendError::Disconnected(_)) => break,
                }
            }
            Ok(false) => {
                // Idle screen (no damage within 1s) — loop cleanly and wait again.
                continue;
            }
            Ok(true) => {
                // FramePhase::Failed (e.g. during resize) — retry shortly.
                first_frame = true;
                thread::sleep(Duration::from_millis(25));
                continue;
            }
            Err(e) => {
                warn!(error = %e, "Wayland screencopy loop error");
                break;
            }
        }

        let elapsed = loop_start.elapsed();
        if elapsed < min_interval {
            thread::sleep(min_interval - elapsed);
        }
    }

    debug!(%output_name, "Wayland screencopy thread exited");
}
