//! lume: the client side of `lume_surface_motion_v1`.
//!
//! The requests are made on the thread that presents the windows, right before
//! the commit they belong to: a motion that comes with a frame reaches the
//! compositor together with that frame, never one commit early.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use cctk::sctk::reexports::client::{
    Connection, Dispatch, Proxy, QueueHandle, globals::GlobalList,
    protocol::wl_surface::WlSurface,
};
use iced_futures::futures::channel::oneshot;
use iced_runtime::core::{Size, window};
use iced_runtime::platform_specific::wayland::motion::{
    Curve, Look, Motion, Start,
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

use protocol::{
    lume_surface_motion_manager_v1::{self, LumeSurfaceMotionManagerV1},
    lume_surface_motion_v1::{self, LumeSurfaceMotionV1},
};

struct Global {
    manager: LumeSurfaceMotionManagerV1,
    queue: QueueHandle<SctkState>,
}

static GLOBAL: OnceLock<Option<Global>> = OnceLock::new();

/// Looks for the compositor's motion global. `LUME_SURFACE_MOTION=0` leaves
/// the motion to the programs, to compare both.
pub(crate) fn bind(globals: &GlobalList, queue: &QueueHandle<SctkState>) {
    let _ = GLOBAL.get_or_init(|| {
        if std::env::var_os("LUME_SURFACE_MOTION").is_some_and(|v| v == "0") {
            return None;
        }

        Some(Global {
            manager: globals.bind(queue, 1..=1, ()).ok()?,
            queue: queue.clone(),
        })
    });
}

fn global() -> Option<&'static Global> {
    GLOBAL.get()?.as_ref()
}

pub(crate) fn is_supported() -> bool {
    global().is_some()
}

/// The transition under way and who waits for its end.
type Waiting = Arc<Mutex<Option<(u32, oneshot::Sender<()>)>>>;

#[derive(Debug)]
struct Object {
    surface: WlSurface,
    proxy: LumeSurfaceMotionV1,
    waiting: Waiting,
    serial: u32,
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
        })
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
}

impl Motions {
    /// Takes a motion in. Returns `true` if [`Motions::commit_now`] is due,
    /// `false` if it goes with the next frame.
    pub(crate) fn push(
        &mut self,
        motion: Motion,
        arrived: oneshot::Sender<()>,
    ) -> bool {
        self.queued.push(motion, arrived)
    }

    /// Something is still to be sent to a window that is not there yet.
    pub(crate) fn is_early(&self) -> bool {
        self.object.is_none() && !self.queued.is_empty()
    }

    /// Commits what does not wait for a frame, with what is on screen.
    pub(crate) fn commit_now(&mut self, surface: &WlSurface) {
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
        if self.queued.is_empty() {
            return;
        }

        self.commit_now(surface);

        if let Some((motion, arrived)) = self.queued.take_with_frame(size)
            && let Some(object) = self.object(surface)
        {
            object.send(&motion, arrived);
        }
    }

    fn object(&mut self, surface: &WlSurface) -> Option<&mut Object> {
        if self.object.as_ref().is_none_or(|o| o.surface != *surface) {
            self.object = Object::new(surface);
        }
        self.object.as_mut()
    }
}

/// Lets go of the motion of a window that closed before it was shown. The
/// compositor never heard of it, and who waits for its end is told so.
///
/// One the compositor knows is left for after the window is gone: without it
/// the surface would be back as it was, at once.
pub(crate) fn window_closed(
    motions: &mut HashMap<window::Id, Motions>,
    id: window::Id,
) {
    if motions.get(&id).is_some_and(Motions::is_early) {
        _ = motions.remove(&id);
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

    #[test]
    fn a_window_closed_before_it_is_shown_leaves_no_motion() {
        let (closed, coming) = (window::Id::unique(), window::Id::unique());
        let mut motions = HashMap::new();
        let mut enter = |id| {
            let (sender, receiver) = oneshot::channel();
            let motions: &mut Motions = motions.entry(id).or_default();
            assert!(!motions.push(Motion::to(SHOWN).with_frame(), sender));
            receiver
        };
        let mut never = enter(closed);
        let mut later = enter(coming);

        window_closed(&mut motions, closed);

        assert!(!motions.contains_key(&closed));
        assert!(never.try_recv().is_err(), "who waits is told");
        assert!(motions[&coming].is_early(), "its window is still to come");
        assert_eq!(later.try_recv(), Ok(None));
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
}
