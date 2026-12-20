//! Interact with the popups of your application.
use crate::core::{Rectangle, window::Id as SurfaceId};
use iced_runtime::{
    self, Action, Task,
    platform_specific::{
        self,
        wayland::{
            self,
            popup::{SctkPopupSettings, SctkPositioner},
        },
    },
    task,
};

/// <https://wayland.app/protocols/wlr-layer-shell-unstable-v1#zwlr_layer_surface_v1:request:get_popup>
/// <https://wayland.app/protocols/xdg-shell#xdg_surface:request:get_popup>
pub fn get_popup<Message>(popup: SctkPopupSettings) -> Task<Message> {
    task::effect(Action::PlatformSpecific(
        platform_specific::Action::Wayland(wayland::Action::Popup(
            wayland::popup::Action::Popup { popup },
        )),
    ))
}

/// <https://wayland.app/protocols/xdg-shell#xdg_popup:request:reposition>
pub fn set_size<Message>(
    id: SurfaceId,
    width: u32,
    height: u32,
) -> Task<Message> {
    task::effect(Action::PlatformSpecific(
        platform_specific::Action::Wayland(wayland::Action::Popup(
            wayland::popup::Action::Size { id, width, height },
        )),
    ))
}

/// <https://wayland.app/protocols/xdg-shell#xdg_popup:request:reposition>
pub fn reposition<Message>(
    id: SurfaceId,
    positioner: SctkPositioner,
) -> Task<Message> {
    task::effect(Action::PlatformSpecific(
        platform_specific::Action::Wayland(wayland::Action::Popup(
            wayland::popup::Action::Reposition { id, positioner },
        )),
    ))
}

/// <https://wayland.app/protocols/wayland#wl_surface:request:set_input_region>
pub fn set_input_zone<Message>(
    id: SurfaceId,
    zone: Option<Vec<Rectangle>>,
) -> Task<Message> {
    task::effect(Action::PlatformSpecific(
        platform_specific::Action::Wayland(wayland::Action::Popup(
            wayland::popup::Action::InputZone { id, zone },
        )),
    ))
}

/// <https://wayland.app/protocols/xdg-shell#xdg_popup:request:destroy>
pub fn destroy_popup<Message>(id: SurfaceId) -> Task<Message> {
    task::effect(Action::PlatformSpecific(
        platform_specific::Action::Wayland(wayland::Action::Popup(
            wayland::popup::Action::Destroy { id },
        )),
    ))
}
