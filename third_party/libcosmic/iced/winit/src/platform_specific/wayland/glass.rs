//! lume: the client side of [`Glass`], see [`set_glass`].
//!
//! As with `motion`, the requests are made on the thread that presents the
//! windows, right before the commit they belong to. winit declares a window
//! opaque all over or not at all each time it is configured, on that thread
//! too: said again before every commit, that is never what is committed.
//!
//! [`set_glass`]: super::commands::glass::set_glass

use std::collections::HashMap;
use std::sync::OnceLock;

use cctk::sctk::reexports::client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::GlobalList,
    protocol::{
        wl_compositor::WlCompositor, wl_region::WlRegion,
        wl_surface::WlSurface,
    },
};
use iced_runtime::core::{Rectangle, window};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};

use super::commands::glass::Glass;
use crate::event_loop::state::SctkState;

struct Global {
    effects: ExtBackgroundEffectManagerV1,
    compositor: WlCompositor,
    queue: QueueHandle<SctkState>,
}

static GLOBAL: OnceLock<Option<Global>> = OnceLock::new();

pub(crate) fn bind(globals: &GlobalList, queue: &QueueHandle<SctkState>) {
    let _ = GLOBAL.get_or_init(|| {
        Some(Global {
            effects: globals.bind(queue, 1..=1, ()).ok()?,
            compositor: globals.bind(queue, 1..=6, ()).ok()?,
            queue: queue.clone(),
        })
    });
}

/// What to do before a commit, given what the window has and wants.
#[derive(Debug, PartialEq)]
enum Step {
    /// Opaque all over, as winit says.
    Nothing,
    /// The regions are new.
    Declare,
    /// winit may have taken the opaque one back.
    Repeat,
    /// Opaque all over again.
    Remove,
}

fn step(has: Option<&Glass>, wants: Option<&Glass>) -> Step {
    match (has, wants) {
        (None, None) => Step::Nothing,
        (Some(_), None) => Step::Remove,
        (Some(has), Some(wants)) if has == wants => Step::Repeat,
        (_, Some(_)) => Step::Declare,
    }
}

#[derive(Debug)]
struct Pane {
    surface: WlSurface,
    effect: ExtBackgroundEffectSurfaceV1,
    opaque: WlRegion,
    glass: Glass,
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.effect.destroy();
        self.opaque.destroy();
    }
}

/// The windows with glass.
#[derive(Debug, Default)]
pub(crate) struct Panes(HashMap<window::Id, Pane>, u8);

/// How many frames wait for the globals: they are there long before the first
/// one, unless the thread that asks for them died.
const PATIENCE: u8 = 120;

impl Panes {
    pub(crate) fn contains(&self, id: window::Id) -> bool {
        self.0.contains_key(&id)
    }

    pub(crate) fn retain(&mut self, keep: impl Fn(window::Id) -> bool) {
        self.0.retain(|id, _| keep(*id));
    }

    /// Makes the requests that go with the next commit of `surface`, which
    /// the caller makes. Returns `false` if the compositor was not asked yet
    /// what it has: once more with the next frame, then.
    pub(crate) fn before_commit(
        &mut self,
        id: window::Id,
        surface: &WlSurface,
        wants: Option<&Glass>,
        set_transparent: impl FnOnce(bool),
    ) -> bool {
        // Another window with the same id.
        if self.0.get(&id).is_some_and(|pane| pane.surface != *surface) {
            _ = self.0.remove(&id);
        }

        match (step(self.0.get(&id).map(|pane| &pane.glass), wants), wants) {
            (Step::Remove, _) => {
                _ = self.0.remove(&id);
                set_transparent(false);
            }
            (Step::Repeat, _) => {
                if let Some(pane) = self.0.get(&id) {
                    surface.set_opaque_region(Some(&pane.opaque));
                }
            }
            (Step::Declare, Some(glass)) => {
                let Some(global) = GLOBAL.get() else {
                    self.1 = self.1.saturating_add(1);
                    return self.1 > PATIENCE;
                };
                let Some(global) = global else {
                    return true;
                };
                let opaque = global.region(&glass.opaque);
                let blur = global.region(&glass.blur);
                match self.0.get_mut(&id) {
                    Some(pane) => {
                        pane.effect.set_blur_region(Some(&blur));
                        surface.set_opaque_region(Some(&opaque));
                        std::mem::replace(&mut pane.opaque, opaque).destroy();
                        pane.glass = glass.clone();
                    }
                    None => {
                        // Before the region: it takes back the one there is.
                        set_transparent(true);
                        surface.set_opaque_region(Some(&opaque));
                        let effect = global.effects.get_background_effect(
                            surface,
                            &global.queue,
                            (),
                        );
                        effect.set_blur_region(Some(&blur));
                        _ = self.0.insert(
                            id,
                            Pane {
                                surface: surface.clone(),
                                effect,
                                opaque,
                                glass: glass.clone(),
                            },
                        );
                    }
                }
                blur.destroy();
            }
            (Step::Declare | Step::Nothing, _) => {}
        }
        true
    }
}

impl Global {
    fn region(&self, rectangles: &[Rectangle]) -> WlRegion {
        let region = self.compositor.create_region(&self.queue, ());
        for r in rectangles {
            region.add(
                r.x.round() as i32,
                r.y.round() as i32,
                r.width.round() as i32,
                r.height.round() as i32,
            );
        }
        region
    }
}

macro_rules! without_events {
    ($($interface:ty),*) => {$(
        impl Dispatch<$interface, (), SctkState> for SctkState {
            fn event(
                _: &mut Self,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                // The capabilities are for `BlurSurface`: without the one,
                // the region is ignored.
            }
        }
    )*};
}

without_events!(ExtBackgroundEffectManagerV1, WlCompositor);

#[cfg(test)]
mod tests {
    use super::super::commands::glass::{glass, set_glass};
    use super::*;

    fn pane(width: f32) -> Glass {
        Glass {
            blur: vec![Rectangle { x: 0.0, y: 0.0, width, height: 9.0 }],
            opaque: vec![Rectangle { x: width, y: 0.0, width: 9.0, height: 9.0 }],
        }
    }

    #[test]
    fn the_opaque_part_is_said_before_every_commit() {
        let (a, b) = (pane(5.0), pane(6.0));
        assert_eq!(step(None, None), Step::Nothing);
        assert_eq!(step(None, Some(&a)), Step::Declare);
        assert_eq!(step(Some(&a), Some(&a)), Step::Repeat);
        assert_eq!(step(Some(&a), Some(&b)), Step::Declare);
        assert_eq!(step(Some(&a), None), Step::Remove);
    }

    #[test]
    fn a_window_has_the_glass_declared_last() {
        let id = window::Id::unique();
        assert_eq!(glass(id), None);
        set_glass(id, Some(pane(5.0)));
        set_glass(id, Some(pane(6.0)));
        assert_eq!(glass(id), Some(pane(6.0)));
        assert_eq!(glass(window::Id::unique()), None);
        set_glass(id, None);
        assert_eq!(glass(id), None);
    }
}
