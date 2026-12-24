// SPDX-License-Identifier: GPL-3.0-only
//! The screen's colour filter, through lume-comp's `cosmic_a11y_manager_v1` (version 2).
//!
//! A connection of its own, used from the engine's thread only: a read is a roundtrip
//! (the compositor tells the filter on bind and on each change), a write sends the
//! filter with the `inverted` that is there now and waits until the compositor says so.
//! lume-comp keeps the filter in its config, so a gray left behind outlives a restart:
//! that is why the engine pays its debts on start.

use cosmic_protocols::a11y::v1::client::cosmic_a11y_manager_v1::{
    self, ActiveState, CosmicA11yManagerV1, Filter,
};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};

#[derive(Default)]
struct Told {
    inverted: Option<WEnum<ActiveState>>,
    filter: Option<WEnum<Filter>>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Told {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<CosmicA11yManagerV1, ()> for Told {
    fn event(
        told: &mut Self,
        _: &CosmicA11yManagerV1,
        event: cosmic_a11y_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            cosmic_a11y_manager_v1::Event::ScreenFilter { inverted, filter } => {
                told.inverted = Some(inverted);
                told.filter = Some(filter);
            }
            cosmic_a11y_manager_v1::Event::ScreenFilter2 { inverted, filter, .. } => {
                told.inverted = Some(inverted);
                told.filter = Some(filter);
            }
            _ => {}
        }
    }
}

struct Link {
    _conn: Connection,
    queue: EventQueue<Told>,
    manager: CosmicA11yManagerV1,
    told: Told,
}

/// The filter, by name: `none`, `greyscale`, `protanopia`, `deuteranopia`, `tritanopia`, `unknown`.
#[derive(Default)]
pub struct ScreenFilter {
    link: Option<Link>,
}

pub fn name(f: WEnum<Filter>) -> &'static str {
    match f {
        WEnum::Value(Filter::Disabled) => "none",
        WEnum::Value(Filter::Greyscale) => "greyscale",
        WEnum::Value(Filter::DaltonizeProtanopia) => "protanopia",
        WEnum::Value(Filter::DaltonizeDeuteranopia) => "deuteranopia",
        WEnum::Value(Filter::DaltonizeTritanopia) => "tritanopia",
        _ => "unknown",
    }
}

fn of(name: &str) -> Option<Filter> {
    Some(match name {
        "none" => Filter::Disabled,
        "greyscale" => Filter::Greyscale,
        "protanopia" => Filter::DaltonizeProtanopia,
        "deuteranopia" => Filter::DaltonizeDeuteranopia,
        "tritanopia" => Filter::DaltonizeTritanopia,
        _ => return None,
    })
}

impl ScreenFilter {
    fn link(&mut self) -> Result<&mut Link, String> {
        if self.link.is_none() {
            let conn = Connection::connect_to_env().map_err(|e| format!("wayland: {e}"))?;
            let (globals, mut queue) = registry_queue_init::<Told>(&conn).map_err(|e| format!("wayland: {e}"))?;
            let qh = queue.handle();
            let manager: CosmicA11yManagerV1 =
                globals.bind(&qh, 2..=2, ()).map_err(|e| format!("no screen filter here: {e}"))?;
            let mut told = Told::default();
            queue.roundtrip(&mut told).map_err(|e| format!("wayland: {e}"))?;
            self.link = Some(Link { _conn: conn, queue, manager, told });
        }
        Ok(self.link.as_mut().unwrap())
    }

    /// Runs `f` on the link; a broken one is dropped, and made again once.
    fn with<T>(&mut self, mut f: impl FnMut(&mut Link) -> Result<T, String>) -> Result<T, String> {
        let first = self.link().and_then(&mut f);
        if first.is_ok() {
            return first;
        }
        self.link = None;
        self.link().and_then(f)
    }

    /// The filter on now, and whether the colours are inverted.
    pub fn read(&mut self) -> Result<(String, bool), String> {
        self.with(|l| {
            l.queue.roundtrip(&mut l.told).map_err(|e| format!("wayland: {e}"))?;
            let filter = l.told.filter.ok_or("the compositor did not tell the filter")?;
            let inverted = matches!(l.told.inverted, Some(WEnum::Value(ActiveState::Enabled)));
            Ok((name(filter).to_string(), inverted))
        })
    }

    /// Sets the filter, keeping the `inverted` that is there.
    pub fn write(&mut self, filter: &str) -> Result<(), String> {
        let want = of(filter).ok_or_else(|| format!("not a filter: {filter}"))?;
        self.with(|l| {
            l.queue.roundtrip(&mut l.told).map_err(|e| format!("wayland: {e}"))?;
            let inverted = match l.told.inverted {
                Some(WEnum::Value(ActiveState::Enabled)) => ActiveState::Enabled,
                _ => ActiveState::Disabled,
            };
            l.manager.set_screen_filter(inverted, want);
            l.queue.roundtrip(&mut l.told).map_err(|e| format!("wayland: {e}"))?;
            match l.told.filter {
                Some(WEnum::Value(f)) if f == want => Ok(()),
                other => Err(format!("the compositor kept {}", other.map_or("nothing", name))),
            }
        })
    }
}
