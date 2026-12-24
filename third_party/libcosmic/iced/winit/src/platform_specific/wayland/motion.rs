//! lume: the client side of `lume_surface_motion_v1`.
//!
//! The requests are made on the thread that presents the windows, right before
//! the commit they belong to: a motion that comes with a frame reaches the
//! compositor together with that frame, never one commit early.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use cctk::sctk::compositor::CompositorState;
use cctk::sctk::reexports::client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::GlobalList,
    protocol::{wl_compositor::WlCompositor, wl_surface::WlSurface},
};
use iced_futures::futures::channel::oneshot;
use iced_runtime::core::{Rectangle, Size, window};
use iced_runtime::platform_specific::wayland::{
    Action, layer_surface,
    motion::{Curve, Look, Motion, Start},
    popup,
};

use crate::event_loop::state::SctkState;

#[allow(
    dead_code,
    missing_docs,
    missing_debug_implementations,
    non_camel_case_types,
    non_upper_case_globals,
    trivial_casts,
    unreachable_pub,
    unsafe_code,
    unused_imports,
    unused_qualifications,
    unused_results,
    unused_unsafe,
    unused_variables,
    clippy::all
)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!(
            "./protocols/lume-surface-motion-v1.xml"
        );
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!(
        "./protocols/lume-surface-motion-v1.xml"
    );
}

use protocol::lume_surface_motion_manager_v1::{
    self, LumeSurfaceMotionManagerV1,
};
use protocol::lume_surface_motion_v1;
/// A surface's motion object, at the version bound (`Proxy::version`).
pub(crate) use protocol::lume_surface_motion_v1::LumeSurfaceMotionV1;

struct Global {
    manager: LumeSurfaceMotionManagerV1,
    queue: QueueHandle<SctkState>,
    /// To make the regions of `set_material_region`. Only with version 2.
    compositor: Option<WlCompositor>,
}

/// The first version with `set_material_region`.
const MATERIAL_SINCE: u32 = 2;
/// The first version with `set_lens` (F73).
const LENS_SINCE: u32 = 3;

/// A lens as the program says it ([`iced_runtime::platform_specific::wayland::lens`]).
type Lens = iced_runtime::platform_specific::wayland::lens::Lens;

static GLOBAL: OnceLock<Option<Global>> = OnceLock::new();

/// Looks for the compositor's motion global. `LUME_SURFACE_MOTION=0` leaves
/// the motion to the programs, to compare both.
pub(crate) fn bind(globals: &GlobalList, queue: &QueueHandle<SctkState>) {
    let _ = GLOBAL.get_or_init(|| {
        if std::env::var_os("LUME_SURFACE_MOTION").is_some_and(|v| v == "0") {
            return None;
        }

        // The version the compositor has, up to the one known here: a
        // version 1 compositor is never sent a request of version 2.
        let manager: LumeSurfaceMotionManagerV1 =
            globals.bind(queue, 1..=LENS_SINCE, ()).ok()?;
        iced_runtime::platform_specific::wayland::lens::set_supported(
            manager.version() >= LENS_SINCE,
        );
        let compositor = (manager.version() >= MATERIAL_SINCE)
            .then(|| CompositorState::bind(globals, queue).ok())
            .flatten()
            .map(|state| state.wl_compositor().clone());

        Some(Global { manager, queue: queue.clone(), compositor })
    });
}

fn global() -> Option<&'static Global> {
    GLOBAL.get()?.as_ref()
}

pub(crate) fn is_supported() -> bool {
    global().is_some()
}

/// The compositor makes parts of surfaces lenses (F73).
pub(crate) fn is_lens_supported() -> bool {
    global().is_some_and(|global| global.manager.version() >= LENS_SINCE)
}

/// The compositor gives parts of surfaces the popups' material.
pub(crate) fn is_material_supported() -> bool {
    global().is_some_and(|global| global.compositor.is_some())
}

/// A material region as the protocol has it: logical px, rounded outwards so
/// that no edge of the card is left out. Empty rectangles are dropped.
pub(crate) fn material_rects(rectangles: &[Rectangle]) -> Vec<(i32, i32, i32, i32)> {
    rectangles
        .iter()
        .filter(|r| r.width > 0.0 && r.height > 0.0)
        .map(|r| {
            let (x0, y0) = (r.x.floor(), r.y.floor());
            let (x1, y1) = ((r.x + r.width).ceil(), (r.y + r.height).ceil());
            (x0 as i32, y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32)
        })
        .collect()
}

/// The transition under way and who waits for its end.
type Waiting = Arc<Mutex<Option<(u32, oneshot::Sender<()>)>>>;

#[derive(Debug)]
struct Object {
    surface: WlSurface,
    proxy: LumeSurfaceMotionV1,
    waiting: Waiting,
    serial: u32,
    /// The window of `surface` is closed, though it may still be there.
    closed: bool,
    /// The last committed pose sent the surface to opacity 0 (where the
    /// compositor omits its elements and may throttle frame callbacks).
    gone: bool,
    /// The material region the compositor has (or will with the next commit).
    material: Vec<(i32, i32, i32, i32)>,
    /// The lens the compositor has (or will with the next commit).
    lens: Option<Lens>,
}

impl Object {
    fn new(surface: &WlSurface) -> Option<Self> {
        let global = global()?;
        let waiting = Waiting::default();

        Some(Self {
            surface: surface.clone(),
            proxy: global.manager.get_surface_motion(
                surface,
                &global.queue,
                waiting.clone(),
            ),
            waiting,
            serial: 0,
            closed: false,
            gone: false,
            material: Vec::new(),
            lens: None,
        })
    }

    /// The object knows `set_lens` and has another lens.
    fn wants_lens(&self, lens: &Option<Lens>) -> bool {
        !self.closed && self.proxy.version() >= LENS_SINCE && self.lens != *lens
    }

    /// Sends the lens if it differs from what the compositor has, for the
    /// next commit. Returns `true` if it did.
    fn lens(&mut self, lens: Option<Lens>) -> bool {
        if !self.wants_lens(&lens) {
            return false;
        }
        match lens {
            Some(lens) => {
                let area = lens.area;
                let (x0, y0) = (area.x.floor(), area.y.floor());
                let (x1, y1) =
                    ((area.x + area.width).ceil(), (area.y + area.height).ceil());
                self.proxy.set_lens(
                    f64::from(lens.rect.x),
                    f64::from(lens.rect.y),
                    f64::from(lens.rect.width.max(0.0)),
                    f64::from(lens.rect.height.max(0.0)),
                    f64::from(lens.radius.max(0.0)),
                    x0 as i32,
                    y0 as i32,
                    (x1 - x0).max(0.0) as i32,
                    (y1 - y0).max(0.0) as i32,
                );
            }
            None => self.proxy.set_lens(0.0, 0.0, 0.0, 0.0, 0.0, 0, 0, 0, 0),
        }
        self.lens = lens;
        true
    }

    /// The object knows `set_material_region` and has another region.
    fn wants_material(&self, rects: &[(i32, i32, i32, i32)]) -> bool {
        !self.closed
            && self.proxy.version() >= MATERIAL_SINCE
            && self.material != rects
    }

    /// Sends the material region if it differs from what the compositor has,
    /// for the next commit. Returns `true` if it did.
    fn material(&mut self, rects: &[(i32, i32, i32, i32)]) -> bool {
        if !self.wants_material(rects) {
            return false;
        }
        let Some(global) = global() else {
            return false;
        };
        let Some(compositor) = &global.compositor else {
            return false;
        };

        if rects.is_empty() {
            self.proxy.set_material_region(None);
        } else {
            let region = compositor.create_region(&global.queue, ());
            for &(x, y, w, h) in rects {
                region.add(x, y, w, h);
            }
            self.proxy.set_material_region(Some(&region));
            region.destroy();
        }
        self.material = rects.to_vec();
        true
    }

    fn look(&self, look: &Look) {
        if let Some(opacity) = look.opacity {
            self.proxy.set_opacity(f64::from(opacity.clamp(0.0, 1.0)));
        }
        if let Some((scale, origin)) = look.scale {
            self.proxy.set_scale(
                f64::from(scale.max(0.01)),
                f64::from(origin.x),
                f64::from(origin.y),
            );
        }
        if let Some(offset) = look.offset {
            self.proxy
                .set_offset(f64::from(offset.x), f64::from(offset.y));
        }
    }

    /// Makes the requests of `motion`, for the next commit.
    fn send(&mut self, motion: &Motion, arrived: oneshot::Sender<()>) {
        if let Some(from) = &motion.from {
            // Without a transition: there at once.
            self.look(from);
            self.surface.commit();
        }
        self.look(&motion.to);

        if let Some(opacity) = motion.to.opacity {
            self.gone = opacity <= 0.0;
        }

        self.serial = self.serial.wrapping_add(1);

        // The one before is replaced: dropped, its sender tells so.
        *lock(&self.waiting) = Some((self.serial, arrived));

        self.proxy.set_transition(
            self.serial,
            u32::try_from(motion.duration.as_millis()).unwrap_or(u32::MAX),
            match motion.curve {
                Curve::Linear => lume_surface_motion_v1::Curve::Linear,
                Curve::OutQuad => lume_surface_motion_v1::Curve::OutQuad,
                Curve::InOutQuad => lume_surface_motion_v1::Curve::InOutQuad,
                Curve::Settle => lume_surface_motion_v1::Curve::Settle,
                Curve::Spring => lume_surface_motion_v1::Curve::Spring,
            },
        );
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The motion of one window. It may be asked for before the window exists.
#[derive(Debug, Default)]
pub(crate) struct Motions {
    object: Option<Object>,
    queued: Queue,
    /// The material region the program wants, sent with the next frame.
    material: Vec<(i32, i32, i32, i32)>,
    /// The lens the window drew last, sent with its frame.
    lens: Option<Lens>,
}

impl Motions {
    /// The window drew this lens. Returns `true` if it is to be sent. One
    /// that is not all numbers is none.
    pub(crate) fn set_lens(&mut self, lens: Option<Lens>) -> bool {
        self.lens = lens.filter(Lens::is_finite);
        self.lens_is_due()
    }

    fn lens_is_due(&self) -> bool {
        self.would_change(&self.lens)
    }

    /// `lens` is not what the compositor has of the window.
    fn would_change(&self, lens: &Option<Lens>) -> bool {
        match &self.object {
            Some(object) => object.wants_lens(lens),
            None => lens.is_some(),
        }
    }

    /// Commits this lens at once, with what is on screen.
    fn lens_now(&mut self, surface: &WlSurface, lens: Option<Lens>) {
        if self.is_closed(surface) {
            return;
        }
        self.lens = lens;
        if let Some(object) = self.object(surface)
            && object.lens(lens)
        {
            surface.commit();
        }
    }

    /// Takes a motion in. Returns `true` if [`Motions::commit_now`] is due,
    /// `false` if it goes with the next frame.
    pub(crate) fn push(
        &mut self,
        motion: Motion,
        arrived: oneshot::Sender<()>,
    ) -> bool {
        self.queued.push(motion, arrived)
    }

    /// The program wants this material region. Returns `true` if a frame is
    /// needed to send it.
    pub(crate) fn set_material(&mut self, rects: Vec<(i32, i32, i32, i32)>) -> bool {
        self.material = rects;
        self.material_is_due()
    }

    fn material_is_due(&self) -> bool {
        match &self.object {
            Some(object) => object.wants_material(&self.material),
            None => !self.material.is_empty(),
        }
    }

    /// Something is to go with the next frame.
    #[cfg(test)]
    fn is_due(&self) -> bool {
        !self.queued.is_empty() || self.material_is_due() || self.lens_is_due()
    }

    /// The surface's last committed motion left it at opacity 0.
    pub(crate) fn was_gone(&self) -> bool {
        self.object
            .as_ref()
            .is_some_and(|object| !object.closed && object.gone)
    }

    /// The window is not there. Returns `true` if what is still to be sent is
    /// for one to come.
    pub(crate) fn outlive_window(&mut self) -> bool {
        let closed = self.object.take().is_none_or(|object| object.closed);
        if !closed {
            // The part was of the window that is gone.
            self.material.clear();
            self.lens = None;
        }
        closed
            && (!self.queued.is_empty()
                || !self.material.is_empty()
                || self.lens.is_some())
    }

    /// What is asked for now is for the window that comes after this one.
    fn is_closed(&self, surface: &WlSurface) -> bool {
        self.object
            .as_ref()
            .is_some_and(|object| object.closed && object.surface == *surface)
    }

    /// Commits what does not wait for a frame, with what is on screen.
    pub(crate) fn commit_now(&mut self, surface: &WlSurface) {
        if self.is_closed(surface) {
            return;
        }

        for (motion, arrived) in self.queued.take_now() {
            if let Some(object) = self.object(surface) {
                object.send(&motion, arrived);
                surface.commit();
            }
        }
    }

    /// Makes the requests that go with a frame of this logical size. The
    /// caller commits it.
    pub(crate) fn before_frame(&mut self, surface: &WlSurface, size: Size) {
        if self.is_closed(surface) {
            return;
        }

        if !self.queued.is_empty() {
            self.commit_now(surface);

            if let Some((motion, arrived)) = self.queued.take_with_frame(size)
                && let Some(object) = self.object(surface)
            {
                object.send(&motion, arrived);
            }
        }

        // Not on a parked surface: its state is for the real content.
        if size.width >= 2.0 && size.height >= 2.0 {
            self.frame_state(surface);
        }
    }

    /// What the surface's frame carries besides a motion, each sent only when
    /// it changed: the material region. Another request of the same object
    /// that goes with every frame belongs here.
    fn frame_state(&mut self, surface: &WlSurface) {
        if self.material_is_due() {
            let material = std::mem::take(&mut self.material);
            if let Some(object) = self.object(surface) {
                let _ = object.material(&material);
            }
            self.material = material;
        }
        if self.lens_is_due() {
            let lens = self.lens;
            if let Some(object) = self.object(surface) {
                let _ = object.lens(lens);
            }
        }
    }

    /// The surface's motion object, made if need be, at the version bound:
    /// None without the compositor's global or once its window is closed.
    #[allow(dead_code)] // For the requests of the frame to come (F73).
    pub(crate) fn proxy(
        &mut self,
        surface: &WlSurface,
    ) -> Option<&LumeSurfaceMotionV1> {
        if self.is_closed(surface) {
            return None;
        }
        self.object(surface).map(|object| &object.proxy)
    }

    fn object(&mut self, surface: &WlSurface) -> Option<&mut Object> {
        if self.object.as_ref().is_none_or(|o| o.surface != *surface) {
            self.object = Object::new(surface);
        }
        self.object.as_mut()
    }
}

/// A lens that goes from one window to another in one go
/// ([`iced_runtime::platform_specific::wayland::lens::trade`]). Two surfaces
/// have no frame in common, but both commits are written one after the other,
/// with the buffers they have, for the compositor to read together.
#[derive(Debug, Default)]
pub(crate) struct Trade {
    sides: Vec<Side>,
}

#[derive(Debug)]
struct Side {
    id: window::Id,
    lens: Option<Lens>,
    /// Known once its frame is about to be committed.
    surface: Option<WlSurface>,
}

impl Trade {
    /// Takes in what a window said as it was drawn. `true` if it waits for the
    /// other one; otherwise it goes with its own frame, as any.
    pub(crate) fn said(
        &mut self,
        motions: &mut Motions,
        drawn: &iced_runtime::platform_specific::wayland::lens::Drawn,
    ) -> bool {
        let before = self.sides.iter().position(|side| side.id == drawn.id);
        let lens = drawn.lens.filter(Lens::is_finite);

        if !drawn.trades || !motions.would_change(&lens) {
            if let Some(before) = before {
                _ = self.sides.remove(before);
            }
            return false;
        }

        match before {
            Some(before) => self.sides[before].lens = lens,
            None => self.sides.push(Side { id: drawn.id, lens, surface: None }),
        }
        true
    }

    /// The window is gone: the other one's goes by itself.
    pub(crate) fn forget(&mut self, id: window::Id) {
        self.sides.retain(|side| side.id != id);
    }

    /// The frame of `id` is about to be committed. Once there is a side that
    /// takes a lens and one that gives one up, commits both. `true` if it did.
    pub(crate) fn before_frame(
        &mut self,
        motions: &mut HashMap<window::Id, Motions>,
        id: window::Id,
        surface: &WlSurface,
        size: Size,
    ) -> bool {
        let Some(side) = self.sides.iter_mut().find(|side| side.id == id)
        else {
            return false;
        };
        if size.width < 2.0 || size.height < 2.0 {
            return false;
        }
        side.surface = Some(surface.clone());

        let ready = |takes: bool| {
            self.sides.iter().position(|side| {
                side.surface.is_some() && side.lens.is_some() == takes
            })
        };
        let (Some(takes), Some(gives)) = (ready(true), ready(false)) else {
            return false;
        };

        // The one that takes it first: read apart, there would be two for a
        // moment, and not none.
        for side in [&self.sides[takes], &self.sides[gives]] {
            if let Some(motions) = motions.get_mut(&side.id)
                && let Some(surface) = &side.surface
            {
                motions.lens_now(surface, side.lens);
            }
        }
        self.sides.clear();
        true
    }
}

/// The motion object of the window `id`, whose surface is `surface`, made if
/// need be (see [`Motions::proxy`]).
#[allow(dead_code)] // For the requests of the frame to come (F73).
pub(crate) fn proxy_of<'a>(
    motions: &'a mut HashMap<window::Id, Motions>,
    id: window::Id,
    surface: &WlSurface,
) -> Option<&'a LumeSurfaceMotionV1> {
    motions.entry(id).or_default().proxy(surface)
}

/// The popup or the layer surface that `action` closes.
pub(crate) fn closes(action: &Action) -> Option<window::Id> {
    match action {
        Action::LayerSurface(layer_surface::Action::Destroy(id))
        | Action::Popup(popup::Action::Destroy { id }) => Some(*id),
        _ => None,
    }
}

/// Lets go of what a window that the program closes did not send yet, and
/// tells who waits for its end. What is asked for from here on is for the next
/// window with the same id.
///
/// A motion the compositor knows is left for after the window is gone: without
/// it the surface would be back as it was, at once.
pub(crate) fn window_closed(
    motions: &mut HashMap<window::Id, Motions>,
    id: window::Id,
) {
    let Some(Motions { object, queued, material, lens }) = motions.get_mut(&id)
    else {
        return;
    };

    if let Some(object) = object {
        object.closed = true;
        *queued = Queue::default();
        material.clear();
        *lens = None;
    } else {
        _ = motions.remove(&id);
    }
}

/// The same for a window that goes without the program asking for it: the
/// compositor closes it, or another one takes it along. The program hears of it
/// after this, so what it asked for was for this window, unless it had closed
/// it as well.
pub(crate) fn window_taken(
    motions: &mut HashMap<window::Id, Motions>,
    id: window::Id,
    surface: &WlSurface,
) {
    if motions.get(&id).is_some_and(|it| !it.is_closed(surface)) {
        window_closed(motions, id);
    }
}

/// What was asked for and not sent yet: first the motions that apply at once
/// (more than one only before the window exists), then the one that goes with
/// a frame.
#[derive(Debug, Default)]
struct Queue {
    now: Vec<(Motion, oneshot::Sender<()>)>,
    with_frame: Option<(Motion, oneshot::Sender<()>)>,
}

impl Queue {
    fn push(&mut self, motion: Motion, arrived: oneshot::Sender<()>) -> bool {
        match motion.start {
            Start::Now => {
                // Asked for later, so it wins over what still waits.
                self.with_frame = None;
                self.now.push((motion, arrived));
                true
            }
            Start::WithFrame => {
                self.with_frame = Some((motion, arrived));
                false
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.now.is_empty() && self.with_frame.is_none()
    }

    fn take_now(&mut self) -> Vec<(Motion, oneshot::Sender<()>)> {
        std::mem::take(&mut self.now)
    }

    fn take_with_frame(
        &mut self,
        size: Size,
    ) -> Option<(Motion, oneshot::Sender<()>)> {
        // Parked surfaces are 1 x 1.
        if size.width < 2.0 || size.height < 2.0 {
            return None;
        }
        self.with_frame.take()
    }
}

impl Dispatch<LumeSurfaceMotionManagerV1, ()> for SctkState {
    fn event(
        _state: &mut Self,
        _proxy: &LumeSurfaceMotionManagerV1,
        _event: lume_surface_motion_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<LumeSurfaceMotionV1, Waiting> for SctkState {
    fn event(
        _state: &mut Self,
        _proxy: &LumeSurfaceMotionV1,
        event: lume_surface_motion_v1::Event,
        waiting: &Waiting,
        _conn: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        let lume_surface_motion_v1::Event::Done { serial } = event;
        let mut waiting = lock(waiting);

        // A replaced motion's end is not the end of the one under way.
        if waiting.as_ref().is_some_and(|(current, _)| *current == serial)
            && let Some((_, arrived)) = waiting.take()
        {
            let _ = arrived.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::platform_specific::PlatformSpecific;
    use cctk::sctk::reexports::client::{
        delegate_noop,
        protocol::{wl_compositor::WlCompositor, wl_registry::WlRegistry},
    };
    use std::os::unix::net::UnixStream;

    const OPEN: Size = Size::new(300.0, 200.0);
    const PARKED: Size = Size::new(1.0, 1.0);

    const GONE: Look = Look::new().opacity(0.0);
    const SHOWN: Look = Look::new().opacity(1.0);

    fn ask(queue: &mut Queue, motion: Motion) -> (bool, oneshot::Receiver<()>) {
        let (sender, receiver) = oneshot::channel();
        (queue.push(motion, sender), receiver)
    }

    #[test]
    fn an_entrance_waits_for_the_real_frame() {
        let mut queue = Queue::default();
        let (now, _shown) =
            ask(&mut queue, Motion::to(SHOWN).from(GONE).with_frame());
        assert!(!now);

        assert!(queue.take_now().is_empty());
        assert!(queue.take_with_frame(PARKED).is_none());
        let (motion, _) = queue.take_with_frame(OPEN).expect("the entrance");
        assert_eq!(motion.to.opacity, Some(1.0));
        assert!(queue.is_empty());
    }

    struct Program;

    delegate_noop!(Program: ignore WlRegistry);
    delegate_noop!(Program: ignore WlCompositor);
    delegate_noop!(Program: ignore WlSurface);
    delegate_noop!(Program: ignore LumeSurfaceMotionManagerV1);

    impl Dispatch<LumeSurfaceMotionV1, Waiting> for Program {
        fn event(
            _: &mut Self,
            _: &LumeSurfaceMotionV1,
            _: lume_surface_motion_v1::Event,
            _: &Waiting,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    /// The motion of a window that was shown, with nobody at the other end of
    /// the socket.
    fn shown() -> (Motions, WlSurface, (Connection, UnixStream)) {
        shown_at(1)
    }

    /// The same, the manager bound at `version`.
    fn shown_at(version: u32) -> (Motions, WlSurface, (Connection, UnixStream)) {
        let (program, compositor) = UnixStream::pair().unwrap();
        let connection = Connection::from_socket(program).unwrap();
        let queue = connection.new_event_queue::<Program>().handle();
        let registry = connection.display().get_registry(&queue, ());
        let surface = registry
            .bind::<WlCompositor, _, _>(1, 4, &queue, ())
            .create_surface(&queue, ());
        let manager: LumeSurfaceMotionManagerV1 =
            registry.bind(2, version, &queue, ());
        let waiting = Waiting::default();

        let motions = Motions {
            object: Some(Object {
                surface: surface.clone(),
                proxy: manager.get_surface_motion(
                    &surface,
                    &queue,
                    waiting.clone(),
                ),
                waiting,
                serial: 0,
                closed: false,
                gone: false,
                material: Vec::new(),
                lens: None,
            }),
            queued: Queue::default(),
            material: Vec::new(),
            lens: None,
        };
        (motions, surface, (connection, compositor))
    }

    fn enter(motions: &mut Motions) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        assert!(
            !motions.push(Motion::to(SHOWN).from(GONE).with_frame(), sender)
        );
        receiver
    }

    fn close(platform: &mut PlatformSpecific, id: window::Id) {
        platform.send_action(iced_runtime::platform_specific::Action::Wayland(
            Action::LayerSurface(layer_surface::Action::Destroy(id)),
        ));
    }

    #[test]
    fn a_window_closed_before_it_is_shown_leaves_no_motion() {
        let (closed, coming) = (window::Id::unique(), window::Id::unique());
        let mut platform = PlatformSpecific::default();
        let motions = &mut platform.wayland.motions;
        let mut never = enter(motions.entry(closed).or_default());
        let mut later = enter(motions.entry(coming).or_default());

        close(&mut platform, closed);

        assert!(!platform.wayland.motions.contains_key(&closed));
        assert!(never.try_recv().is_err(), "who waits is told");

        platform.retain_subsurfaces(|_| false);
        assert_eq!(later.try_recv(), Ok(None), "its window is to come");
    }

    #[test]
    fn the_next_window_with_the_same_id_keeps_its_entrance() {
        let id = window::Id::unique();
        let mut platform = PlatformSpecific::default();
        let (motions, surface, _wire) = shown();
        _ = platform.wayland.motions.insert(id, motions);
        let of = |platform: &mut PlatformSpecific| {
            enter(platform.wayland.motions.get_mut(&id).unwrap())
        };

        let mut late = of(&mut platform);
        close(&mut platform, id);
        assert!(late.try_recv().is_err(), "it will never be sent");

        let mut entrance = of(&mut platform);
        let motions = platform.wayland.motions.get_mut(&id).unwrap();
        assert!(motions.object.is_some(), "still on its way out");

        // A frame of the closed one, already under way.
        motions.before_frame(&surface, OPEN);
        assert_eq!(entrance.try_recv(), Ok(None));

        platform.retain_subsurfaces(|_| false);
        assert!(platform.wayland.motions[&id].object.is_none());
        assert_eq!(entrance.try_recv(), Ok(None));
        assert!(platform.wayland.motions[&id].queued.with_frame.is_some());
    }

    #[test]
    fn a_window_the_compositor_closes_takes_its_motion_along() {
        let (unseen, seen) = (window::Id::unique(), window::Id::unique());
        let mut platform = PlatformSpecific::default();
        let (motions, surface, _wire) = shown();
        _ = platform.wayland.motions.insert(seen, motions);
        _ = platform.wayland.motions.insert(unseen, Motions::default());
        let enter = |platform: &mut PlatformSpecific, id| {
            enter(platform.wayland.motions.get_mut(&id).unwrap())
        };
        let mut never = enter(&mut platform, unseen);
        let mut late = enter(&mut platform, seen);

        for id in [unseen, seen] {
            window_taken(&mut platform.wayland.motions, id, &surface);
        }
        assert!(never.try_recv().is_err(), "who waits is told");
        assert!(late.try_recv().is_err(), "who waits is told");

        // The program hears of it and opens another one at once.
        let mut entrance = enter(&mut platform, seen);
        platform.retain_subsurfaces(|_| false);

        assert!(!platform.wayland.motions.contains_key(&unseen));
        assert_eq!(entrance.try_recv(), Ok(None), "its window is to come");
        assert!(platform.wayland.motions[&seen].object.is_none());
    }

    #[test]
    fn a_window_closed_by_both_sides_leaves_the_next_one_alone() {
        let id = window::Id::unique();
        let mut platform = PlatformSpecific::default();
        let (motions, surface, _wire) = shown();
        _ = platform.wayland.motions.insert(id, motions);

        close(&mut platform, id);
        let motions = &mut platform.wayland.motions;
        let mut entrance = enter(motions.get_mut(&id).unwrap());
        window_taken(motions, id, &surface);

        assert_eq!(entrance.try_recv(), Ok(None));
    }

    #[test]
    fn closing_before_the_first_frame_cancels_the_entrance() {
        let mut queue = Queue::default();
        let (_, mut shown) = ask(&mut queue, Motion::to(SHOWN).with_frame());
        let (now, mut gone) = ask(&mut queue, Motion::to(GONE));

        assert!(now);
        assert!(shown.try_recv().is_err(), "the entrance never arrives");
        assert_eq!(gone.try_recv(), Ok(None), "the exit is still waited for");
        assert!(queue.take_with_frame(OPEN).is_none());
        assert_eq!(queue.take_now().len(), 1);
    }

    #[test]
    fn a_material_region_is_rounded_outwards() {
        let rects = material_rects(&[
            Rectangle::new(
                iced_runtime::core::Point::new(10.4, 20.6),
                Size::new(100.2, 30.0),
            ),
            Rectangle::new(iced_runtime::core::Point::ORIGIN, Size::ZERO),
        ]);
        assert_eq!(rects, vec![(10, 20, 101, 31)]);
    }

    #[test]
    fn a_version_1_compositor_is_never_sent_a_material_region() {
        let (mut motions, surface, _wire) = shown();
        assert_eq!(motions.object.as_ref().unwrap().proxy.version(), 1);

        assert!(!motions.set_material(vec![(0, 0, 10, 10)]));
        assert!(!motions.is_due(), "nothing waits for a frame");
        motions.before_frame(&surface, OPEN);
        assert!(motions.object.as_ref().unwrap().material.is_empty());
    }

    #[test]
    fn a_closed_window_takes_its_material_region_along() {
        let id = window::Id::unique();
        let mut platform = PlatformSpecific::default();
        let mut motions = Motions::default();
        assert!(motions.set_material(vec![(0, 0, 10, 10)]), "for its window");
        assert!(!motions.set_material(Vec::new()), "none: nothing to send");
        assert!(motions.set_material(vec![(0, 0, 10, 10)]));
        _ = platform.wayland.motions.insert(id, motions);

        let (shown, surface, _wire) = shown();
        let motions = platform.wayland.motions.get_mut(&id).unwrap();
        motions.object = shown.object;
        close(&mut platform, id);

        let motions = platform.wayland.motions.get_mut(&id).unwrap();
        assert!(motions.material.is_empty());
        assert!(!motions.is_due());
        motions.before_frame(&surface, OPEN);
    }

    #[test]
    fn parking_at_zero_opacity_marks_the_surface_gone_until_shown_again() {
        let (mut motions, surface, _wire) = shown();
        assert!(!motions.was_gone());

        let (tx, _rx) = oneshot::channel();
        assert!(motions.push(Motion::to(GONE), tx));
        motions.commit_now(&surface);
        assert!(motions.was_gone());

        let (tx, _rx) = oneshot::channel();
        assert!(!motions.push(Motion::to(SHOWN).with_frame(), tx));
        assert!(motions.was_gone(), "still gone until the waking frame commits");
        motions.before_frame(&surface, OPEN);
        assert!(!motions.was_gone());
    }

    fn lens(x: f32) -> Lens {
        Lens {
            area: Rectangle::new(
                iced_runtime::core::Point::ORIGIN,
                Size::new(568.0, 552.0),
            ),
            rect: Rectangle::new(
                iced_runtime::core::Point::new(x, 0.0),
                Size::new(220.0, 30.0),
            ),
            radius: 15.0,
        }
    }

    /// What the compositor was last sent.
    fn sent(motions: &Motions) -> Option<Lens> {
        motions.object.as_ref().unwrap().lens
    }

    #[test]
    fn a_version_2_compositor_is_never_sent_a_lens() {
        let (mut motions, surface, _wire) = shown_at(2);
        assert!(!motions.set_lens(Some(lens(10.0))));
        assert!(!motions.is_due(), "nothing waits for a frame");
        motions.before_frame(&surface, OPEN);
        assert_eq!(sent(&motions), None);
    }

    #[test]
    fn a_lens_is_sent_once_and_none_takes_it_away() {
        let (mut motions, surface, _wire) = shown_at(3);
        assert!(motions.set_lens(Some(lens(10.0))));
        motions.before_frame(&surface, OPEN);
        assert_eq!(sent(&motions), Some(lens(10.0)));

        // Drawn again where it is: nothing to send, frame after frame.
        for _ in 0..3 {
            assert!(!motions.set_lens(Some(lens(10.0))));
            assert!(!motions.is_due());
            motions.before_frame(&surface, OPEN);
        }
        assert!(motions.set_lens(Some(lens(11.5))), "it moved");
        motions.before_frame(&surface, OPEN);
        assert_eq!(sent(&motions), Some(lens(11.5)));

        assert!(motions.set_lens(None));
        motions.before_frame(&surface, OPEN);
        assert_eq!(sent(&motions), None);
        assert!(!motions.set_lens(None));
    }

    #[test]
    fn a_lens_goes_from_one_window_to_another_at_once() {
        let drawn = |id, lens, trades| {
            iced_runtime::platform_specific::wayland::lens::Drawn { id, lens, trades }
        };
        let (from, to) = (window::Id::unique(), window::Id::unique());
        let (mut one, one_surface, _wire) = shown_at(3);
        let (two, two_surface, _wire) = shown_at(3);
        assert!(one.set_lens(Some(lens(10.0))));
        one.before_frame(&one_surface, OPEN);
        let mut motions = HashMap::from([(from, one), (to, two)]);
        let mut trade = Trade::default();

        // The one that takes it is drawn first, a frame or two: it waits.
        for _ in 0..2 {
            let said = drawn(to, Some(lens(4.0)), true);
            assert!(trade.said(motions.get_mut(&to).unwrap(), &said));
            motions.get_mut(&to).unwrap().before_frame(&two_surface, OPEN);
            assert!(!trade.before_frame(&mut motions, to, &two_surface, OPEN));
            assert_eq!(sent(&motions[&to]), None);
        }
        assert!(trade.said(motions.get_mut(&from).unwrap(), &drawn(from, None, true)));
        motions.get_mut(&from).unwrap().before_frame(&one_surface, OPEN);
        assert_eq!(sent(&motions[&from]), Some(lens(10.0)), "still there");
        assert!(trade.before_frame(&mut motions, from, &one_surface, OPEN));
        assert_eq!((sent(&motions[&from]), sent(&motions[&to])), (None, Some(lens(4.0))));
        // Said again, it is what each has.
        assert!(!trade.said(motions.get_mut(&to).unwrap(), &drawn(to, Some(lens(4.0)), true)));
        assert!(!trade.said(motions.get_mut(&from).unwrap(), &drawn(from, None, true)));

        // With no other one, not to be waited for any more: by itself.
        assert!(trade.said(motions.get_mut(&to).unwrap(), &drawn(to, None, true)));
        assert!(!trade.said(motions.get_mut(&to).unwrap(), &drawn(to, None, false)));
        assert!(!trade.before_frame(&mut motions, to, &two_surface, OPEN));
        assert!(motions.get_mut(&to).unwrap().set_lens(None));
    }

    #[test]
    fn a_window_that_goes_leaves_nobody_waiting_for_its_lens() {
        let drawn = |id, lens, trades| {
            iced_runtime::platform_specific::wayland::lens::Drawn { id, lens, trades }
        };
        let (gone, stays) = (window::Id::unique(), window::Id::unique());
        let (mut one, one_surface, _wire) = shown_at(3);
        let (two, two_surface, _wire) = shown_at(3);
        assert!(one.set_lens(Some(lens(10.0))));
        one.before_frame(&one_surface, OPEN);
        let mut motions = HashMap::from([(gone, one), (stays, two)]);
        let mut trade = Trade::default();

        // One waits, the other said its part, and is closed before its frame.
        assert!(trade.said(motions.get_mut(&stays).unwrap(), &drawn(stays, Some(lens(4.0)), true)));
        assert!(!trade.before_frame(&mut motions, stays, &two_surface, OPEN));
        assert!(trade.said(motions.get_mut(&gone).unwrap(), &drawn(gone, None, true)));
        trade.forget(gone);
        _ = motions.remove(&gone);

        // On its next frame, with no trade, the one that stays has its lens.
        let two = motions.get_mut(&stays).unwrap();
        assert!(!trade.said(two, &drawn(stays, Some(lens(4.0)), false)));
        assert!(two.set_lens(Some(lens(4.0))));
        two.before_frame(&two_surface, OPEN);
        assert_eq!(sent(two), Some(lens(4.0)));
        assert!(!trade.before_frame(&mut motions, stays, &two_surface, OPEN));
        assert!(trade.sides.is_empty());
    }

    #[test]
    fn a_lens_that_is_not_all_numbers_is_none() {
        let (mut motions, surface, _wire) = shown_at(3);
        let mut broken = lens(10.0);
        broken.rect.width = f32::NAN;
        assert!(!motions.set_lens(Some(broken)), "nothing to send");
        broken = lens(10.0);
        broken.radius = f32::INFINITY;
        assert!(!motions.set_lens(Some(broken)));
        motions.before_frame(&surface, OPEN);
        assert_eq!(sent(&motions), None);

        assert!(motions.set_lens(Some(lens(10.0))));
        motions.before_frame(&surface, OPEN);
        broken.area.x = f32::NAN;
        assert!(motions.set_lens(Some(broken)), "the one sent goes");
        motions.before_frame(&surface, OPEN);
        assert_eq!(sent(&motions), None);
        assert!(!motions.set_lens(Some(broken)), "and is not sent again");
    }

    #[test]
    fn a_closed_window_takes_its_lens_along_and_keeps_the_next_ones() {
        let id = window::Id::unique();
        let mut platform = PlatformSpecific::default();
        let (shown, surface, _wire) = shown_at(3);
        _ = platform.wayland.motions.insert(id, shown);
        let motions = platform.wayland.motions.get_mut(&id).unwrap();
        assert!(motions.set_lens(Some(lens(10.0))));
        close(&mut platform, id);

        let motions = platform.wayland.motions.get_mut(&id).unwrap();
        assert_eq!(motions.lens, None, "it was the closed window's");
        assert!(!motions.is_due());
        motions.before_frame(&surface, OPEN);
        assert_eq!(sent(motions), None);

        // The next window with the same id draws one before the closed one is
        // gone: it is kept for it.
        let _ = motions.set_lens(Some(lens(20.0)));
        platform.retain_subsurfaces(|_| false);
        let motions = &platform.wayland.motions[&id];
        assert!(motions.object.is_none());
        assert_eq!(motions.lens, Some(lens(20.0)));
    }
}
