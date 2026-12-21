use crate::platform_specific::wayland::{
    event_loop::state::{SctkState, at_rest, receive_frame},
    sctk_event::{LayerSurfaceEventVariant, SctkEvent},
};
use cctk::sctk::{
    delegate_layer,
    reexports::client::Proxy,
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, LayerShellHandler},
    },
};
use std::fmt::Debug;
use winit::dpi::LogicalSize;

impl LayerShellHandler for SctkState {
    fn closed(
        &mut self,
        _conn: &cctk::sctk::reexports::client::Connection,
        _qh: &cctk::sctk::reexports::client::QueueHandle<Self>,
        layer: &cctk::sctk::shell::wlr_layer::LayerSurface,
    ) {
        self.close_layer(&layer.wl_surface().id());
    }

    fn configure(
        &mut self,
        _conn: &cctk::sctk::reexports::client::Connection,
        _qh: &cctk::sctk::reexports::client::QueueHandle<Self>,
        layer: &cctk::sctk::shell::wlr_layer::LayerSurface,
        mut configure: cctk::sctk::shell::wlr_layer::LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let layer =
            match self.layer_surfaces.iter_mut().find(|s| {
                s.surface.wl_surface().id() == layer.wl_surface().id()
            }) {
                Some(l) => l,
                None => return,
            };
        let first = layer.last_configure.is_none();
        let common = layer.common.lock().unwrap();
        let requested_size = common.requested_size;
        drop(common);
        configure.new_size.0 = if let Some(w) = requested_size.0 {
            w
        } else {
            configure.new_size.0.max(1)
        };
        configure.new_size.1 = if let Some(h) = requested_size.1 {
            h
        } else {
            configure.new_size.1.max(1)
        };

        layer.update_viewport(configure.new_size.0, configure.new_size.1);
        _ = layer.last_configure.replace(configure.clone());
        let mut common = layer.common.lock().unwrap();
        common.size =
            LogicalSize::new(configure.new_size.0, configure.new_size.1);
        drop(common);
        let wl_surface = layer.surface.wl_surface().clone();
        // lume: a configure that only says yes to the size a resize already
        // drew waits for the frame callback like any redraw. Drawn at once it
        // was a second frame right after the first, and presenting it held the
        // whole program up to a refresh (the dock coming up, R-F57).
        // A callback that never comes ends the wait anyway (BOUNDED_WAIT); at
        // rest (that callback already came) there is nothing to wait for.
        if confirms_drawn(first, &mut layer.drawn_ahead, configure.new_size)
            && !at_rest(&self.frame_status, &wl_surface.id())
        {
            self.wait_bounded(&wl_surface);
        } else {
            receive_frame(&mut self.frame_status, &wl_surface);
        }
        self.request_redraw(&wl_surface);

        self.sctk_events.push(SctkEvent::LayerSurfaceEvent {
            variant: LayerSurfaceEventVariant::Configure(
                configure,
                wl_surface.clone(),
                first,
            ),
            id: wl_surface,
        });
    }
}

delegate_layer!(SctkState);

#[allow(dead_code)]
/// A request to SCTK window from Winit window.
#[derive(Debug, Clone)]
pub enum LayerSurfaceRequest {
    /// Set fullscreen.
    ///
    /// Passing `None` will set it on the current monitor.
    Size(LogicalSize<u32>),

    /// Unset fullscreen.
    UnsetFullscreen,

    /// Show cursor for the certain window or not.
    ShowCursor(bool),

    /// Set anchor
    Anchor(Anchor),

    /// Set margin
    ExclusiveZone(i32),

    /// Set margin
    Margin(u32),

    /// Passthrough mouse input to underlying windows.
    KeyboardInteractivity(KeyboardInteractivity),

    /// Redraw was requested.
    Redraw,

    /// Window should be closed.
    Close,
}

/// lume: whether a configure of `size` only confirms the size a resize drew
/// ahead of it (`Action::Size`). The first configure never does. Any configure
/// ends what was drawn ahead: one that says otherwise overrules it, and a
/// later one of that size is a configure of its own (R-F57, review 1.3).
pub(crate) fn confirms_drawn(
    first: bool,
    drawn_ahead: &mut Option<(u32, u32)>,
    size: (u32, u32),
) -> bool {
    let ahead = drawn_ahead.take();
    !first && ahead == Some(size)
}

#[cfg(test)]
mod tests {
    use super::confirms_drawn;

    #[test]
    fn a_configure_of_the_size_already_drawn_waits_for_the_frame_callback() {
        let mut ahead = Some((1280, 473));
        assert!(confirms_drawn(false, &mut ahead, (1280, 473)));
        assert_eq!(ahead, None);
        // Once only: the next one of that size is a configure of its own.
        assert!(!confirms_drawn(false, &mut ahead, (1280, 473)));
    }

    #[test]
    fn a_configure_that_says_otherwise_draws_at_once() {
        let mut ahead = Some((1280, 473));
        assert!(!confirms_drawn(false, &mut ahead, (1280, 4)));
        // It overrules what was drawn ahead: nothing is left to catch a later
        // configure of that size, which is one of its own.
        assert_eq!(ahead, None);
        assert!(!confirms_drawn(false, &mut ahead, (1280, 473)));
    }

    #[test]
    fn the_first_configure_always_draws() {
        let mut ahead = Some((1280, 4));
        assert!(!confirms_drawn(true, &mut ahead, (1280, 4)));
        assert_eq!(ahead, None);
        let mut none = None;
        assert!(!confirms_drawn(false, &mut none, (1280, 4)));
    }
}
