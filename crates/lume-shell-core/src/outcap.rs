// SPDX-License-Identifier: GPL-3.0-or-later
//! Whole outputs, captured once, in process: `ext-image-copy-capture-v1` with
//! `ext-output-image-capture-source-manager-v1` (what `lume-comp` offers).
//!
//! The screenshot selector freezes every output with this instead of one
//! `grim` per output: no process to start, no PPM written to the runtime dir
//! and read back, no decoding. The compositor copies each output into a
//! `memfd` buffer of ours, the bytes are put in RGBA order with an opaque
//! alpha right there (several threads, one pass), and that very mapping is
//! the image the selector shows and crops from ([`bytes::Bytes::from_owner`]).
//!
//! Every output is captured at once on one connection, made for the capture
//! and dropped after it: nothing stays open at rest.

use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

use bytes::Bytes;
use memmap2::MmapMut;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};

use crate::capture::ext_protocol::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};

/// One output as it was: `width × height` RGBA8, `stride = width * 4`, opaque.
pub struct OutputShot {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Bytes,
}

/// Byte order of a `wl_shm` format in memory, for the formats taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    /// `ABGR8888` / `XBGR8888`: R, G, B, A already.
    Rgba,
    /// `ARGB8888` / `XRGB8888`: B, G, R, A.
    Bgra,
}

fn order_of(format: wl_shm::Format) -> Option<(Order, u8)> {
    // Lower is better: no swap first, and the X formats (opaque by contract).
    match format {
        wl_shm::Format::Xbgr8888 => Some((Order::Rgba, 0)),
        wl_shm::Format::Abgr8888 => Some((Order::Rgba, 1)),
        wl_shm::Format::Xrgb8888 => Some((Order::Bgra, 2)),
        wl_shm::Format::Argb8888 => Some((Order::Bgra, 3)),
        _ => None,
    }
}

#[derive(Default)]
struct Out {
    output: Option<WlOutput>,
    global: u32,
    name: String,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    #[default]
    Asking,
    Told,
    Copying,
    Ready,
    Failed,
}

#[derive(Default)]
struct Grab {
    size: Option<(u32, u32)>,
    format: Option<(wl_shm::Format, Order, u8)>,
    step: Step,
    transform_normal: bool,
}

#[derive(Default)]
struct State {
    shm: Option<WlShm>,
    sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    copier: Option<ExtImageCopyCaptureManagerV1>,
    outputs: Vec<Out>,
    grabs: Vec<Grab>,
    synced: bool,
}

/// Captures the outputs called `names` (`wl_output.name`, the connector), in
/// that order. Blocking: run it off the UI thread. An error when the
/// compositor lacks the protocols, an output is gone, rotated, or did not
/// answer in `timeout`: the caller has another way. With `pointer` the
/// compositor draws it in, as it is there and then.
pub fn capture_outputs(names: &[String], pointer: bool, timeout: Duration) -> Result<Vec<OutputShot>, String> {
    let deadline = Instant::now() + timeout;
    let conn = Connection::connect_to_env().map_err(|e| format!("wayland: {e}"))?;
    let mut queue: EventQueue<State> = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = State::default();
    let _registry = conn.display().get_registry(&qh, ());
    // Globals, then each output's name.
    roundtrip(&mut queue, &conn, &mut state, deadline)?;
    roundtrip(&mut queue, &conn, &mut state, deadline)?;
    let (Some(shm), Some(sources), Some(copier)) = (state.shm.clone(), state.sources.clone(), state.copier.clone())
    else {
        return Err("no ext-image-copy-capture for outputs".into());
    };

    let options = if pointer { Options::PaintCursors } else { Options::None };
    let mut live = Vec::with_capacity(names.len());
    for (i, name) in names.iter().enumerate() {
        let Some(output) = state.outputs.iter().find(|o| &o.name == name).and_then(|o| o.output.clone()) else {
            destroy(&mut live);
            return Err(format!("no wl_output {name}"));
        };
        let source = sources.create_source(&output, &qh, ());
        let session = copier.create_session(&source, options, &qh, i);
        state.grabs.push(Grab::default());
        live.push(Live { source, session, frame: None, buffer: None, map: None });
    }

    while state.grabs.iter().any(|g| g.step == Step::Asking) {
        if !step(&mut queue, &conn, &mut state, deadline)? {
            destroy(&mut live);
            return Err("the compositor did not describe the buffers in time".into());
        }
    }

    for (i, l) in live.iter_mut().enumerate() {
        let g = &mut state.grabs[i];
        // Stopped while it was describing the buffers: nothing to copy into.
        if g.step != Step::Told {
            destroy(&mut live);
            return Err(format!("{}: the session stopped", names[i]));
        }
        let (Some((w, h)), Some((format, _, _))) = (g.size, g.format) else {
            destroy(&mut live);
            return Err(format!("{}: no usable shm format", names[i]));
        };
        let sizes = (w as usize).checked_mul(4).and_then(|stride| Some((stride, stride.checked_mul(h as usize)?)));
        let Some((Ok(len_i), Ok(w_i), Ok(h_i), Ok(s_i), len)) = sizes.map(|(stride, len)| {
            (i32::try_from(len), i32::try_from(w), i32::try_from(h), i32::try_from(stride), len)
        }) else {
            destroy(&mut live);
            return Err(format!("{}: {w}x{h} is too big", names[i]));
        };
        let (fd, map) = match shm_file(len) {
            Ok(file) => file,
            Err(e) => {
                destroy(&mut live);
                return Err(e);
            }
        };
        let pool = shm.create_pool(fd.as_fd(), len_i, &qh, ());
        let buffer = pool.create_buffer(0, w_i, h_i, s_i, format, &qh, ());
        pool.destroy();
        let frame = l.session.create_frame(&qh, i);
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, w_i, h_i);
        frame.capture();
        g.step = Step::Copying;
        g.transform_normal = true;
        l.frame = Some(frame);
        l.buffer = Some(buffer);
        l.map = Some(map);
    }

    while state.grabs.iter().any(|g| g.step == Step::Copying) {
        if !step(&mut queue, &conn, &mut state, deadline)? {
            destroy(&mut live);
            return Err("the compositor did not copy the outputs in time".into());
        }
    }
    let mut shots = Vec::with_capacity(names.len());
    for (i, mut l) in live.drain(..).enumerate() {
        let g = &state.grabs[i];
        let map = l.map.take();
        l.destroy();
        if g.step != Step::Ready {
            return Err(format!("{}: the copy failed", names[i]));
        }
        if !g.transform_normal {
            return Err(format!("{}: rotated, not handled here", names[i]));
        }
        let (Some((w, h)), Some((_, order, _)), Some(mut map)) = (g.size, g.format, map) else {
            return Err(format!("{}: no buffer", names[i]));
        };
        to_rgba(&mut map, order);
        shots.push(OutputShot { name: names[i].clone(), width: w, height: h, rgba: Bytes::from_owner(map) });
    }
    let _ = conn.flush();
    Ok(shots)
}

struct Live {
    source: ExtImageCaptureSourceV1,
    session: ExtImageCopyCaptureSessionV1,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    buffer: Option<WlBuffer>,
    map: Option<MmapMut>,
}

impl Live {
    fn destroy(&mut self) {
        if let Some(f) = self.frame.take() {
            f.destroy();
        }
        self.session.destroy();
        self.source.destroy();
        if let Some(b) = self.buffer.take() {
            b.destroy();
        }
    }
}

/// A private memfd of `len` bytes, mapped.
fn shm_file(len: usize) -> Result<(OwnedFd, MmapMut), String> {
    let fd = memfd_create("lume-shot", MemfdFlags::CLOEXEC).map_err(|e| format!("memfd: {e}"))?;
    ftruncate(&fd, len as u64).map_err(|e| format!("memfd: {e}"))?;
    // SAFETY: a private memfd of exactly `len` bytes, ours alone; the
    // compositor writes it only before `ready`, and nothing reads it
    // before that.
    let map = unsafe { MmapMut::map_mut(&fd) }.map_err(|e| format!("mmap: {e}"))?;
    Ok((fd, map))
}

fn destroy(live: &mut Vec<Live>) {
    for mut l in live.drain(..) {
        l.destroy();
    }
}

/// RGBA order and an opaque alpha, in place, over a few threads (a 4K output
/// is 33 MB: one pass at memory speed).
fn to_rgba(px: &mut [u8], order: Order) {
    fn run(chunk: &mut [u8], order: Order) {
        match order {
            Order::Rgba => {
                for p in chunk.chunks_exact_mut(4) {
                    p[3] = 255;
                }
            }
            Order::Bgra => {
                for p in chunk.chunks_exact_mut(4) {
                    p.swap(0, 2);
                    p[3] = 255;
                }
            }
        }
    }
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 4);
    if threads == 1 || px.len() < 1 << 20 {
        run(px, order);
        return;
    }
    let per = (px.len() / threads).div_ceil(4) * 4;
    std::thread::scope(|s| {
        for chunk in px.chunks_mut(per) {
            s.spawn(move || run(chunk, order));
        }
    });
}

fn roundtrip(queue: &mut EventQueue<State>, conn: &Connection, state: &mut State, deadline: Instant) -> Result<(), String> {
    state.synced = false;
    let _cb = conn.display().sync(&queue.handle(), ());
    while !state.synced {
        if !step(queue, conn, state, deadline)? {
            return Err("wayland: no answer".into());
        }
    }
    Ok(())
}

/// One read of the connection; `false` past the deadline.
fn step(queue: &mut EventQueue<State>, conn: &Connection, state: &mut State, deadline: Instant) -> Result<bool, String> {
    let err = |e: &dyn std::fmt::Display| format!("wayland: {e}");
    if queue.dispatch_pending(state).map_err(|e| err(&e))? > 0 {
        return Ok(true);
    }
    match conn.flush() {
        Ok(()) => {}
        Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        Err(e) => return Err(err(&e)),
    }
    let Some(guard) = queue.prepare_read() else {
        queue.dispatch_pending(state).map_err(|e| err(&e))?;
        return Ok(true);
    };
    loop {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { return Ok(false) };
        let fd = guard.connection_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN | PollFlags::ERR)];
        let ts = Timespec { tv_sec: left.as_secs() as _, tv_nsec: left.subsec_nanos() as _ };
        match poll(&mut fds, Some(&ts)) {
            Ok(0) => return Ok(false),
            Ok(_) => break,
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(err(&e)),
        }
    }
    match guard.read() {
        Ok(_) => {}
        Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        Err(e) => return Err(err(&e)),
    }
    queue.dispatch_pending(state).map_err(|e| err(&e))?;
    Ok(true)
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(state: &mut Self, registry: &WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            if interface == WlShm::interface().name && state.shm.is_none() {
                state.shm = Some(registry.bind(name, 1, qh, ()));
            } else if interface == ExtOutputImageCaptureSourceManagerV1::interface().name && state.sources.is_none() {
                state.sources = Some(registry.bind(name, 1, qh, ()));
            } else if interface == ExtImageCopyCaptureManagerV1::interface().name && state.copier.is_none() {
                state.copier = Some(registry.bind(name, 1, qh, ()));
            } else if interface == WlOutput::interface().name && version >= 4 {
                let output = registry.bind(name, 4, qh, name);
                state.outputs.push(Out { output: Some(output), global: name, name: String::new() });
            }
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(state: &mut Self, _: &WlOutput, event: wl_output::Event, global: &u32, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = event
            && let Some(o) = state.outputs.iter_mut().find(|o| o.global == *global)
        {
            o.name = name;
        }
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(state: &mut Self, _: &WlCallback, event: wl_callback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            state.synced = true;
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        i: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(g) = state.grabs.get_mut(*i) else { return };
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } if width > 0 && height > 0 => {
                g.size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format: WEnum::Value(format) } => {
                if let Some((order, rank)) = order_of(format)
                    && g.format.is_none_or(|(_, _, r)| rank < r)
                {
                    g.format = Some((format, order, rank));
                }
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                if g.step == Step::Asking {
                    g.step = Step::Told;
                }
            }
            ext_image_copy_capture_session_v1::Event::Stopped => g.step = Step::Failed,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        i: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(g) = state.grabs.get_mut(*i) else { return };
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform { transform } => {
                g.transform_normal = matches!(transform, WEnum::Value(wl_output::Transform::Normal));
            }
            ext_image_copy_capture_frame_v1::Event::Ready => {
                if g.step == Step::Copying {
                    g.step = Step::Ready;
                }
            }
            ext_image_copy_capture_frame_v1::Event::Failed { .. } => g.step = Step::Failed,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ignore ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ignore ExtImageCaptureSourceV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_is_swapped_and_every_alpha_made_opaque() {
        let mut px = vec![1, 2, 3, 0, 10, 20, 30, 7];
        to_rgba(&mut px, Order::Bgra);
        assert_eq!(px, [3, 2, 1, 255, 30, 20, 10, 255]);
        let mut px = vec![1, 2, 3, 0];
        to_rgba(&mut px, Order::Rgba);
        assert_eq!(px, [1, 2, 3, 255]);
    }

    #[test]
    fn a_big_buffer_split_over_threads_is_the_same_as_one_pass() {
        let mut big: Vec<u8> = (0..(3 << 20)).map(|i| (i % 251) as u8).collect();
        let mut one = big.clone();
        for p in one.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        to_rgba(&mut big, Order::Bgra);
        assert!(big == one);
    }

    #[test]
    fn the_formats_without_a_swap_come_first() {
        assert!(order_of(wl_shm::Format::Xbgr8888).unwrap().1 < order_of(wl_shm::Format::Argb8888).unwrap().1);
        assert_eq!(order_of(wl_shm::Format::Rgb565), None);
    }
}
