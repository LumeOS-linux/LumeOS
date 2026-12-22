//! The phone's screen in the window: a subsurface of its own under the
//! interface, which has a hole there. What the decoder gives is shown at once,
//! from its own thread, and the interface draws nothing for it.
//!
//! It is on the connection of the window (winit's), which has to be: a
//! subsurface and its parent belong to one client. The events of ours come on
//! a queue of our own, looked at when there is something to show.

use std::collections::HashMap;
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::{Arc, Mutex, PoisonError};

use cosmic::iced::window::raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use gstreamer as gst;
use gstreamer_allocators::DmaBufMemory;
use gstreamer_video as gst_video;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_compositor::WlCompositor,
    wl_region::WlRegion,
    wl_registry::WlRegistry,
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{Flags, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

/// XR24, what the decoder is asked for: it draws like any window's buffer.
pub const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const MOST_BUFFERS: usize = 32;
/// The modifier of a buffer whose layout only its driver knows.
const INVALID: u64 = (1 << 56) - 1;

#[derive(Default)]
struct State {
    /// The layouts of [`XRGB8888`] the compositor takes.
    modifiers: Vec<u64>,
    /// What the compositor may still be reading, by the buffer it knows it by.
    /// The last one is kept: it is on the screen.
    held: HashMap<ObjectId, gst::Sample>,
}

struct Inner {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    surface: WlSurface,
    subsurface: WlSubsurface,
    viewport: WpViewport,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    shm: WlShm,
    /// The buffers the decoder goes round with, by the inode of their dmabuf:
    /// no other has it as long as the compositor holds this one.
    known: HashMap<u64, WlBuffer>,
    size: (i32, i32),
    shown: bool,
    /// The window goes, and the connection with it: nothing is said anymore.
    closed: bool,
}

/// Shared by the decoder's thread and the interface's.
#[derive(Clone)]
pub struct Screen(Arc<Mutex<Inner>>);

impl std::fmt::Debug for Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Screen")
    }
}

/// How the pixels of a buffer lie.
pub struct Layout {
    pub width: i32,
    pub height: i32,
    /// `None`: they are in memory, for the CPU.
    pub modifier: Option<u64>,
}

impl Screen {
    /// Under the window `window` of `display`, at `position` in it.
    ///
    /// # Safety
    /// Both have to be the ones of a window that is there until [`Self::close`].
    pub unsafe fn new(
        display: RawDisplayHandle,
        window: RawWindowHandle,
        position: (i32, i32),
    ) -> Result<Screen, String> {
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) = (display, window) else {
            return Err("not a Wayland window".into());
        };
        // SAFETY: the caller's.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        // SAFETY: the caller's.
        let parent = unsafe { ObjectId::from_ptr(WlSurface::interface(), window.surface.as_ptr().cast()) };
        let parent = parent.and_then(|id| WlSurface::from_id(&conn, id)).map_err(|e| e.to_string())?;

        let missing = |e: wayland_client::globals::BindError| e.to_string();
        let compositor: WlCompositor = globals.bind(&qh, 4..=6, ()).map_err(missing)?;
        let subcompositor: WlSubcompositor = globals.bind(&qh, 1..=1, ()).map_err(missing)?;
        let viewporter: WpViewporter = globals.bind(&qh, 1..=1, ()).map_err(missing)?;
        let shm: WlShm = globals.bind(&qh, 1..=1, ()).map_err(missing)?;
        // Version 3 lists its formats as it is bound.
        let dmabuf: Option<ZwpLinuxDmabufV1> = globals.bind(&qh, 3..=3, ()).ok();

        let surface = compositor.create_surface(&qh, ());
        let subsurface = subcompositor.get_subsurface(&surface, &parent, &qh, ());
        subsurface.set_position(position.0, position.1);
        subsurface.place_below(&parent);
        // It is drawn when it is, not when the window next is.
        subsurface.set_desync();
        // What touches it touches the window.
        let nothing = compositor.create_region(&qh, ());
        surface.set_input_region(Some(&nothing));
        nothing.destroy();
        let everything = compositor.create_region(&qh, ());
        everything.add(0, 0, i32::MAX, i32::MAX);
        surface.set_opaque_region(Some(&everything));
        everything.destroy();
        let viewport = viewporter.get_viewport(&surface, &qh, ());

        let mut state = State::default();
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        log::debug!("layouts for the picture: {:x?}", state.modifiers);
        Ok(Screen(Arc::new(Mutex::new(Inner {
            conn,
            queue,
            state,
            surface,
            subsurface,
            viewport,
            dmabuf,
            shm,
            known: HashMap::new(),
            size: (1, 1),
            shown: false,
            closed: false,
        }))))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The layouts a buffer may have to be shown without a copy.
    pub fn modifiers(&self) -> Vec<u64> {
        self.lock().state.modifiers.clone()
    }

    /// How large it is in the window, in logical pixels.
    pub fn resize(&self, width: i32, height: i32) {
        let mut inner = self.lock();
        let size = (width.max(1), height.max(1));
        if inner.closed || inner.size == size {
            return;
        }
        inner.size = size;
        if inner.shown {
            inner.viewport.set_destination(size.0, size.1);
            inner.surface.commit();
            let _ = inner.conn.flush();
        }
    }

    /// Forgets the decoder's buffers: another one comes, or none.
    pub fn forget(&self) {
        self.lock().forget();
    }

    /// Before the window goes, whoever still has this.
    pub fn close(&self) {
        let mut inner = self.lock();
        if !std::mem::replace(&mut inner.closed, true) {
            inner.forget();
            inner.viewport.destroy();
            inner.subsurface.destroy();
            inner.surface.destroy();
            let _ = inner.conn.flush();
        }
    }

    /// Takes the picture away.
    pub fn hide(&self) {
        let mut inner = self.lock();
        if inner.closed {
            return;
        }
        inner.forget();
        if std::mem::take(&mut inner.shown) {
            inner.surface.attach(None, 0, 0);
            inner.surface.commit();
            let _ = inner.conn.flush();
        }
    }

    pub fn show(&self, sample: &gst::Sample, layout: &Layout) -> Result<(), String> {
        let mut inner = self.lock();
        let inner = &mut *inner;
        if inner.closed {
            return Ok(());
        }
        inner.queue.dispatch_pending(&mut inner.state).map_err(|e| e.to_string())?;
        let memory = sample.buffer().ok_or("a sample with nothing in it")?;
        let buffer = match layout.modifier {
            Some(modifier) => inner.gpu_buffer(memory, layout, modifier)?,
            None => inner.cpu_buffer(memory, layout)?,
        };
        if layout.modifier.is_some() {
            inner.state.held.insert(buffer.id(), sample.clone());
        }
        inner.surface.attach(Some(&buffer), 0, 0);
        inner.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        inner.viewport.set_destination(inner.size.0, inner.size.1);
        inner.surface.commit();
        inner.shown = true;
        inner.conn.flush().map_err(|e| e.to_string())
    }
}

/// Where the planes of a picture begin and how long their lines are.
fn planes(buffer: &gst::BufferRef) -> Result<Vec<(usize, i32)>, String> {
    let meta = buffer.meta::<gst_video::VideoMeta>().ok_or("a picture without its layout")?;
    Ok(meta.offset().iter().copied().zip(meta.stride().iter().copied()).collect())
}

impl Inner {
    fn forget(&mut self) {
        if self.closed && self.known.is_empty() {
            return;
        }
        for (_, buffer) in self.known.drain() {
            buffer.destroy();
        }
        // Destroyed ones are released no more. The one on the screen stays there.
        self.state.held.clear();
    }

    fn gpu_buffer(&mut self, buffer: &gst::BufferRef, layout: &Layout, modifier: u64) -> Result<WlBuffer, String> {
        let first = buffer.peek_memory(0).downcast_memory_ref::<DmaBufMemory>().ok_or("no dmabuf")?;
        // SAFETY: the sample keeps it open.
        let key = rustix::fs::fstat(unsafe { BorrowedFd::borrow_raw(first.fd()) }).map_err(|e| e.to_string())?.st_ino;
        if let Some(known) = self.known.get(&key) {
            return Ok(known.clone());
        }
        // A decoder goes round with a handful: one that does not is not to fill the GPU.
        if self.known.len() >= MOST_BUFFERS {
            self.forget();
        }
        let qh = self.queue.handle();
        let dmabuf = self.dmabuf.as_ref().ok_or("no linux-dmabuf")?;
        let params = dmabuf.create_params(&qh, ());
        for (plane, (offset, stride)) in planes(buffer)?.into_iter().enumerate() {
            let (range, skip) = buffer.find_memory(offset..offset + 1).ok_or("a plane nowhere")?;
            let memory = buffer.peek_memory(range.start);
            let fd = memory.downcast_memory_ref::<DmaBufMemory>().ok_or("a plane that is no dmabuf")?.fd();
            // SAFETY: the sample keeps it open; the request duplicates it.
            let fd = unsafe { BorrowedFd::borrow_raw(fd) };
            let start = (memory.offset() + skip) as u32;
            params.add(fd, plane as u32, start, stride as u32, (modifier >> 32) as u32, modifier as u32);
        }
        let made = params.create_immed(layout.width, layout.height, XRGB8888, Flags::empty(), &qh, ());
        params.destroy();
        self.known.insert(key, made.clone());
        Ok(made)
    }

    /// Copies it: what a decoder without a GPU gives.
    fn cpu_buffer(&mut self, buffer: &gst::BufferRef, layout: &Layout) -> Result<WlBuffer, String> {
        use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
        let qh = self.queue.handle();
        let stride = planes(buffer)
            .ok()
            .and_then(|p| p.first().map(|p| p.1))
            .unwrap_or(layout.width * 4);
        let size = stride as usize * layout.height as usize;
        let data = buffer.map_readable().map_err(|e| e.to_string())?;
        let data = data.get(..size).ok_or("a picture cut short")?;
        let failed = |e: rustix::io::Errno| e.to_string();
        let file = memfd_create(c"lume-mirror", MemfdFlags::CLOEXEC).map_err(failed)?;
        ftruncate(&file, size as u64).map_err(failed)?;
        let file = std::fs::File::from(file);
        std::os::unix::fs::FileExt::write_all_at(&file, data, 0).map_err(|e| e.to_string())?;
        let pool = self.shm.create_pool(file.as_fd(), size as i32, &qh, ());
        let made = pool.create_buffer(0, layout.width, layout.height, stride, wl_shm::Format::Xrgb8888, &qh, ());
        pool.destroy();
        Ok(made)
    }
}

impl Dispatch<WlBuffer, ()> for State {
    fn event(state: &mut Self, buffer: &WlBuffer, event: wl_buffer::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        // One in memory is made for each picture, and nobody else has it.
        if matches!(event, wl_buffer::Event::Release) && state.held.remove(&buffer.id()).is_none() {
            buffer.destroy();
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_dmabuf_v1::Event::Modifier { format, modifier_hi, modifier_lo } = event {
            let modifier = u64::from(modifier_hi) << 32 | u64::from(modifier_lo);
            if format == XRGB8888 && modifier != INVALID {
                state.modifiers.push(modifier);
            }
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlSubcompositor);
delegate_noop!(State: WlSubsurface);
delegate_noop!(State: WlRegion);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore ZwpLinuxBufferParamsV1);
