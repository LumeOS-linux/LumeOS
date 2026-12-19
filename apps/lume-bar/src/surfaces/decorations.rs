//! The lume:decorations-opaque shortcut (Super+W, HyprDecorations.qml's
//! `toggleOpaqueFocused`): the focused window fully opaque, or back. Also on
//! the socket: `lume-bar msg decorations opaque`. The work is the service's
//! (lume_shell_core::decorations); the card never opens.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::widget;
use lume_shell_core::decorations;

use super::{Cx, Shared, Surface};

#[derive(Default)]
pub struct Decorations;

#[derive(Debug, Clone)]
pub enum Msg {
    ToggleOpaque,
}

impl Surface for Decorations {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_decorations";
    const WIDTH: f32 = 1.0;
    const MAX_HEIGHT: f32 = 1.0;
    const SERVICES: &'static [&'static str] = &[];
    const SHORTCUTS: &'static [(&'static str, &'static str, &'static str, &'static str)] =
        &[("decorations-opaque", "Focused window: toggle fully opaque", "decorations", "opaque")];

    fn update(&mut self, msg: Msg, _cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::ToggleOpaque => decorations::toggle_opaque(),
        }
        Task::none()
    }

    fn view<'a>(&'a self, _shared: &Shared<'a>) -> Element<'a, Msg> {
        widget::Space::new().into()
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        (verb == "decorations" && arg == "opaque").then_some(Msg::ToggleOpaque)
    }
}
