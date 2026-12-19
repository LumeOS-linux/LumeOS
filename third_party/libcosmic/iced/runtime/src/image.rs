//! Allocate images explicitly to control presentation.
use crate::core::image::Handle;
use crate::futures::futures::channel::oneshot;
use crate::task::{self, Task};

pub use crate::core::image::{Allocation, Error, Id};

/// An image action.
#[derive(Debug)]
pub enum Action {
    /// Allocates the given [`Handle`].
    Allocate(Handle, oneshot::Sender<Result<Allocation, Error>>),
    /// Evicts the given image [`Id`]s from the renderer cache.
    Evict(Vec<Id>),
}

/// Allocates an image [`Handle`].
///
/// When you obtain an [`Allocation`] explicitly, you get the guarantee
/// that using a [`Handle`] will draw the corresponding image immediately
/// in the next frame.
pub fn allocate(handle: impl Into<Handle>) -> Task<Result<Allocation, Error>> {
    task::oneshot(|sender| {
        crate::Action::Image(Action::Allocate(handle.into(), sender))
    })
}

/// Evicts the given image [`Id`]s from the renderer cache so their GPU
/// resources are released without waiting for idle cache epochs.
pub fn evict<Message>(ids: impl IntoIterator<Item = Id>) -> Task<Message> {
    let ids: Vec<Id> = ids.into_iter().collect();

    if ids.is_empty() {
        return Task::none();
    }

    task::effect(crate::Action::Image(Action::Evict(ids)))
}
