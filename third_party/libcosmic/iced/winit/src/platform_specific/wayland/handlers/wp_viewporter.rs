//! Handling of the wp-viewporter.

use cctk::sctk::reexports::client::Dispatch;
use cctk::sctk::reexports::client::globals::{BindError, GlobalList};
use cctk::sctk::reexports::client::protocol::wl_surface::WlSurface;
use cctk::sctk::reexports::client::{
    Connection, Proxy, QueueHandle, delegate_dispatch,
};
use cctk::sctk::reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport;
use cctk::sctk::reexports::protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use cctk::sctk::globals::GlobalData;

use crate::platform_specific::wayland::event_loop::state::SctkState;

/// Viewporter.
#[derive(Debug)]
pub struct ViewporterState {
    viewporter: WpViewporter,
}

/// lume: the viewport of one surface, which goes with its last owner: to drop
/// a proxy tells the compositor nothing.
///
/// Not `Clone`, or a copy let go of would take it from the surface. It is
/// shared through the `Common` of the surface: the thread that presents may
/// still commit after the surface is closed here, and without its viewport
/// that frame would have the wrong size.
#[derive(Debug)]
pub struct SurfaceViewport(WpViewport);

impl From<WpViewport> for SurfaceViewport {
    fn from(viewport: WpViewport) -> Self {
        Self(viewport)
    }
}

impl std::ops::Deref for SurfaceViewport {
    type Target = WpViewport;

    fn deref(&self) -> &WpViewport {
        &self.0
    }
}

impl Drop for SurfaceViewport {
    fn drop(&mut self) {
        // One already destroyed (a subsurface does it) sends nothing.
        self.0.destroy();
    }
}

impl ViewporterState {
    /// Create new viewporter.
    pub fn new(
        globals: &GlobalList,
        queue_handle: &QueueHandle<SctkState>,
    ) -> Result<Self, BindError> {
        let viewporter = globals.bind(queue_handle, 1..=1, GlobalData)?;
        Ok(Self { viewporter })
    }

    /// Get the viewport for the given object.
    pub fn get_viewport(
        &self,
        surface: &WlSurface,
        queue_handle: &QueueHandle<SctkState>,
    ) -> WpViewport {
        self.viewporter
            .get_viewport(surface, queue_handle, GlobalData)
    }
}

impl Dispatch<WpViewporter, GlobalData, SctkState> for ViewporterState {
    fn event(
        _: &mut SctkState,
        _: &WpViewporter,
        _: <WpViewporter as Proxy>::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<SctkState>,
    ) {
        // No events.
    }
}

impl Dispatch<WpViewport, GlobalData, SctkState> for ViewporterState {
    fn event(
        _: &mut SctkState,
        _: &WpViewport,
        _: <WpViewport as Proxy>::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<SctkState>,
    ) {
        // No events.
    }
}

delegate_dispatch!(SctkState: [WpViewporter: GlobalData] => ViewporterState);
delegate_dispatch!(SctkState: [WpViewport: GlobalData] => ViewporterState);

#[cfg(test)]
mod tests {
    use super::*;

    use crate::platform_specific::wayland::event_loop::state::Common;
    use crate::platform_specific::wayland::handlers::wp_fractional_scaling::SurfaceFractionalScale;
    use cctk::sctk::reexports::client::{
        EventQueue, delegate_noop,
        protocol::{wl_compositor::WlCompositor, wl_registry::WlRegistry},
    };
    use cctk::sctk::reexports::protocols::wp::fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::WpFractionalScaleV1,
    };
    use std::{
        io::Read,
        os::unix::net::UnixStream,
        sync::{Arc, Mutex},
    };

    struct Program;

    delegate_noop!(Program: ignore WlRegistry);
    delegate_noop!(Program: ignore WlCompositor);
    delegate_noop!(Program: ignore WlSurface);
    delegate_noop!(Program: ignore WpViewporter);
    delegate_noop!(Program: ignore WpViewport);
    delegate_noop!(Program: ignore WpFractionalScaleManagerV1);
    delegate_noop!(Program: ignore WpFractionalScaleV1);

    /// A program and the other end of its socket, where nobody answers: what
    /// it sent is read there.
    struct Wire {
        connection: Connection,
        queue: EventQueue<Program>,
        registry: WlRegistry,
        compositor: UnixStream,
        sent: Vec<u8>,
    }

    impl Wire {
        fn new() -> Self {
            let (program, compositor) = UnixStream::pair().unwrap();
            compositor.set_nonblocking(true).unwrap();
            let connection = Connection::from_socket(program).unwrap();
            let queue = connection.new_event_queue();
            let registry =
                connection.display().get_registry(&queue.handle(), ());

            Self {
                connection,
                queue,
                registry,
                compositor,
                sent: Vec::new(),
            }
        }

        fn surface(&self) -> WlSurface {
            let queue = self.queue.handle();
            let compositor: WlCompositor =
                self.registry.bind(1, 4, &queue, ());
            compositor.create_surface(&queue, ())
        }

        fn viewport(&self, surface: &WlSurface) -> WpViewport {
            let queue = self.queue.handle();
            let viewporter: WpViewporter =
                self.registry.bind(2, 1, &queue, ());
            viewporter.get_viewport(surface, &queue, ())
        }

        fn fractional_scale(&self, surface: &WlSurface) -> WpFractionalScaleV1 {
            let queue = self.queue.handle();
            let manager: WpFractionalScaleManagerV1 =
                self.registry.bind(3, 1, &queue, ());
            manager.get_fractional_scale(surface, &queue, ())
        }

        /// How often the program asked for `object` to be destroyed, the first
        /// request of both protocols.
        fn destroyed(&mut self, object: u32) -> usize {
            self.connection.flush().unwrap();
            // Ends with `WouldBlock`, and keeps what came before it.
            _ = self.compositor.read_to_end(&mut self.sent);

            let word = |at: usize| {
                u32::from_ne_bytes(self.sent[at..at + 4].try_into().unwrap())
            };
            let (mut at, mut count) = (0, 0);
            while at < self.sent.len() {
                let (id, size_and_opcode) = (word(at), word(at + 4));
                if id == object && size_and_opcode & 0xffff == 0 {
                    count += 1;
                }
                at += (size_and_opcode >> 16) as usize;
            }
            assert!(at > 0, "the program sent something");
            count
        }
    }

    #[test]
    fn a_viewport_goes_with_the_last_owner_of_its_surface() {
        let mut wire = Wire::new();
        let viewport = wire.viewport(&wire.surface());
        let id = viewport.id().protocol_id();

        let closed_here = Arc::new(Mutex::new(Common {
            wp_viewport: Some(viewport.into()),
            ..Common::default()
        }));
        let still_presents = closed_here.clone();

        drop(closed_here);
        assert_eq!(wire.destroyed(id), 0, "a frame may still come");

        drop(still_presents);
        assert_eq!(wire.destroyed(id), 1);
    }

    #[test]
    fn a_viewport_destroyed_elsewhere_is_not_destroyed_again() {
        let mut wire = Wire::new();
        let viewport = wire.viewport(&wire.surface());
        let id = viewport.id().protocol_id();
        let shared = SurfaceViewport::from(viewport.clone());

        viewport.destroy();
        drop(shared);
        assert_eq!(wire.destroyed(id), 1);
    }

    #[test]
    fn a_fractional_scale_goes_with_its_surface() {
        let mut wire = Wire::new();
        let scale = wire.fractional_scale(&wire.surface());
        let id = scale.id().protocol_id();
        let scale = SurfaceFractionalScale::from(scale);

        assert_eq!(wire.destroyed(id), 0);
        drop(scale);
        assert_eq!(wire.destroyed(id), 1);
    }
}
