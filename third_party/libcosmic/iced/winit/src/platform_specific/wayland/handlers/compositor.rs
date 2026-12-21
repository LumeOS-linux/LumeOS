// SPDX-License-Identifier: MPL-2.0-only
use cctk::sctk::{
    compositor::CompositorHandler,
    delegate_compositor,
    reexports::client::{
        Connection, Dispatch, Proxy, QueueHandle,
        protocol::{wl_callback, wl_output, wl_surface},
    },
};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use crate::{
    event_loop::state::receive_frame,
    platform_specific::wayland::event_loop::state::SctkState,
};

impl CompositorHandler for SctkState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        self.scale_factor_changed(surface, new_factor as f64, true);
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        _ = receive_frame(&mut self.frame_status, surface);
        // lume: what waited for this callback has it.
        self.end_bounded_wait(&surface.id());
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
        // TODO
        // this is not required
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

delegate_compositor!(SctkState);

/// lume: the frame callback of a frame that is presented.
///
/// Only the last one of a window lets it draw again. With one more frame under
/// way, the answer to the one before had the next one drawn already: the window
/// stayed a frame ahead of its display for as long as it moved, and presenting
/// held up every other window of the program until the display took a frame.
pub(crate) struct PresentedFrame {
    surface: wl_surface::WlSurface,
    number: u32,
    /// The number of the last one.
    last: Arc<AtomicU32>,
}

impl PresentedFrame {
    /// To be asked for before the frame is committed.
    pub(crate) fn new(
        surface: &wl_surface::WlSurface,
        last: &Arc<AtomicU32>,
    ) -> Self {
        Self {
            surface: surface.clone(),
            number: next_frame(last),
            last: last.clone(),
        }
    }
}

fn next_frame(last: &AtomicU32) -> u32 {
    last.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
}

fn is_last(number: u32, last: &AtomicU32) -> bool {
    last.load(Ordering::SeqCst) == number
}

impl Dispatch<wl_callback::WlCallback, PresentedFrame> for SctkState {
    fn event(
        state: &mut Self,
        _callback: &wl_callback::WlCallback,
        event: wl_callback::Event,
        frame: &PresentedFrame,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. })
            && is_last(frame.number, &frame.last)
        {
            receive_frame(&mut state.frame_status, &frame.surface);
            // lume: what waited for this callback has it.
            state.end_bounded_wait(&frame.surface.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_frame_presented_lets_the_next_one_be_drawn() {
        let last = AtomicU32::new(u32::MAX - 1);
        let first = next_frame(&last);
        assert!(is_last(first, &last));

        let second = next_frame(&last);
        assert!(!is_last(first, &last));
        assert!(is_last(second, &last));
    }
}
