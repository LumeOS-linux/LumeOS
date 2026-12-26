//! Wayland specific shell
//!

use std::collections::HashMap;

use iced_graphics::compositor;
use iced_runtime::{
    core::{Vector, window},
    user_interface,
};
use winit::raw_window_handle::HasWindowHandle;

#[cfg(wayland_platform)]
pub mod wayland;

#[cfg(wayland_platform)]
pub use wayland::*;

use crate::{CreateCompositor, Program, WindowManager};

pub type UserInterfaces<'a, P> = HashMap<
    window::Id,
    user_interface::UserInterface<
        'a,
        <P as Program>::Message,
        <P as Program>::Theme,
        <P as Program>::Renderer,
    >,
    rustc_hash::FxBuildHasher,
>;

#[derive(Debug)]
pub enum Event {
    #[cfg(wayland_platform)]
    Wayland(sctk_event::SctkEvent),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceIdWrapper {
    LayerSurface(window::Id),
    Window(window::Id),
    Popup(window::Id),
    SessionLock(window::Id),
    Subsurface(window::Id),
}
impl SurfaceIdWrapper {
    pub fn inner(&self) -> window::Id {
        match self {
            SurfaceIdWrapper::LayerSurface(id) => *id,
            SurfaceIdWrapper::Window(id) => *id,
            SurfaceIdWrapper::Popup(id) => *id,
            SurfaceIdWrapper::SessionLock(id) => *id,
            SurfaceIdWrapper::Subsurface(id) => *id,
        }
    }
}

#[derive(Debug, Default)]
pub struct PlatformSpecific {
    #[cfg(wayland_platform)]
    wayland: WaylandSpecific,
}

impl PlatformSpecific {
    pub(crate) fn send_action(
        &mut self,
        action: iced_runtime::platform_specific::Action,
    ) {
        match action {
            #[cfg(wayland_platform)]
            iced_runtime::platform_specific::Action::Wayland(a) => {
                // Here and not when the surface says it is gone: by then the
                // next one with the same id may have asked for its entrance.
                if let Some(id) = wayland::motion::closes(&a) {
                    self.window_closed(id);
                }
                self.send_wayland(wayland::Action::Action(a));
            }
        }
    }

    #[cfg(wayland_platform)]
    pub(crate) fn has_popup(&self, toplevel: window::Id) -> bool {
        self.wayland.has_popup(toplevel)
    }

    /// lume: the popups there are. One that left (opacity 0) and holds nothing
    /// is not there for anybody.
    #[cfg(all(wayland_platform, feature = "a11y"))]
    pub(crate) fn popups(
        &self,
        toplevel: window::Id,
    ) -> Vec<wayland::popups::Popup> {
        let motions = &self.wayland.motions;
        let is_gone = |id| motions.get(&id).is_some_and(|m| m.was_gone());
        let of = self.wayland.popups.of(toplevel);
        of.filter(|p| p.holds || !is_gone(p.id)).copied().collect()
    }

    /// lume: whether it is a popup that is told in the window it is of.
    #[cfg(all(wayland_platform, feature = "a11y"))]
    pub(crate) fn is_menu(&self, id: window::Id) -> bool {
        self.wayland.popups.get(id).is_some_and(|p| p.holds)
    }

    /// lume: the window drew itself.
    #[cfg(all(wayland_platform, feature = "a11y"))]
    pub(crate) fn drew(&mut self, id: window::Id) {
        self.wayland.popups.drew(id);
    }

    /// lume: the windows with a popup that opened, closed, moved or was drawn.
    #[cfg(wayland_platform)]
    pub(crate) fn popups_changed(&mut self) -> Vec<window::Id> {
        self.wayland.popups.take_changed()
    }

    pub(crate) fn retain_subsurfaces<F: Fn(window::Id) -> bool>(
        &mut self,
        keep: F,
    ) {
        #[cfg(wayland_platform)]
        {
            self.wayland
                .motions
                .retain(|id, motions| keep(*id) || motions.outlive_window());
            self.wayland.panes.retain(&keep);
            self.wayland.retain_subsurfaces(keep);
        }
    }

    pub(crate) fn clear_subsurface_list(&mut self) {
        #[cfg(wayland_platform)]
        {
            self.wayland.clear_subsurface_list();
        }
    }

    pub(crate) fn update_subsurfaces(
        &mut self,
        id: window::Id,
        window: &dyn HasWindowHandle,
    ) {
        #[cfg(wayland_platform)]
        if let Some(wl_surface) = self.wl_surface(id, window) {
            self.wayland.update_subsurfaces(id, &wl_surface);
        }
    }

    /// lume: sends a surface on its way. Returns `(wants_frame, draw_now)`:
    /// `wants_frame` means it goes with the window's next frame, and
    /// `draw_now` means the surface was parked at opacity 0 (where the
    /// compositor may throttle its last frame callback) and is waking up.
    #[cfg(wayland_platform)]
    pub(crate) fn start_motion(
        &mut self,
        id: window::Id,
        window: Option<&dyn HasWindowHandle>,
        motion: iced_runtime::platform_specific::wayland::motion::Motion,
        arrived: iced_futures::futures::channel::oneshot::Sender<()>,
    ) -> (bool, bool) {
        // Nobody to ask: dropping `arrived` says so.
        if !wayland::motion::is_supported() {
            return (false, false);
        }

        let surface = window.and_then(|window| self.wl_surface(id, window));
        let motions = self.wayland.motions.entry(id).or_default();
        let draw_now = motions.was_gone()
            && motion.to.opacity.is_some_and(|opacity| opacity > 0.0);

        if !motions.push(motion, arrived) {
            return (true, draw_now);
        }

        if let Some(surface) = surface {
            motions.commit_now(&surface);

            if let Some(conn) = self.wayland.conn() {
                let _ = conn.flush();
            }
        }

        (false, false)
    }

    /// lume: the part of a surface made of the popups' material. Returns
    /// `true` if it waits for the window's next frame, which is to be asked
    /// for.
    #[cfg(wayland_platform)]
    pub(crate) fn set_material(
        &mut self,
        id: window::Id,
        rectangles: &[crate::core::Rectangle],
    ) -> bool {
        // Nothing is sent where it cannot be had: the surface stays as it is.
        if !wayland::motion::is_material_supported() {
            return false;
        }
        let rects = wayland::motion::material_rects(rectangles);
        let motions = self.wayland.motions.entry(id).or_default();
        motions.set_material(rects)
    }

    /// lume: the lens the window `id` drew (F73), sent with its frame where the
    /// compositor can make it. A window that never had one is left alone.
    #[cfg(wayland_platform)]
    pub(crate) fn set_lens(
        &mut self,
        drawn: iced_runtime::platform_specific::wayland::lens::Drawn,
    ) {
        let (id, lens) = (drawn.id, drawn.lens);
        if !wayland::motion::is_lens_supported()
            || (lens.is_none() && !self.wayland.motions.contains_key(&id))
        {
            return;
        }
        if self.wayland.trade.said(
            self.wayland.motions.entry(id).or_default(),
            &drawn,
        ) {
            return;
        }
        let _ = self.wayland.motions.entry(id).or_default().set_lens(lens);
    }

    /// lume: the program closes a window, a popup or a layer surface.
    #[cfg(wayland_platform)]
    pub(crate) fn window_closed(&mut self, id: window::Id) {
        self.wayland.trade.forget(id);
        wayland::motion::window_closed(&mut self.wayland.motions, id);
    }

    /// lume: the glass of a window ([`wayland::commands::glass`]), for the
    /// commit about to be made. Returns `true` if it has to wait for another
    /// frame.
    #[cfg(wayland_platform)]
    pub(crate) fn glass_before_commit(
        &mut self,
        id: window::Id,
        window: &dyn winit::window::Window,
    ) -> bool {
        let wants = wayland::commands::glass::glass(id);
        if wants.is_none() && !self.wayland.panes.contains(id) {
            return false;
        }
        let Some(surface) =
            self.wl_surface(id, window.rwh_06_window_handle())
        else {
            return false;
        };
        !self.wayland.panes.before_commit(
            id,
            &surface,
            wants.as_ref(),
            |transparent| window.set_transparent(transparent),
        )
    }

    /// lume: what is to reach the compositor together with the frame about to
    /// be committed.
    pub(crate) fn before_frame(
        &mut self,
        id: window::Id,
        window: &dyn HasWindowHandle,
        size: crate::core::Size,
    ) {
        #[cfg(wayland_platform)]
        if self.wayland.motions.contains_key(&id)
            && let Some(surface) = self.wl_surface(id, window)
            && let Some(motions) = self.wayland.motions.get_mut(&id)
        {
            motions.before_frame(&surface, size);

            // Both at once, and nothing else between the two.
            if self.wayland.trade.before_frame(
                &mut self.wayland.motions,
                id,
                &surface,
                size,
            ) && let Some(conn) = self.wayland.conn()
            {
                _ = conn.flush();
            }
        }
    }

    /// lume: commits the surface of the window as it is, with the buffer it
    /// has: what is pending on it (a frame callback, a blur region) applies.
    /// Returns `false` if it could not.
    pub(crate) fn commit_unchanged(
        &mut self,
        id: window::Id,
        window: &dyn HasWindowHandle,
    ) -> bool {
        #[cfg(wayland_platform)]
        if let Some(wl_surface) = self.wl_surface(id, window) {
            wl_surface.commit();

            return self
                .wayland
                .conn()
                .is_some_and(|conn| conn.flush().is_ok());
        }

        false
    }

    /// lume: draws the window without a frame callback, after a frame that
    /// could not be presented. A redraw has to be requested first.
    pub(crate) fn draw_now(
        &mut self,
        id: window::Id,
        window: &dyn HasWindowHandle,
    ) {
        #[cfg(wayland_platform)]
        if let Some(wl_surface) = self.wl_surface(id, window) {
            use cctk::sctk::reexports::client::Proxy;

            self.send_wayland(wayland::Action::DrawNow(wl_surface.id()));
        }
    }

    /// lume: gives up on a window that never had a frame on screen, if it is a
    /// layer surface that took the keyboard: nobody sees who has it.
    pub(crate) fn give_up(
        &mut self,
        id: window::Id,
        window: &dyn HasWindowHandle,
    ) {
        #[cfg(wayland_platform)]
        if !wayland::commands::layer_surface::keeps_undrawn()
            && let Some(wl_surface) = self.wl_surface(id, window)
        {
            use cctk::sctk::reexports::client::Proxy;

            self.send_wayland(wayland::Action::GiveUp(wl_surface.id()));
        }
    }

    #[cfg(wayland_platform)]
    fn wl_surface(
        &self,
        id: window::Id,
        window: &dyn HasWindowHandle,
    ) -> Option<cctk::sctk::reexports::client::protocol::wl_surface::WlSurface>
    {
        use cctk::sctk::reexports::client::{
            Proxy, protocol::wl_surface::WlSurface,
        };
        use wayland_backend::client::ObjectId;

        let Some(conn) = self.wayland.conn() else {
            log::info!("No Wayland conn");
            return None;
        };

        let Ok(raw) = window.window_handle() else {
            log::error!("Invalid window handle {id:?}");
            return None;
        };

        let raw_window_handle::RawWindowHandle::Wayland(handle) = raw.as_raw()
        else {
            log::error!("Unexpected window handle type");
            return None;
        };

        let Ok(object) = (unsafe {
            ObjectId::from_ptr(
                WlSurface::interface(),
                handle.surface.as_ptr().cast(),
            )
        }) else {
            log::error!("Could not create WlSurface Id from window");
            return None;
        };

        WlSurface::from_id(conn, object)
            .inspect_err(|_| {
                log::error!("Could not create WlSurface from Id");
            })
            .ok()
    }

    pub(crate) fn create_surface(
        &mut self,
    ) -> Option<Box<dyn HasWindowHandle + Send + Sync + 'static>> {
        #[cfg(wayland_platform)]
        {
            return self.wayland.create_surface();
        }
        None
    }

    pub(crate) fn update_surface_shm(
        &mut self,
        surface: &dyn HasWindowHandle,
        width: u32,
        height: u32,
        scale: f64,
        data: &[u8],
        offset: Vector,
    ) {
        #[cfg(wayland_platform)]
        {
            return self.wayland.update_surface_shm(
                surface, width, height, scale, data, offset,
            );
        }
    }
}

pub(crate) async fn handle_event<'a, 'b, P>(
    e: Event,
    events: &mut Vec<(Option<window::Id>, iced_runtime::core::Event)>,
    platform_specific: &mut PlatformSpecific,
    program: &'a crate::program::Instance<P>,
    compositor: &mut Option<
        <<P as Program>::Renderer as compositor::Default>::Compositor,
    >,
    window_manager: &mut WindowManager<
        P,
        <<P as Program>::Renderer as compositor::Default>::Compositor,
    >,
    user_interfaces: &mut UserInterfaces<'a, P>,
    clipboard: &mut crate::Clipboard,
    create_compositor: CreateCompositor<'b, P>,
) where
    P: Program,
{
    match e {
        #[cfg(wayland_platform)]
        Event::Wayland(e) => {
            platform_specific
                .wayland
                .handle_event(
                    e,
                    events,
                    program,
                    compositor,
                    window_manager,
                    user_interfaces,
                    clipboard,
                    create_compositor,
                )
                .await;
        }
    }
}
