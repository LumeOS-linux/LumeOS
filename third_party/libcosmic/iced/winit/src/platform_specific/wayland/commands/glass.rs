//! lume: glass under a part of a window.
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use iced_runtime::core::{Rectangle, window};

/// A window that is see-through in part, over the compositor's blur.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Glass {
    /// Where what is behind it is blurred (`ext-background-effect`).
    pub blur: Vec<Rectangle>,
    /// Where it is opaque (`wl_surface.set_opaque_region`): the compositor
    /// still leaves out what is behind.
    pub opaque: Vec<Rectangle>,
}

static WANTED: Mutex<Option<HashMap<window::Id, Glass>>> = Mutex::new(None);

/// Declares the glass of a window, or none: then it is opaque all over. For a
/// window that may not be there yet.
///
/// No task, and no commit of its own: it goes with the next frame of the
/// window, the one that draws the see-through part. Called in the program's
/// `update` together with what its `view` draws from, the compositor never has
/// the one without the other.
pub fn set_glass(id: window::Id, glass: Option<Glass>) {
    let mut wanted = WANTED.lock().unwrap_or_else(PoisonError::into_inner);
    match glass {
        Some(glass) => {
            _ = wanted.get_or_insert_default().insert(id, glass);
        }
        None => {
            if let Some(wanted) = wanted.as_mut() {
                _ = wanted.remove(&id);
            }
        }
    }
}

/// What was declared last for a window.
pub fn glass(id: window::Id) -> Option<Glass> {
    WANTED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()?
        .get(&id)
        .cloned()
}
