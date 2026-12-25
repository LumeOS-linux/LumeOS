// SPDX-License-Identifier: GPL-3.0-or-later
//! The phone's routines in the Control Center, in the new look alone: a tile
//! each, on the card of the others, turned on and off by a press. They are
//! edited with the other controls, and kept apart from them in settings.json.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, mouse};
use cosmic::widget::{self, container, mouse_area, text};
use lume_routines::pick::{self, Asks};
use lume_routines::state::{Device, Routine, State};
use lume_routines::words::{self, Icon, Press, Said, Tone};
use lume_routines::{ask, words::icon};
use lume_ui::palette::atop;

use super::nevoa::{self, lined};
use super::{BADGE_BLEED, BADGE_OFFSET, DISC_SIZE, GRID_W, TILE_ROW_GAP, slot_origin, slot_width, tile_h};
use crate::Look;
use crate::surfaces::{Shared, kit};

pub(super) const ORDER: &str = "cc_routine_order";
pub(super) const HIDDEN: &str = "cc_routine_hidden";

/// Which are shown, as settings.json has them (`<device>/<id>`).
#[derive(Debug, Default, Clone, PartialEq)]
pub(super) struct Chosen {
    pub order: Vec<String>,
    pub hidden: Vec<String>,
}

impl Chosen {
    pub fn from_keys<'v>(get: &impl Fn(&str) -> Option<&'v serde_json::Value>) -> Chosen {
        let list = |key: &str| {
            let mut out: Vec<String> = Vec::new();
            for item in get(key).and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()) {
                if !out.iter().any(|k| k == item) {
                    out.push(item.to_string());
                }
            }
            out
        };
        Chosen { order: list(ORDER), hidden: list(HIDDEN) }
    }

    fn shown(&self, state: &State) -> Vec<String> {
        pick::pick(state, &self.order, &self.hidden).0
    }

    /// Those shown stay as `shown` has them, before any other one known of.
    fn put(&mut self, shown: Vec<String>) {
        let rest: Vec<String> = self.order.drain(..).filter(|k| !shown.contains(k)).collect();
        self.order = shown;
        self.order.extend(rest);
    }

    fn hide(&mut self, state: &State, key: &str) {
        // The others stay where they are, and none takes its place.
        let shown = self.shown(state).into_iter().filter(|k| k != key).collect();
        self.put(shown);
        self.hidden.retain(|k| k != key);
        self.hidden.push(key.to_string());
    }

    fn show(&mut self, state: &State, key: &str) {
        let mut shown = self.shown(state);
        self.hidden.retain(|k| k != key);
        if !shown.iter().any(|k| k == key) {
            shown.push(key.to_string());
        }
        self.put(shown);
    }

    /// `key` goes where `to` is.
    fn carry(&mut self, state: &State, key: &str, to: &str) {
        let mut shown = self.shown(state);
        let at = |k: &str| shown.iter().position(|s| s == k);
        let (Some(from), Some(to)) = (at(key), at(to)) else { return };
        let carried = shown.remove(from);
        shown.insert(to, carried);
        self.put(shown);
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    Press(String),
    /// What was asked with that number ended.
    Done(String, u64, bool),
    Rest(String, u64),
    Hide(String),
    Show(String),
    /// Edited: one is held, and carried over another.
    Hold(String),
    Over(String),
    LetGo,
}

/// What came of a message: something to be written in the settings, or the
/// card giving way to a window.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Changed {
    pub saved: bool,
    pub away: bool,
}

#[derive(Default)]
pub(super) struct Routines {
    asks: Asks,
    /// The one held, while they are edited.
    pub held: Option<String>,
    carried: bool,
}

fn told(msg: Msg) -> super::Msg {
    super::Msg::Routine(msg)
}

impl Routines {
    pub fn update(&mut self, msg: Msg, state: &State, chosen: &mut Chosen) -> (Task<super::Msg>, Changed) {
        let saved = (Task::none(), Changed { saved: true, away: false });
        match msg {
            Msg::Press(key) => {
                let Some((d, r)) = pick::find(state, &key) else { return Default::default() };
                match words::said(d, r, self.asks.get(&key), false, false).press {
                    Press::Set(on) => {
                        let n = self.asks.go(&key);
                        let (device, id) = (d.id.clone(), r.id.clone());
                        let task = cosmic::task::future(async move {
                            let ok = ask::set(&device, &id, on).await.is_ok();
                            told(Msg::Done(key, n, ok))
                        });
                        return (task, Changed::default());
                    }
                    Press::Pair => {
                        lume_shell_core::shell::open_settings("devices");
                        return (Task::none(), Changed { saved: false, away: true });
                    }
                    Press::Nothing => {}
                }
            }
            Msg::Done(key, n, ok) => {
                if let Some(n) = self.asks.end(&key, n, ok) {
                    let rest = cosmic::task::future(async move {
                        tokio::time::sleep(ask::FAILED).await;
                        told(Msg::Rest(key, n))
                    });
                    return (rest, Changed::default());
                }
            }
            Msg::Rest(key, n) => self.asks.rest(&key, n),
            Msg::Hide(key) => {
                self.held = None;
                chosen.hide(state, &key);
                return saved;
            }
            Msg::Show(key) => {
                chosen.show(state, &key);
                return saved;
            }
            Msg::Hold(key) => (self.held, self.carried) = (Some(key), false),
            Msg::Over(key) => {
                if let Some(held) = self.held.as_ref().filter(|held| **held != key) {
                    chosen.carry(state, held, &key);
                    self.carried = true;
                }
            }
            Msg::LetGo => {
                if self.held.take().is_some() && std::mem::take(&mut self.carried) {
                    return saved;
                }
            }
        }
        Default::default()
    }

    /// The section, or none while there is none to show.
    pub fn section<'a>(&'a self, shared: &Shared<'a>, chosen: &Chosen, editing: bool) -> Option<Element<'a, super::Msg>> {
        let look = &shared.look;
        let shown = chosen.shown(&shared.sv.routines);
        if shown.is_empty() {
            return None;
        }
        let mut layers: Vec<Element<'a, super::Msg>> = Vec::with_capacity(shown.len() + 1);
        let rows = shown.len().div_ceil(2);
        let (w, h) = (GRID_W + 2.0 * BADGE_BLEED, rows as f32 * (tile_h() + TILE_ROW_GAP) - TILE_ROW_GAP + 2.0 * BADGE_BLEED);
        layers.push(widget::Space::new().width(w).height(h).into());
        for (i, key) in shown.into_iter().enumerate() {
            let Some((d, r)) = pick::find(&shared.sv.routines, &key) else { continue };
            let said = words::said(d, r, self.asks.get(&key), false, false);
            let at = slot_origin(i / 2, 2 * (i % 2));
            // With the room its badge takes out of it, while they are edited.
            let (tile, out) = if editing { (self.edited(look, d, r, said, key), 0.0) } else { (tile(look, d, r, said, key), BADGE_BLEED) };
            layers.push(pin(tile).x(at.x + out).y(at.y + out).overflow(true).into());
        }
        let grid: Element<'a, super::Msg> = stack(layers).width(w).height(h).into();
        let grid = if editing {
            mouse_area(grid).on_release(told(Msg::LetGo)).on_exit(told(Msg::LetGo)).into()
        } else {
            grid
        };
        let edit = lined(text(if editing { "Done" } else { "Edit" }), 15.0)
            .size(lume_ui::text::px(11.5))
            .class(cosmic::style::Text::Color(look.fg));
        let edit = nevoa::veiled(look, container(edit).padding([2, 8]), None, look.fg, [8.0; 4], super::Msg::EditControls);
        let heading = widget::row::with_children(vec![
            lined(text("Routines"), 15.0)
                .size(lume_ui::text::px(12.0))
                // A heading's bold, as "Display" and "Sound" beside it have.
                .font(lume_ui::text::Style::Headline.font_emphasized())
                .class(cosmic::style::Text::Color(look.fg))
                .width(Length::Fill)
                .into(),
            edit.into(),
        ])
        .align_y(Alignment::Center);
        // The words where the cards' are, and the button by their edge.
        let heading = container(heading).padding(Padding { top: BADGE_BLEED, right: BADGE_BLEED + 4.0, bottom: 2.0, left: BADGE_BLEED + 4.0 });
        Some(widget::column::with_children(vec![heading.into(), grid]).into())
    }

    /// One while they are edited: carried to another's place, and taken away.
    fn edited<'a>(&self, look: &Look, d: &Device, r: &Routine, said: Said, key: String) -> Element<'a, super::Msg> {
        let held = self.held.as_ref() == Some(&key);
        let [_, pressed] = nevoa::tile_veils(look);
        let veil = if held { pressed } else { Color::TRANSPARENT };
        let radius = nevoa::tile_radius();
        let face = container(face(look, d, r, said)).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(veil.into()),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })));
        let tile = mouse_area(nevoa::on_card(look, face))
            .interaction(if held { mouse::Interaction::Grabbing } else { mouse::Interaction::Grab })
            .on_press(told(Msg::Hold(key.clone())))
            .on_enter(told(Msg::Over(key.clone())));
        let badge = mouse_area(nevoa::remove_badge(look, false)).interaction(mouse::Interaction::Pointer).on_press(told(Msg::Hide(key)));
        let (out, at) = (2.0 * BADGE_BLEED, BADGE_BLEED - BADGE_OFFSET);
        stack![container(tile).padding(BADGE_BLEED), pin(badge).x(at).y(at).overflow(true)]
            .width(slot_width(2) + out)
            .height(tile_h() + out)
            .into()
    }
}

/// One at rest. What a press does nothing to is no button.
fn tile<'a>(look: &Look, d: &Device, r: &Routine, said: Said, key: String) -> Element<'a, super::Msg> {
    let face = face(look, d, r, said);
    if said.press == Press::Nothing {
        return nevoa::on_card(look, face).into();
    }
    let radius = nevoa::tile_radius();
    let button = nevoa::veiled_by(look, face, None, nevoa::tile_veils(look), look.fg, [radius; 4], told(Msg::Press(key)));
    nevoa::on_card(look, button).into()
}

fn symbol(icon: Icon) -> &'static str {
    match icon {
        Icon::Airplane => "airplane",
        Icon::Battery => "battery_saver",
        Icon::Speed => "speedometer",
        Icon::Wallpaper => "image",
        Icon::Routine => "auto_mode",
    }
}

/// Where it runs, on the corner of its symbol.
fn seal<'a>(look: &Look, d: &Device) -> Element<'a, super::Msg> {
    const SIDE: f32 = 17.0;
    let name = match d.id.as_str() {
        "pc" => "desktopcomputer",
        _ if d.name.to_lowercase().contains("tab") => "device_tablet_portrait",
        _ => "device_phone_portrait",
    };
    let (fill, line) = (look.sheet.solid, atop(look.sheet.line, look.sheet.solid));
    nevoa::square(kit::icon(name, 11.0, look.fg), SIDE, SIDE)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(fill.into()),
            border: Border { radius: (SIDE / 2.0).into(), width: 1.0, color: line },
            ..Default::default()
        })))
        .into()
}

fn face<'a>(look: &Look, d: &Device, r: &Routine, said: Said) -> Element<'a, super::Msg> {
    let (fill, ink) = if said.lit { (look.accent, look.control.on_accent) } else { (look.control.fill_2, look.fg) };
    let radius = nevoa::control_radius();
    let disc = nevoa::square(kit::icon(symbol(icon(&r.id)), 20.0, ink), DISC_SIZE, DISC_SIZE).class(cosmic::style::Container::Custom(
        Box::new(move |_| container::Style {
            background: Some(fill.into()),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        }),
    ));
    let disc = stack![disc, pin(seal(look, d)).x(DISC_SIZE - 13.0).y(DISC_SIZE - 13.0).overflow(true)].width(DISC_SIZE).height(DISC_SIZE);
    let sub = match said.tone {
        Tone::Plain => nevoa::sub_on_plate(look),
        Tone::Now => look.on_soft(look.success, nevoa::tile_ground(look)),
        Tone::Waits => look.on_soft(look.warn, nevoa::tile_ground(look)),
    };
    nevoa::wide(disc.into(), nevoa::said(look, words::name(r, false, false), said.words.to_string(), sub))
}

/// Those that can be put back, for the shelf.
pub(super) fn away<'a>(shared: &Shared<'a>, chosen: &Chosen) -> Vec<Element<'a, super::Msg>> {
    let state = &shared.sv.routines;
    let several = state.devices.iter().filter(|d| words::is_shown(d)).count() > 1;
    pick::pick(state, &chosen.order, &chosen.hidden)
        .1
        .into_iter()
        .filter_map(|key| {
            let (d, r) = pick::find(state, &key)?;
            let name = words::name(r, false, false);
            let name = if several { format!("{name} · {}", d.name) } else { name };
            Some(nevoa::chip(&shared.look, kit::icon(symbol(icon(&r.id)), 14.0, shared.look.fg), name, told(Msg::Show(key))))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        let raw = include_str!("../../../../../crates/lume-routines/tests/state-s22.json");
        State { devices: vec![lume_routines::state::parse("s22", raw).unwrap()] }
    }

    #[test]
    fn one_is_taken_away_put_back_and_carried() {
        let state = state();
        let mut chosen = Chosen::default();
        let ids = |c: &Chosen| c.shown(&state).into_iter().map(|k| k.split_once('/').unwrap().1.to_string()).collect::<Vec<_>>();
        chosen.hide(&state, "s22/screen_off_power_save");
        assert_eq!(ids(&chosen), ["screen_off_airplane", "apps_faster", "theme_wallpaper"]);
        chosen.carry(&state, "s22/theme_wallpaper", "s22/screen_off_airplane");
        assert_eq!(ids(&chosen), ["theme_wallpaper", "screen_off_airplane", "apps_faster"]);
        chosen.show(&state, "s22/screen_off_power_save");
        assert_eq!(ids(&chosen), ["theme_wallpaper", "screen_off_airplane", "apps_faster", "screen_off_power_save"]);
        assert!(chosen.hidden.is_empty());
    }

    #[test]
    fn it_is_asked_once_and_a_failure_is_said_for_a_while() {
        let (state, mut chosen, mut routines) = (state(), Chosen::default(), Routines::default());
        let key = "s22/theme_wallpaper".to_string();
        let mut send = |routines: &mut Routines, msg| routines.update(msg, &state, &mut chosen).1;
        send(&mut routines, Msg::Press(key.clone()));
        send(&mut routines, Msg::Press(key.clone()));
        assert_eq!(routines.asks.get(&key), Some(words::Asked::Going));
        send(&mut routines, Msg::Done(key.clone(), 1, false));
        assert_eq!(routines.asks.get(&key), Some(words::Asked::Failed));
        send(&mut routines, Msg::Rest(key.clone(), 2));
        assert_eq!(routines.asks.get(&key), None);
    }
}
