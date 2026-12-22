//! lume: motion of whole surfaces, run by the compositor.

use iced_futures::core::window;
use iced_runtime::{
    self, Action, Task,
    platform_specific::{self, wayland},
    task,
};

pub use iced_runtime::platform_specific::wayland::motion::{
    Curve, Look, Motion, Start,
};

/// Whether the compositor moves surfaces by itself. `false` until the program
/// is connected to it.
pub fn is_supported() -> bool {
    crate::platform_specific::wayland::motion::is_supported()
}

/// Sends a surface on its way. Produces a value once it has arrived, and none
/// when another motion of the same surface takes over, the surface is closed,
/// or the compositor cannot do it (see [`is_supported`]).
pub fn surface_motion(id: window::Id, motion: Motion) -> Task<()> {
    task::oneshot(move |arrived| {
        Action::PlatformSpecific(platform_specific::Action::Wayland(
            wayland::Action::Motion(id, motion, arrived),
        ))
    })
}

/// Whether the compositor gives a part of a surface the popups' material (see
/// [`material_region`]). `false` until the program is connected to it.
pub fn is_material_supported() -> bool {
    crate::platform_specific::wayland::motion::is_material_supported()
}

/// Makes these rectangles of a surface, in logical px, of the popups'
/// material; the rest keeps the surface's own glass. Empty takes the part
/// away. It goes with the surface's next frame, and only if it differs from
/// what the compositor has. Without the compositor's support it does nothing.
pub fn material_region(
    id: window::Id,
    rectangles: Vec<iced_runtime::core::Rectangle>,
) -> Task<()> {
    task::effect(Action::<std::convert::Infallible>::PlatformSpecific(
        platform_specific::Action::Wayland(
        wayland::Action::MaterialRegion(id, rectangles),
    )))
}
