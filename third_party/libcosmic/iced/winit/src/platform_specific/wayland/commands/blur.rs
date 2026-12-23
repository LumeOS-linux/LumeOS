use std::sync::RwLock;

use iced_futures::core::window;
use iced_runtime::{
    self, Action, Task,
    platform_specific::{self, wayland},
    task,
};

pub fn blur(
    id: window::Id,
    blur: Option<Vec<iced_runtime::core::Rectangle>>,
) -> Task<()> {
    task::oneshot(|_| {
        Action::PlatformSpecific(platform_specific::Action::Wayland(
            wayland::Action::BlurSurface(id, blur),
        ))
    })
}

/// The layers, by namespace, that open with no blur; every popup does too.
pub type Without = fn(&str) -> bool;

static WITHOUT: RwLock<Option<Without>> = RwLock::new(None);

/// lume: from now on a popup, and a layer of the namespaces `without` picks,
/// opens asking for no blur, unless [`blur`] was asked for it. None: as
/// always, the compositor decides on what asks for nothing.
pub fn unless_asked(without: Option<Without>) {
    *WITHOUT.write().unwrap_or_else(|e| e.into_inner()) = without;
}

/// What [`unless_asked`] was last told.
pub(crate) fn without() -> Option<Without> {
    *WITHOUT.read().unwrap_or_else(|e| e.into_inner())
}

/// What a new surface asks for, given what was `asked` for it and `without`,
/// of [`unless_asked`]; `namespace` None: a popup.
pub fn at_open(
    without: Option<Without>,
    asked: Option<Vec<iced_runtime::core::Rectangle>>,
    namespace: Option<&str>,
) -> Option<Vec<iced_runtime::core::Rectangle>> {
    asked.or_else(|| {
        without
            .is_some_and(|without| namespace.is_none_or(without))
            .then(Vec::new)
    })
}
