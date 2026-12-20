//! The shared-memory path of `ext_image_copy_capture_v1`, to prove the picture where there is no
//! VA-API (a test VM): the compositor copies each frame into a `wl_shm` buffer and the software
//! encoder (`x264enc`, through [`crate::encoder`]) takes it from there.
//!
//! CPU-bound and slower than the DMA-BUF path in [`crate::ext_capture`]: a proof of the whole
//! chain, never the normal path. Chosen by `LUME_SIDECAR_VIDEO=shm`.
//!
//! Like the DMA-BUF path, it keeps one capture session and waits in `poll()` for the compositor's
//! damage, so an idle screen costs nothing; the session is rebuilt when the buffer constraints
//! change (a resize) and given up when the compositor stops it.

use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use memmap2::MmapMut;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use tracing::{info, warn};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1, ext_output_image_capture_source_manager_v1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1, ext_image_copy_capture_manager_v1,
    ext_image_copy_capture_session_v1,
};

use crate::capture::{CapturedFrame, PixelFormat};

/// The 32-bit formats the encoder takes, best first, with their layout in memory
/// (`wl_shm` formats are little-endian: `Xrgb8888` is B, G, R, X in memory).
const FORMATS: [(wl_shm::Format, PixelFormat); 4] = [
    (wl_shm::Format::Xrgb8888, PixelFormat::Bgrx),
    (wl_shm::Format::Argb8888, PixelFormat::Bgra),
    (wl_shm::Format::Xbgr8888, PixelFormat::Rgbx),
    (wl_shm::Format::Abgr8888, PixelFormat::Rgba),
];

/// The first format of [`FORMATS`] that the session offers.
fn pick_format(offered: &[u32]) -> Option<(wl_shm::Format, PixelFormat)> {
    FORMATS.into_iter().find(|(f, _)| offered.contains(&u32::from(*f)))
}

#[derive(Default)]
struct State {
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    shm: Option<wl_shm::WlShm>,
    source_mgr: Option<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1>,
    copy_mgr: Option<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1>,
    width: u32,
    height: u32,
    shm_formats: Vec<u32>,
    constraints_done: bool,
    constraints_updated: bool,
    stopped: bool,
    ready: bool,
    failed: Option<u32>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global { name, interface, version } = event else { return };
        match interface.as_str() {
            "wl_output" => {
                let out = registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, state.outputs.len());
                state.outputs.push((out, None));
            }
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "ext_output_image_capture_source_manager_v1" => state.source_mgr = Some(registry.bind(name, 1, qh, ())),
            "ext_image_copy_capture_manager_v1" => state.copy_mgr = Some(registry.bind(name, 1, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, usize> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(entry) = state.outputs.get_mut(*idx)
        {
            entry.1 = Some(name);
        }
    }
}

impl Dispatch<ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        match event {
            Event::BufferSize { width, height } => {
                if state.constraints_done && (state.width, state.height) != (width, height) {
                    state.constraints_updated = true;
                }
                (state.width, state.height) = (width, height);
            }
            Event::ShmFormat { format } => {
                let code = match format {
                    WEnum::Value(f) => u32::from(f),
                    WEnum::Unknown(v) => v,
                };
                if !state.constraints_done {
                    state.shm_formats.push(code);
                }
            }
            Event::Done => state.constraints_done = true,
            Event::Stopped => state.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        match event {
            Event::Ready => state.ready = true,
            Event::Failed { reason } => {
                state.failed = Some(match reason {
                    WEnum::Value(r) => r as u32,
                    WEnum::Unknown(v) => v,
                })
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ext_image_capture_source_v1::ExtImageCaptureSourceV1);
delegate_noop!(State: ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1);

/// Single-slot latest-frame mailbox between SHM capture and the software encoder.
///
/// Unlike a bounded channel that drops the *newest* frame when full, this replaces an unconsumed
/// older frame with the latest one so the encoder always gets the freshest image and the final
/// frame before an idle period is never lost.
#[derive(Clone, Default)]
pub struct LatestFrameSlot {
    inner: Arc<(Mutex<Mailbox>, Condvar)>,
}

#[derive(Default)]
struct Mailbox {
    frame: Option<CapturedFrame>,
    woken: bool,
    closed: bool,
}

impl LatestFrameSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes `frame`, returning `Ok(true)` if an older unconsumed frame was replaced,
    /// `Ok(false)` if the slot was empty, or `Err(())` if closed.
    pub fn push(&self, frame: CapturedFrame) -> Result<bool, ()> {
        let (lock, cv) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(());
        }
        let replaced = guard.frame.replace(frame).is_some();
        cv.notify_one();
        Ok(replaced)
    }

    /// Waits up to `timeout` for the latest frame. Returns `Err(())` once closed and empty.
    pub fn take_timeout(&self, timeout: Duration) -> Result<Option<CapturedFrame>, ()> {
        let (lock, cv) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(frame) = guard.frame.take() {
            guard.woken = false;
            return Ok(Some(frame));
        }
        if guard.closed {
            return Err(());
        }
        if guard.woken {
            guard.woken = false;
            return Ok(None);
        }
        if timeout.is_zero() {
            return Ok(None);
        }
        let (mut guard, _) = cv
            .wait_timeout(guard, timeout)
            .unwrap_or_else(|e| e.into_inner());
        if let Some(frame) = guard.frame.take() {
            guard.woken = false;
            return Ok(Some(frame));
        }
        if guard.closed {
            Err(())
        } else {
            guard.woken = false;
            Ok(None)
        }
    }

    /// Wakes a blocked consumer early without publishing a frame (e.g. when a client
    /// requests an IDR keyframe while the screen is idle). Latches a pending wake flag
    /// so a `wake()` racing just ahead of `take_timeout()` is never lost.
    pub fn wake(&self) {
        let (lock, cv) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.woken = true;
        cv.notify_one();
    }

    pub fn close(&self) {
        let (lock, cv) = &*self.inner;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        cv.notify_all();
    }
}

/// Waits up to 100 ms for the compositor and dispatches what came. `false` when the connection broke.
fn pump(eq: &mut wayland_client::EventQueue<State>, state: &mut State) -> bool {
    if eq.dispatch_pending(state).is_err() {
        return false;
    }
    let Some(guard) = eq.prepare_read() else { return eq.dispatch_pending(state).is_ok() };
    let fd = guard.connection_fd();
    let mut pfd = [PollFd::new(&fd, PollFlags::IN)];
    match poll(&mut pfd, Some(&rustix::event::Timespec { tv_sec: 0, tv_nsec: 100_000_000 })) {
        Ok(n) if n > 0 => match guard.read() {
            Ok(_) => {}
            Err(wayland_client::backend::WaylandError::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {}
            Err(e) => {
                warn!(error = %e, "Sidecar SHM capture: Wayland read error");
                return false;
            }
        },
        Ok(_) => drop(guard),
        Err(e) if e == rustix::io::Errno::INTR => drop(guard),
        Err(e) => {
            drop(guard);
            warn!(error = %e, "Sidecar SHM capture: Wayland poll error");
            return false;
        }
    }
    eq.dispatch_pending(state).is_ok()
}

/// Captures `output_name` into shared memory and publishes the freshest frame into `frames`
/// until `stop` is set or the compositor stops the session.
pub fn run_ext_shm_blocking(
    output_name: String,
    frames: LatestFrameSlot,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    struct CloseOnDrop<'a>(&'a LatestFrameSlot);
    impl Drop for CloseOnDrop<'_> {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    let _close_guard = CloseOnDrop(&frames);

    crate::ext_capture::ensure_wayland_env();
    let conn = Connection::connect_to_env().map_err(|e| format!("Wayland connect failed: {e}"))?;
    let started = Instant::now();
    let mut missing = 0u32;
    let (mut sent, mut replaced) = (0u64, 0u64);

    while !stop.load(Ordering::Relaxed) {
        let mut eq = conn.new_event_queue::<State>();
        let qh = eq.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut state = State::default();
        eq.roundtrip(&mut state).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
        eq.roundtrip(&mut state).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
        let shm = state.shm.clone().ok_or("compositor has no wl_shm")?;
        let source_mgr = state.source_mgr.clone().ok_or("compositor has no ext_output_image_capture_source_manager_v1")?;
        let copy_mgr = state.copy_mgr.clone().ok_or("compositor has no ext_image_copy_capture_manager_v1")?;
        let Some(output) = state.outputs.iter().find(|(_, n)| n.as_deref() == Some(output_name.as_str())).map(|(o, _)| o.clone())
        else {
            // a virtual output made for this session can reach this connection a moment late
            missing += 1;
            if missing > 20 {
                return Err(format!("Wayland output '{output_name}' not found"));
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };

        let source = source_mgr.create_source(&output, &qh, ());
        let session = copy_mgr.create_session(&source, ext_image_copy_capture_manager_v1::Options::PaintCursors, &qh, ());
        let deadline = Instant::now() + Duration::from_secs(2);
        while !state.constraints_done && !state.stopped && Instant::now() < deadline {
            eq.roundtrip(&mut state).map_err(|e| format!("Wayland roundtrip failed: {e}"))?;
        }
        if state.stopped || !state.constraints_done || state.width == 0 || state.height == 0 {
            session.destroy();
            source.destroy();
            return Err(format!("the compositor gave no capture constraints for '{output_name}'"));
        }
        let Some((wl_format, format)) = pick_format(&state.shm_formats) else {
            session.destroy();
            source.destroy();
            return Err(format!("no 32-bit SHM format among {:?}", state.shm_formats));
        };
        let (width, height) = (state.width, state.height);
        let stride = width * 4;
        let size = (stride * height) as usize;
        let fd = memfd_create("lume-sidecar-shm", MemfdFlags::CLOEXEC).map_err(|e| format!("memfd_create: {e}"))?;
        ftruncate(&fd, size as u64).map_err(|e| format!("ftruncate: {e}"))?;
        let file = std::fs::File::from(fd);
        // SAFETY: the file is ours and stays alive with the map; the compositor only writes into it
        // between `capture` and `ready`, and it is read only after `ready`.
        let map = unsafe { MmapMut::map_mut(&file) }.map_err(|e| format!("mmap: {e}"))?;
        let pool = shm.create_pool(file.as_fd(), size as i32, &qh, ());
        let buffer = pool.create_buffer(0, width as i32, height as i32, stride as i32, wl_format, &qh, ());
        info!(output = %output_name, width, height, ?format, "Sidecar SHM capture (software proof path) active");

        while !stop.load(Ordering::Relaxed) && !state.stopped && !state.constraints_updated {
            (state.ready, state.failed) = (false, None);
            let frame = session.create_frame(&qh, ());
            frame.attach_buffer(&buffer);
            frame.damage_buffer(0, 0, width as i32, height as i32);
            frame.capture();
            if conn.flush().is_err() {
                state.stopped = true;
            }
            while !stop.load(Ordering::Relaxed) && !state.ready && state.failed.is_none() && !state.stopped && !state.constraints_updated {
                if !pump(&mut eq, &mut state) {
                    state.stopped = true;
                }
            }
            frame.destroy();
            if let Some(reason) = state.failed {
                // 0 unknown, 1 buffer constraints, 2 stopped: anything but a stop rebuilds the session
                if reason == 2 {
                    state.stopped = true;
                } else {
                    state.constraints_updated = true;
                }
                break;
            }
            if !state.ready {
                break;
            }
            let shot = CapturedFrame {
                width,
                height,
                stride,
                format,
                y_invert: false,
                pts_us: started.elapsed().as_micros() as u64,
                data: map[..size].to_vec(),
            };
            match frames.push(shot) {
                Ok(was_replaced) => {
                    sent += 1;
                    if was_replaced {
                        replaced += 1;
                    }
                    if sent == 1 {
                        info!(output = %output_name, width, height, "first SHM frame captured");
                    }
                }
                Err(()) => state.stopped = true,
            }
        }
        buffer.destroy();
        pool.destroy();
        session.destroy();
        source.destroy();
        let _ = conn.flush();
        if state.stopped {
            break;
        }
    }
    info!(sent, replaced, "Sidecar SHM capture ended");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_frame(pts_us: u64) -> CapturedFrame {
        CapturedFrame {
            width: 16,
            height: 16,
            stride: 64,
            format: PixelFormat::Bgrx,
            y_invert: false,
            pts_us,
            data: Vec::new(),
        }
    }

    #[test]
    fn the_encoder_gets_a_format_it_knows_or_none() {
        let code = |f: wl_shm::Format| u32::from(f);
        let both = [code(wl_shm::Format::Abgr8888), code(wl_shm::Format::Xrgb8888)];
        assert_eq!(pick_format(&both).map(|(_, p)| p), Some(PixelFormat::Bgrx));
        assert_eq!(pick_format(&[code(wl_shm::Format::Abgr8888)]).map(|(_, p)| p), Some(PixelFormat::Rgba));
        assert_eq!(pick_format(&[code(wl_shm::Format::Abgr2101010)]), None);
    }

    #[test]
    fn latest_frame_slot_keeps_newest_and_unblocks_on_close() {
        let slot = LatestFrameSlot::new();
        assert_eq!(slot.push(dummy_frame(1)), Ok(false));
        assert_eq!(slot.push(dummy_frame(2)), Ok(true));
        let got = slot.take_timeout(Duration::from_millis(5)).unwrap().unwrap();
        assert_eq!(got.pts_us, 2);
        assert!(slot.take_timeout(Duration::from_millis(1)).unwrap().is_none());
        slot.close();
        assert_eq!(slot.push(dummy_frame(3)), Err(()));
        assert!(slot.take_timeout(Duration::from_millis(5)).is_err());
    }

    #[test]
    fn latest_frame_slot_wakes_blocked_consumer_on_push() {
        let slot = LatestFrameSlot::new();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let slot_c = slot.clone();
        let bar_c = barrier.clone();

        let consumer = std::thread::spawn(move || {
            bar_c.wait();
            let res = slot_c.take_timeout(Duration::from_secs(1));
            (res, Instant::now())
        });

        barrier.wait();
        std::thread::sleep(Duration::from_millis(15));
        let pushed_at = Instant::now();
        assert_eq!(slot.push(dummy_frame(42)), Ok(false));

        let (res, woke_at) = consumer.join().unwrap();
        let frame = res.unwrap().unwrap();
        assert_eq!(frame.pts_us, 42);
        assert!(
            woke_at.saturating_duration_since(pushed_at) < Duration::from_millis(100),
            "consumer took too long after push: {:?}",
            woke_at.saturating_duration_since(pushed_at)
        );
    }

    #[test]
    fn latest_frame_slot_wakes_blocked_consumer_on_close() {
        let slot = LatestFrameSlot::new();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let slot_c = slot.clone();
        let bar_c = barrier.clone();

        let consumer = std::thread::spawn(move || {
            bar_c.wait();
            let res = slot_c.take_timeout(Duration::from_secs(1));
            (res, Instant::now())
        });

        barrier.wait();
        std::thread::sleep(Duration::from_millis(15));
        let closed_at = Instant::now();
        slot.close();

        let (res, woke_at) = consumer.join().unwrap();
        assert!(res.is_err());
        assert!(
            woke_at.saturating_duration_since(closed_at) < Duration::from_millis(100),
            "consumer took too long after close: {:?}",
            woke_at.saturating_duration_since(closed_at)
        );
    }

    #[test]
    fn latest_frame_slot_wakes_blocked_consumer_on_wake() {
        let slot = LatestFrameSlot::new();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let slot_c = slot.clone();
        let bar_c = barrier.clone();

        let consumer = std::thread::spawn(move || {
            bar_c.wait();
            let res = slot_c.take_timeout(Duration::from_secs(1));
            (res, Instant::now())
        });

        barrier.wait();
        std::thread::sleep(Duration::from_millis(15));
        let woken_at = Instant::now();
        slot.wake();

        let (res, done_at) = consumer.join().unwrap();
        assert!(res.unwrap().is_none());
        assert!(
            done_at.saturating_duration_since(woken_at) < Duration::from_millis(100),
            "consumer took too long after wake: {:?}",
            done_at.saturating_duration_since(woken_at)
        );

        // A wake() called before take_timeout() is latched rather than lost.
        slot.wake();
        let t0 = Instant::now();
        assert!(slot.take_timeout(Duration::from_secs(1)).unwrap().is_none());
        assert!(t0.elapsed() < Duration::from_millis(100));
    }
}
