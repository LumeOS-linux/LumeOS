//! The brightness OSD: the volume OSD's twin (same capsule, corner, fade and
//! hold, the sun.max.fill symbol) for the built-in panel's backlight. It shows when
//! the backlight MOVES, whatever moved it (the brightness keys run
//! brightnessctl straight from Hyprland and never reach the shell): the
//! `backlight` service bumps `stepped` on the kernel's uevent. Hidden while
//! the Control Center or the Display popover, which show the level, is open.
//! A piece: shown only while `rust_owns` lists `osd-brightness`.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::Rectangle;
use cosmic::widget;

use super::volume_osd::{Osd, card, hold, symbol};
use super::{Geometry, Overlay, OverlayCx, Screen, Shared};

#[derive(Debug, Clone)]
pub enum Msg {
    Hide(u64),
    Settle(u64),
    Step,
}

/// The surfaces that already show the brightness.
const SUPPRESS: &[&str] = &["cc", "display"];

#[derive(Default)]
pub struct BrightnessOsd {
    osd: Osd,
    /// The backlight service's `stepped` last seen.
    stepped: u64,
}

impl Overlay for BrightnessOsd {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_brightness_osd";
    const PIECE: Option<&'static str> = Some("osd-brightness");
    const HIDE_UNDER: &'static [&'static str] = SUPPRESS;
    const SERVICES: &'static [&'static str] = &["backlight"];

    fn view_affected_by(&self, changed: &'static str) -> bool {
        changed == "backlight" && self.osd.is_shown()
    }

    fn draws_on(&self, output: &str) -> bool {
        self.osd.shown_on(output)
    }

    fn outputs(&self) -> Vec<String> {
        self.osd.outputs()
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        self.osd.geometry(screen)
    }

    fn input(&self, _: &str) -> Vec<Rectangle> {
        Vec::new()
    }

    fn blur_region(&self, output: &str, geometry: Geometry) -> Option<Vec<Rectangle>> {
        self.osd.blur_region(output, geometry)
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if changed == "settings" {
            self.osd.set_island_hud(cx.shared.config.island_huds);
            return Task::none();
        }
        if changed != "backlight" {
            return Task::none();
        }
        let stepped = cx.shared.sv.backlight.stepped;
        if stepped == self.stepped {
            return Task::none();
        }
        self.stepped = stepped;
        if !Self::PIECE.is_some_and(|p| cx.shared.sv.pieces.owns(p)) {
            return Task::none();
        }
        if SUPPRESS.iter().any(|s| cx.is_open(s)) {
            self.osd.drop_now();
            return Task::none();
        }
        match self.osd.show(cx.shared) {
            Some(epoch) => hold(epoch, Msg::Hide),
            None => Task::none(),
        }
    }

    fn update(&mut self, msg: Msg, _: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Hide(epoch) => return self.osd.hide(epoch, Msg::Settle),
            Msg::Settle(epoch) => self.osd.settle(epoch),
            Msg::Step => self.osd.frame(),
        }
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let busy = self.osd.animating();
        let Some(opacity) = self.osd.opacity(output) else { return widget::Space::new().into() };
        let level = shared.sv.backlight.level;
        self.osd.watch(card(&self.osd, &shared.look, opacity, symbol::SUN_MAX_FILL, level, false), busy, Msg::Step)
    }

    fn take_absorbed(&mut self) -> bool {
        self.osd.take_absorbed()
    }
}
