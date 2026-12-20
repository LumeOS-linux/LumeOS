use std::sync::Mutex;
use std::sync::Arc;
use cctk::sctk::shell::xdg::popup::PopupConfigure;
use cctk::sctk::shell::xdg::popup::Popup;
use iced_runtime::{platform_specific, core::window::Id};
use wayland_client::protocol::wl_surface::WlSurface;

use crate::event_loop::state::Common;
use crate::event_loop::state::SctkPopupData;
use crate::platform_specific::wayland::handlers::wp_fractional_scaling::SurfaceFractionalScale;

#[derive(Debug, Default)]
pub struct PopupManager {
    chains: Vec<Vec<SctkPopup>>,
}

impl PopupManager {
    pub(crate) fn popups(&self) -> impl Iterator<Item = &SctkPopup> {
        self.chains.iter().map(|c| c.iter()).flatten()
    }

    pub(crate) fn chain_for_popup_mut(
        &mut self,
        id: &WlSurface,
    ) -> Option<(&mut Vec<SctkPopup>, usize)> {
        let pos = self.chains.iter().enumerate().find_map(move |(pos, c)| {
            if let Some(pop_pos) =
                c.into_iter().position(|p| p.popup.wl_surface() == id)
            {
                Some((pos, pop_pos))
            } else {
                None
            }
        });

        pos.map(|pos| (&mut self.chains[pos.0], pos.1))
    }

    pub(crate) fn chain_for_popup(
        &self,
        id: &WlSurface,
    ) -> Option<(&Vec<SctkPopup>, usize)> {
        let pos = self.chains.iter().enumerate().find_map(move |(pos, c)| {
            if let Some(pop_pos) =
                c.into_iter().position(|p| p.popup.wl_surface() == id)
            {
                Some((pos, pop_pos))
            } else {
                None
            }
        });

        pos.map(|pos| (&self.chains[pos.0], pos.1))
    }

    pub(crate) fn popup(&self, id: &WlSurface) -> Option<&SctkPopup> {
        self.chains.iter().find_map(move |c| {
            c.into_iter().find(|p| p.popup.wl_surface() == id)
        })
    }

    pub(crate) fn popup_mut(
        &mut self,
        id: &WlSurface,
    ) -> Option<&mut SctkPopup> {
        self.chains.iter_mut().find_map(move |c| {
            c.into_iter().find(|p| p.popup.wl_surface() == id)
        })
    }

    pub(crate) fn popup_id(&self, id: Id) -> Option<&SctkPopup> {
        self.chains
            .iter()
            .find_map(move |c| c.into_iter().find(|p| p.data.id == id))
    }

    pub(crate) fn popup_id_mut(&mut self, id: Id) -> Option<&mut SctkPopup> {
        self.chains
            .iter_mut()
            .find_map(move |c| c.into_iter().find(|p| p.data.id == id))
    }

    /// lume: the popups opened right from a surface. There may be many: a menu,
    /// next to a tooltip.
    pub(crate) fn opened_from(&self, parent: &WlSurface) -> Vec<Id> {
        opened_from(
            self.popups().map(|p| (p.data.id, p.data.parent.wl_surface())),
            parent,
        )
    }

    pub(crate) fn active_grab(&self) -> Option<&SctkPopup> {
        self.chains
            .iter()
            .find_map(|c| c.into_iter().rev().find(|p| p.data.grab))
    }

    pub(crate) fn root_grab(&self) -> Option<&SctkPopup> {
        self.chains
            .iter()
            .find_map(|c| c.into_iter().find(|p| p.data.grab))
    }

    pub(crate) fn push(&mut self, popup: SctkPopup) {
        if let Some((chain, _pos)) =
            self.chain_for_popup_mut(popup.data.parent.wl_surface())
        {
            // lume: not always from the last one, see `goes_with`.
            chain.push(popup);
        } else {
            if let Some(empty) = self.chains.iter_mut().find(|c| c.is_empty()) {
                empty.push(popup);
            } else {
                self.chains.push(vec![popup]);
            }
        }
    }

    pub(crate) fn remove(
        &mut self,
        popup: &WlSurface,
    ) -> Option<impl Iterator<Item = SctkPopup>> {
        let (chain, mut pos) = self.chain_for_popup_mut(popup)?;
        while let Some(parent) = chain[..pos].iter().position(|p| {
            p.close_with_children
                && p.popup.wl_surface() == chain[pos].data.parent.wl_surface()
        }) {
            pos = parent;
        }

        Some(take_with_children(chain, pos).into_iter())
    }

    pub(crate) fn remove_ignore_children(
        &mut self,
        popup: &WlSurface,
    ) -> Option<impl Iterator<Item = SctkPopup>> {
        let (chain, pos) = self.chain_for_popup_mut(popup)?;

        Some(take_with_children(chain, pos).into_iter())
    }
}

/// lume: takes a popup out of its chain, with every one that was opened from it.
/// The last opened come first: a popup is destroyed before its parent.
fn take_with_children(chain: &mut Vec<SctkPopup>, pos: usize) -> Vec<SctkPopup> {
    let popups: Vec<_> = chain
        .iter()
        .map(|p| (p.popup.wl_surface(), p.data.parent.wl_surface()))
        .collect();

    goes_with(&popups, pos)
        .into_iter()
        .rev()
        .map(|pos| chain.remove(pos))
        .collect()
}

/// lume: where in a chain are the popup at `pos` and those that go with it, each
/// popup given along with the parent it comes after. Next to them there may be
/// others, that were opened from the same parent and stay.
fn goes_with<S: PartialEq>(popups: &[(S, S)], pos: usize) -> Vec<usize> {
    let mut gone = vec![pos];
    for (i, (_, parent)) in popups.iter().enumerate().skip(pos + 1) {
        if gone.iter().any(|gone| popups[*gone].0 == *parent) {
            gone.push(i);
        }
    }
    gone
}

fn opened_from<S: PartialEq>(
    popups: impl Iterator<Item = (Id, S)>,
    parent: S,
) -> Vec<Id> {
    popups
        .filter_map(|(id, from)| (from == parent).then_some(id))
        .collect()
}

#[derive(Debug)]
pub struct SctkPopup {
    pub(crate) popup: Popup,
    pub(crate) last_configure: Option<PopupConfigure>,
    pub(crate) _pending_requests:
        Vec<platform_specific::wayland::popup::Action>,
    pub(crate) data: SctkPopupData,
    pub(crate) common: Arc<Mutex<Common>>,
    pub(crate) wp_fractional_scale: Option<SurfaceFractionalScale>,
    pub(crate) close_with_children: bool,
}

impl SctkPopup {
    pub(crate) fn set_size(&mut self, w: u32, h: u32, token: u32) {
        let guard = self.common.lock().unwrap();
        if guard.size.width == w && guard.size.height == h {
            return;
        }
        drop(guard);
        // update geometry
        self.popup
            .xdg_surface()
            .set_window_geometry(0, 0, w as i32, h as i32);
        self.update_viewport(w, h);
        // update positioner
        self.data.positioner.set_size(w as i32, h as i32);
        self.popup.reposition(&self.data.positioner, token);
    }

    pub(crate) fn update_viewport(&mut self, w: u32, h: u32) {
        let common = self.common.lock().unwrap();
        if common.size.width == w && common.size.height == h {
            return;
        }
        if let Some(viewport) = common.wp_viewport.as_ref() {
            // Set inner size without the borders.
            viewport.set_destination(w as i32, h as i32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_popup_opened_from_a_surface_goes_with_it() {
        let [menu, submenu, tooltip, other] =
            std::array::from_fn(|_| Id::unique());
        // Who was opened from whom: the surfaces are 1 and 2, the menu is 3.
        let popups = [(menu, 1), (submenu, 3), (other, 2), (tooltip, 1)];

        // The submenu is for the chain of the menu to close, before it.
        assert_eq!(opened_from(popups.into_iter(), 1), [menu, tooltip]);
        assert!(opened_from(popups.into_iter(), 4).is_empty());
    }

    #[test]
    fn a_popup_takes_those_opened_from_it_and_no_other() {
        // Each with its parent: the menu 1 of the window 0, its submenu 2, a
        // tooltip 3 of the menu, and what came out of each of those.
        let chain = [(1, 0), (2, 1), (3, 1), (4, 2), (5, 3), (6, 4)];

        assert_eq!(goes_with(&chain, 1), [1, 3, 5]);
        assert_eq!(goes_with(&chain, 2), [2, 4]);
        assert_eq!(goes_with(&chain, 5), [5]);
        assert_eq!(goes_with(&chain, 0), [0, 1, 2, 3, 4, 5]);
    }
}
