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
    /// The window of `surface` is closed, though it may still be there.
    closed: bool,
    /// The last committed pose sent the surface to opacity 0 (where the
    /// compositor omits its elements and may throttle frame callbacks).
    gone: bool,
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

    /// The surface's last committed motion left it at opacity 0.
    pub(crate) fn was_gone(&self) -> bool {
        self.object
            .as_ref()
            .is_some_and(|object| !object.closed && object.gone)
    }

    /// The window is not there. Returns `true` if what is still to be sent is
    /// for one to come.
    pub(crate) fn outlive_window(&mut self) -> bool {
        self.object.take().is_none_or(|object| object.closed)
            && !self.queued.is_empty()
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
        if self.queued.is_empty() || self.is_closed(surface) {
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
    let Some(Motions { object, queued }) = motions.get_mut(&id) else {
        return;
    };

    if let Some(object) = object {
        object.closed = true;
        *queued = Queue::default();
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
        let (program, compositor) = UnixStream::pair().unwrap();
        let connection = Connection::from_socket(program).unwrap();
        let queue = connection.new_event_queue::<Program>().handle();
        let registry = connection.display().get_registry(&queue, ());
        let surface = registry
            .bind::<WlCompositor, _, _>(1, 4, &queue, ())
            .create_surface(&queue, ());
        let manager: LumeSurfaceMotionManagerV1 =
            registry.bind(2, 1, &queue, ());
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
            }),
            queued: Queue::default(),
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
}
