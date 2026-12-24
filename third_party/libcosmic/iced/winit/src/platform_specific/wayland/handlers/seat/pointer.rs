use crate::platform_specific::wayland::{
    event_loop::state::{CursorRequest, SctkState},
    sctk_event::SctkEvent,
};
use cctk::sctk::{
    delegate_pointer,
    reexports::client::Proxy,
    seat::pointer::{
        CursorIcon, PointerEvent, PointerEventKind, PointerHandler,
    },
};

/// lume: what the pointer is to look like on a surface it enters, or None to
/// leave it as it is. A window of ours (`known`) that asked for nothing is
/// entered with the arrow: with what was last asked for, on any other of them,
/// the Dock had the screenshot's cross. What is no window (a piece of one, on
/// a surface of its own) goes on with the window's.
fn cursor_to_enter_with(
    asked: Option<&CursorRequest>,
    known: bool,
) -> Option<CursorRequest> {
    let want = match asked {
        Some(asked) => *asked,
        None if known => CursorRequest::default(),
        None => return None,
    };
    Some(CursorRequest {
        icon: want.icon.or(Some(CursorIcon::Default)),
        ..want
    })
}

impl PointerHandler for SctkState {
    fn pointer_frame(
        &mut self,
        conn: &cctk::sctk::reexports::client::Connection,
        _qh: &cctk::sctk::reexports::client::QueueHandle<Self>,
        pointer: &cctk::sctk::reexports::client::protocol::wl_pointer::WlPointer,
        events: &[cctk::sctk::seat::pointer::PointerEvent],
    ) {
        let (is_active, my_seat) =
            match self.seats.iter_mut().enumerate().find_map(|(i, s)| {
                if s.ptr.as_ref().map(|p| p.pointer()) == Some(pointer) {
                    Some((i, s))
                } else {
                    None
                }
            }) {
                Some((i, s)) => (i == 0, s),
                None => return,
            };

        // track events, but only forward for the active seat
        for e in events {
            if matches!(e.kind, PointerEventKind::Enter { .. })
                && let Some(want) = cursor_to_enter_with(
                    self.cursor_requests.get(&e.surface.id()),
                    self.id_map.contains_key(&e.surface.id()),
                )
            {
                my_seat.icon = want.icon;
                my_seat.set_cursor_visible(conn, !want.hidden);
            }
            if !my_seat.hidden && my_seat.active_icon != my_seat.icon {
                // Restore cursor that was set by appliction, or default
                my_seat.set_cursor(
                    conn,
                    my_seat.icon.unwrap_or(CursorIcon::Default),
                );
            }

            if is_active {
                let id = winit::window::WindowId::from_raw(
                    e.surface.id().as_ptr() as usize,
                );
                if self.windows.iter().any(|w| w.window.id() == id) {
                    continue;
                }

                self.sctk_events.push(SctkEvent::PointerEvent {
                    variant: PointerEvent {
                        surface: e.surface.clone(),
                        position: e.position,
                        kind: e.kind.clone(),
                    },
                    ptr_id: pointer.clone(),
                    seat_id: my_seat.seat.clone(),
                });
            }
            match e.kind {
                PointerEventKind::Enter { .. } => {
                    _ = my_seat.ptr_focus.replace(e.surface.clone());
                }
                PointerEventKind::Leave { .. } => {
                    _ = my_seat.ptr_focus.take();
                    _ = my_seat.active_icon = None;
                    // The next surface the pointer lands on decides what it
                    // looks like there
                    my_seat.hidden = false;
                }
                PointerEventKind::Press {
                    time,
                    button,
                    serial,
                } => {
                    _ = my_seat.last_ptr_press.replace((time, button, serial));
                }
                // TODO revisit events that ought to be handled and change internal state
                _ => {}
            }
        }
    }
}

delegate_pointer!(SctkState);

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(icon: Option<CursorIcon>, hidden: bool) -> CursorRequest {
        CursorRequest { icon, hidden }
    }

    /// From the screenshot's selector to the Dock, which never asks for any.
    #[test]
    fn a_window_that_asked_for_nothing_is_entered_with_the_arrow() {
        let arrow = Some(asked(Some(CursorIcon::Default), false));
        assert_eq!(cursor_to_enter_with(None, true), arrow);
        assert_eq!(
            cursor_to_enter_with(Some(&asked(None, false)), true),
            arrow
        );
    }

    #[test]
    fn a_window_that_asked_is_entered_with_what_it_asked_for() {
        for icon in [
            CursorIcon::Crosshair,
            CursorIcon::Pointer,
            CursorIcon::Text,
            CursorIcon::EwResize,
        ] {
            let own = asked(Some(icon), false);
            assert_eq!(cursor_to_enter_with(Some(&own), true), Some(own));
        }
        let hidden = asked(Some(CursorIcon::Text), true);
        assert_eq!(cursor_to_enter_with(Some(&hidden), true), Some(hidden));
    }

    /// A widget's own subsurface is not a window: the pointer goes on as its
    /// window has it.
    #[test]
    fn a_piece_of_a_window_leaves_it_as_it_is() {
        assert_eq!(cursor_to_enter_with(None, false), None);
    }
}
