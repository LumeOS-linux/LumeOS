//! Wayland specific actions

use std::fmt::Debug;

use iced_core::{Rectangle, window::Id};

use crate::futures::futures::channel::oneshot;

/// activation Actions
pub mod activation;

/// layer surface actions
pub mod layer_surface;
/// lume: a part of a surface that is a lens of the compositor's
pub mod lens;
/// motion of whole surfaces
pub mod motion;
/// popup actions
pub mod popup;
/// session locks
pub mod session_lock;

// subsurfaces
pub mod subsurface;

/// Platform specific actions defined for wayland
pub enum Action {
    /// LayerSurface Actions
    LayerSurface(layer_surface::Action),
    /// popup
    Popup(popup::Action),
    /// activation
    Activation(activation::Action),
    /// session lock
    SessionLock(session_lock::Action),
    /// Overlap Notify
    OverlapNotify(Id, bool),
    /// Subsurfaces
    Subsurface(subsurface::Action),
    /// Keyboard inhibit shortcuts
    InhibitShortcuts(bool),
    /// Rounded corners in logical space
    RoundedCorners(iced_core::window::Id, Option<CornerRadius>),
    /// Blur effect for a surface
    BlurSurface(Id, Option<Vec<Rectangle>>),
    /// lume: motion of a surface, run by the compositor. Told when it ends;
    /// dropped when another one takes its place or the compositor cannot.
    Motion(Id, motion::Motion, oneshot::Sender<()>),
    /// lume: the part of a surface made of the popups' material, in logical
    /// px. Empty is none. Goes with the surface's next frame; does nothing
    /// where the compositor cannot do it.
    MaterialRegion(Id, Vec<Rectangle>),
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadius {
    pub top_left: u32,
    pub top_right: u32,
    pub bottom_left: u32,
    pub bottom_right: u32,
}

impl Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::LayerSurface(arg0) => {
                f.debug_tuple("LayerSurface").field(arg0).finish()
            }
            Action::Popup(arg0) => f.debug_tuple("Popup").field(arg0).finish(),
            Action::Activation(arg0) => {
                f.debug_tuple("Activation").field(arg0).finish()
            }
            Action::SessionLock(arg0) => {
                f.debug_tuple("SessionLock").field(arg0).finish()
            }
            Action::OverlapNotify(id, _) => {
                f.debug_tuple("OverlapNotify").field(id).finish()
            }
            Action::Subsurface(action) => {
                f.debug_tuple("Subsurface").field(action).finish()
            }
            Action::InhibitShortcuts(v) => {
                f.debug_tuple("InhibitShortcuts").field(v).finish()
            }
            Action::RoundedCorners(id, v) => {
                f.debug_tuple("RoundedCorners").field(id).field(v).finish()
            }
            Action::BlurSurface(id, rectangles) => f
                .debug_tuple("BlurSurface")
                .field(id)
                .field(rectangles)
                .finish(),
            Action::Motion(id, motion, _) => {
                f.debug_tuple("Motion").field(id).field(motion).finish()
            }
            Action::MaterialRegion(id, rectangles) => f
                .debug_tuple("MaterialRegion")
                .field(id)
                .field(rectangles)
                .finish(),
        }
    }
}
