//! The pages, one module each, all on the same contract:
//!
//! ```ignore
//! pub struct Page { .. }
//! #[derive(Debug, Clone)] pub enum Msg { .. }
//! impl Page {
//!     /// Built on the first visit (state, and the first read as a Task).
//!     pub fn new(ctx: &Ctx) -> (Page, Task<Msg>);
//!     /// Every time the page comes on screen (refresh what may be stale).
//!     pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg>;
//!     pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg>;
//!     /// The page's blocks (`widgets::page`); the window scrolls it and
//!     /// keeps it within the page column.
//!     pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg>;
//!     /// Only subscribed while the page is on screen and the window open:
//!     /// nothing of a page runs while it is not seen.
//!     pub fn subscription(&self) -> Subscription<Msg>;
//! }
//! ```
//!
//! A page touches only its own file: registering it is one line below,
//! already there for all of them.

use std::cell::Cell;
use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::{Subscription, Task};

use crate::look::Look;
use crate::sections::Section;
use lume_settings_core::store::Store;

/// Live `(offset, viewport_height)` of the outer `PAGE_SCROLL` `FastWheel`,
/// mirrored via a zero-message `Cell` so virtualized pages can sync their
/// active row window on frame 0 when returning to the page.
#[derive(Debug, Clone, Default)]
pub struct PageScroll(Rc<Cell<(f32, f32)>>, Rc<Cell<f32>>);

impl PageScroll {
    pub fn get(&self) -> (f32, f32) {
        self.0.get()
    }

    /// With where the page begins in the window, not scrolled: under the bar
    /// in the new look, at the window's top today.
    pub fn set(&self, offset: f32, viewport_h: f32, page_top: f32) {
        self.0.set((offset, viewport_h));
        self.1.set(page_top);
    }

    /// How much of what begins at `top` in the window, not scrolled, went past
    /// the page's top.
    pub fn past(&self, top: f32) -> f32 {
        (self.0.get().0 + self.1.get() - top).max(0.0)
    }

    pub fn reset(&self) {
        self.0.set((0.0, 0.0));
    }
}

/// What every page may read (and write: the store).
pub struct Ctx {
    pub store: Store,
    pub look: Look,
    /// Set by a page to send the window to another section (taken by the
    /// window after the page's update).
    pub goto: Option<Section>,
    /// Live `(offset, viewport_height)` of `PAGE_SCROLL`.
    pub page_scroll: PageScroll,
}

impl Ctx {
    /// Writes a key of settings.json, logging a refused or failed write.
    pub fn set(&mut self, key: &str, value: serde_json::Value) {
        if let Err(e) = self.store.set(key, value) {
            log::warn!("settings.json {key}: {e}");
        }
    }

    /// Writes a single field inside an object of settings.json, logging on error.
    pub fn set_in_object(&mut self, object_key: &str, field: &str, value: serde_json::Value) {
        if let Err(e) = self.store.set_in_object(object_key, field, value) {
            log::warn!("settings.json {object_key}.{field}: {e}");
        }
    }
}

/// The Window Switcher page's live preview (the bar's switcher, in miniature).
pub mod switcher_preview;

/// Keyboard pointer speeds (`tuning.toml`), shown on the Mouse page.
pub mod free_pointer;

macro_rules! pages {
    ($($variant:ident => $module:ident),* $(,)?) => {
        $(pub mod $module;)*

        #[derive(Debug, Clone)]
        pub enum PageMsg {
            $($variant($module::Msg),)*
        }

        /// Every page, built on its first visit and kept.
        #[derive(Default)]
        pub struct Pages {
            $($module: Option<$module::Page>,)*
        }

        impl Pages {
            /// `section` comes on screen: built if new, else told it is shown.
            pub fn show(&mut self, section: Section, ctx: &Ctx) -> Task<PageMsg> {
                match section {
                    $(Section::$variant => match &mut self.$module {
                        Some(p) => p.shown(ctx).map(PageMsg::$variant),
                        slot @ None => {
                            let (p, task) = $module::Page::new(ctx);
                            *slot = Some(p);
                            task.map(PageMsg::$variant)
                        }
                    },)*
                }
            }

            pub fn update(&mut self, msg: PageMsg, ctx: &mut Ctx) -> Task<PageMsg> {
                match msg {
                    $(PageMsg::$variant(m) => match &mut self.$module {
                        Some(p) => p.update(m, ctx).map(PageMsg::$variant),
                        None => Task::none(),
                    },)*
                }
            }

            pub fn view<'a>(&'a self, section: Section, ctx: &'a Ctx) -> Option<Element<'a, PageMsg>> {
                match section {
                    $(Section::$variant => self.$module.as_ref().map(|p| p.view(ctx).map(PageMsg::$variant)),)*
                }
            }

            pub fn has_modal(&self, section: Section) -> bool {
                match section {
                    Section::Wifi => self.wifi.as_ref().is_some_and(|p| p.modal_open()),
                    Section::Displays => self.displays.as_ref().is_some_and(|p| p.confirming()),
                    Section::Bluetooth => self.bluetooth.as_ref().is_some_and(|p| p.modal_open()),
                    Section::Updates => self.updates.as_ref().is_some_and(|p| p.modal_open()),
                    Section::Appearance => self.appearance.as_ref().is_some_and(|p| p.picker_open()),
                    Section::Decorations => self.decorations.as_ref().is_some_and(|p| p.picker_open()),
                    Section::Devices => self.devices.as_ref().is_some_and(|p| p.modal_open()),
                    Section::Shortcuts => self.shortcuts.as_ref().is_some_and(|p| p.modal_open()),
                    _ => false,
                }
            }

            #[cfg(test)]
            pub(crate) fn stage(&mut self, section: Section, which: &str) {
                match section {
                    Section::Wifi => self.wifi.as_mut().unwrap().stage(which),
                    Section::Bluetooth => self.bluetooth.as_mut().unwrap().stage(which),
                    Section::Updates => self.updates.as_mut().unwrap().stage(which),
                    Section::Displays => self.displays.as_mut().unwrap().stage(which),
                    Section::Devices => self.devices.as_mut().unwrap().stage(which),
                    Section::Shortcuts => self.shortcuts.as_mut().unwrap().stage(which),
                    _ => {}
                }
            }

            /// What Escape says to the question `section` has over it.
            pub fn dismissal(&self, section: Section) -> Option<PageMsg> {
                match section {
                    Section::Bluetooth => self.bluetooth.as_ref().and_then(|p| p.dismissal()).map(PageMsg::Bluetooth),
                    Section::Updates => self.updates.as_ref().and_then(|p| p.dismissal()).map(PageMsg::Updates),
                    _ => None,
                }
            }

            /// Whether `section` has a secret to show: `private_title` decides when.
            pub fn wants_secret(&self, section: Section) -> bool {
                match section {
                    Section::Wifi => self.wifi.as_ref().is_some_and(|p| p.wants_secret()),
                    Section::Devices => self.devices.as_ref().is_some_and(|p| p.wants_secret()),
                    _ => false,
                }
            }

            /// The compositor records no key any more. Whether it was.
            pub fn end_recording(&mut self) -> bool {
                self.shortcuts.as_mut().is_some_and(|p| p.end_recording())
            }

            pub fn allow_secret(&mut self, allowed: bool) {
                if let Some(p) = &mut self.wifi {
                    p.secret_allowed = allowed;
                }
                if let Some(p) = &mut self.devices {
                    p.secret_allowed = allowed;
                }
            }

            pub fn modal<'a>(&'a self, section: Section, ctx: &'a Ctx) -> Option<Element<'a, PageMsg>> {
                match section {
                    Section::Wifi => self
                        .wifi
                        .as_ref()
                        .and_then(|p| p.modal_overlay(&ctx.look))
                        .map(|el| el.map(PageMsg::Wifi)),
                    Section::Bluetooth => self
                        .bluetooth
                        .as_ref()
                        .and_then(|p| p.modal_overlay(&ctx.look))
                        .map(|el| el.map(PageMsg::Bluetooth)),
                    Section::Updates => self
                        .updates
                        .as_ref()
                        .and_then(|p| p.modal_overlay(&ctx.look))
                        .map(|el| el.map(PageMsg::Updates)),
                    Section::Displays => self
                        .displays
                        .as_ref()
                        .and_then(|p| p.confirm_overlay(&ctx.look))
                        .map(|el| el.map(PageMsg::Displays)),
                    Section::Appearance => self
                        .appearance
                        .as_ref()
                        .and_then(|p| p.picker_overlay(&ctx.look))
                        .map(|el| el.map(PageMsg::Appearance)),
                    Section::Decorations => self
                        .decorations
                        .as_ref()
                        .and_then(|p| p.picker_overlay(&ctx.look))
                        .map(|el| el.map(PageMsg::Decorations)),
                    Section::Devices => self
                        .devices
                        .as_ref()
                        .and_then(|p| p.modal_overlay(&ctx.look))
                        .map(|el| el.map(PageMsg::Devices)),
                    Section::Shortcuts => self
                        .shortcuts
                        .as_ref()
                        .and_then(|p| p.modal_overlay(&ctx.look))
                        .map(|el| el.map(PageMsg::Shortcuts)),
                    _ => None,
                }
            }

            /// `section` goes off screen (another page, or the window hidden):
            /// its subscription stops, so what lives on it ends here, and a
            /// dialog it had open (a password typed, one revealed) goes.
            pub fn left(&mut self, section: Section) {
                match section {
                    Section::Wifi => {
                        if let Some(p) = &mut self.wifi {
                            p.left();
                        }
                    }
                    Section::Bluetooth => {
                        if let Some(p) = &mut self.bluetooth {
                            p.left();
                        }
                    }
                    Section::Devices => {
                        if let Some(p) = &mut self.devices {
                            p.left();
                        }
                    }
                    Section::Shortcuts => {
                        if let Some(p) = &mut self.shortcuts {
                            p.left();
                        }
                    }
                    Section::Displays => {
                        if let Some(p) = &mut self.displays {
                            p.left();
                        }
                    }
                    Section::Motion => {
                        if let Some(p) = &mut self.motion {
                            p.left();
                        }
                    }
                    _ => {}
                }
            }

            /// The window is going away (see `displays::Page::before_exit`).
            pub fn before_exit(&self) {
                if let Some(p) = &self.displays {
                    p.before_exit();
                }
            }

            pub fn subscription(&self, section: Section) -> Subscription<PageMsg> {
                match section {
                    $(Section::$variant => match &self.$module {
                        Some(p) => p.subscription().map(PageMsg::$variant),
                        None => Subscription::none(),
                    },)*
                }
            }

            #[cfg(test)]
            pub(crate) fn wifi(&self) -> Option<&wifi::Page> {
                self.wifi.as_ref()
            }

            #[cfg(test)]
            pub(crate) fn devices(&self) -> Option<&devices::Page> {
                self.devices.as_ref()
            }

            #[cfg(test)]
            pub(crate) fn displays(&self) -> Option<&displays::Page> {
                self.displays.as_ref()
            }

            #[cfg(test)]
            pub(crate) fn applications(&self) -> Option<&applications::Page> {
                self.applications.as_ref()
            }

            #[cfg(test)]
            pub(crate) fn shortcuts(&self) -> Option<&shortcuts::Page> {
                self.shortcuts.as_ref()
            }
        }
    };
}

pages! {
    General => general,
    Updates => updates,
    Appearance => appearance,
    Wallpapers => wallpapers,
    Motion => motion,
    Decorations => decorations,
    Shortcuts => shortcuts,
    Multitasking => multitasking,
    Dock => dock,
    DesktopWidgets => desktop_widgets,
    Switcher => switcher,
    Island => island,
    Displays => displays,
    Audio => audio,
    Keyboard => keyboard,
    Mouse => mouse,
    Wifi => wifi,
    Network => network,
    Devices => devices,
    Bluetooth => bluetooth,
    Storage => storage,
    Power => power,
    DateTime => datetime,
    Applications => applications,
    Defaults => defaults,
    Notifications => notifications,
    About => about,
}
