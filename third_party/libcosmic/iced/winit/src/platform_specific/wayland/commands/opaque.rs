//! lume: where a window is opaque.
use iced_futures::core::window;
use iced_runtime::{
    self, Action, Task,
    platform_specific::{self, wayland},
    task,
};

/// Declares `opaque` of the window as opaque and the rest as see-through, so
/// that the compositor still leaves out what is behind the opaque part;
/// `None`: the whole window is opaque. It holds over the window's resizes.
pub fn opaque(
    id: window::Id,
    opaque: Option<Vec<iced_runtime::core::Rectangle>>,
) -> Task<()> {
    task::oneshot(|_| {
        Action::PlatformSpecific(platform_specific::Action::Wayland(
            wayland::Action::OpaqueWindow(id, opaque),
        ))
    })
}
