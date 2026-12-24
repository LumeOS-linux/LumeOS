// SPDX-License-Identifier: GPL-3.0-or-later
//! The hands that draw the shapes of a scene in the app in front. D18 writes them; until then there are none.

use std::sync::Arc;

use lume_dive_lines::scene::{Area, Shape, Size};
use tokio::sync::Mutex;

use crate::daemon::SharedState;

/// A shape that did not go out.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Missed {
    /// Surely nothing of it is on the screen.
    pub(crate) nothing: bool,
    pub(crate) why: String,
}

pub(crate) enum Lapis {}

impl Lapis {
    pub(crate) async fn take(_: &Arc<Mutex<SharedState>>) -> Option<Self> {
        None
    }

    pub(crate) fn area(&self) -> Area {
        match *self {}
    }

    pub(crate) fn letter(&self, _: Size) -> f64 {
        match *self {}
    }

    pub(crate) async fn draw(&mut self, _: &Arc<Mutex<SharedState>>, _: &Shape, _: &Area) -> Result<(), Missed> {
        match *self {}
    }

    pub(crate) async fn undo(&mut self, _: &Arc<Mutex<SharedState>>) -> Result<(), Missed> {
        match *self {}
    }

    pub(crate) async fn ends(&mut self, _: &Arc<Mutex<SharedState>>) {
        match *self {}
    }
}
