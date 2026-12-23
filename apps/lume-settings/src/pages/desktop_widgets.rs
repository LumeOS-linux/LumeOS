//! Desktop & Widgets: the desktop over the wallpaper (`lume-desktop`), its
//! files and its widgets.
//!
//! Everything is written live to `settings.json` (`lume_settings_core::desktop`)
//! and the desktop, which watches the file, applies it at once: nothing is
//! restarted. What is changed on the desktop itself (a widget dragged to
//! another corner, resized, removed) comes back through the same file, so
//! this page always shows what the desktop has.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Length, Subscription, Task};
use cosmic::widget;
use serde_json::json;

use super::Ctx;
use crate::widgets::{FONT_SUB, card, card_pad_h, group, group_flush, page, row, segmented_control, select, switch_row, text};
use lume_settings_core::desktop::{self as dk, WidgetCorner, WidgetKind, WidgetPref, WidgetSize};

pub struct Page {
    corner_labels: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Enabled(bool),
    Files(bool),
    Widgets(bool),
    Shown(WidgetKind, bool),
    Size(WidgetKind, WidgetSize),
    Corner(WidgetKind, usize),
}

fn kind_label(kind: WidgetKind) -> &'static str {
    match kind {
        WidgetKind::Clock => "Clock",
        WidgetKind::Calendar => "Calendar",
        WidgetKind::System => "System",
        WidgetKind::Battery => "Batteries",
    }
}

fn kind_detail(kind: WidgetKind) -> &'static str {
    match kind {
        WidgetKind::Clock => "The time and the date",
        WidgetKind::Calendar => "Today, or the whole month",
        WidgetKind::System => "Processor, memory and graphics load",
        WidgetKind::Battery => "This computer's battery, the mouse's and the keyboard's",
    }
}

/// The entry of `kind` as the desktop last left it (or as asked here).
fn pref(ctx: &Ctx, kind: WidgetKind) -> WidgetPref {
    dk::pref_of(ctx.store.object(dk::WIDGET_PREFS), kind).unwrap_or_else(|| WidgetPref::absent(kind))
}

/// Writes `kind`'s entry, changed by `change`, keeping its other fields.
fn set_pref(ctx: &mut Ctx, kind: WidgetKind, change: impl FnOnce(&mut WidgetPref)) {
    let mut p = pref(ctx, kind);
    change(&mut p);
    ctx.set_in_object(dk::WIDGET_PREFS, kind.key(), p.to_value());
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page { corner_labels: WidgetCorner::ALL.iter().map(|c| c.label().to_string()).collect() };
        (page, Task::none())
    }

    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        Task::none()
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Enabled(on) => ctx.set(dk::ENABLED, json!(on)),
            Msg::Files(on) => ctx.set(dk::FILES, json!(on)),
            Msg::Widgets(on) => ctx.set(dk::WIDGETS, json!(on)),
            Msg::Shown(kind, on) => set_pref(ctx, kind, |p| p.shown = on),
            Msg::Size(kind, size) => {
                if kind.sizes().contains(&size) {
                    set_pref(ctx, kind, |p| p.size = size);
                }
            }
            Msg::Corner(kind, idx) => {
                if let Some(&corner) = WidgetCorner::ALL.get(idx) {
                    set_pref(ctx, kind, |p| p.corner = corner);
                }
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let store = &ctx.store;
        let enabled = store.bool(dk::ENABLED, dk::ENABLED_DEFAULT);
        let files = store.bool(dk::FILES, dk::FILES_DEFAULT);
        let widgets = store.bool(dk::WIDGETS, dk::WIDGETS_DEFAULT);

        let mut rows: Vec<Element<'a, Msg>> = vec![switch_row(
            "Show desktop",
            Some("Files and widgets over the wallpaper, below every window".into()),
            enabled,
            Msg::Enabled,
            look,
        )];
        if enabled {
            rows.push(switch_row(
                "Show files",
                Some("What is in the Desktop folder, on the main display".into()),
                files,
                Msg::Files,
                look,
            ));
            rows.push(switch_row(
                "Show widgets",
                Some("Cards with live information over the wallpaper".into()),
                widgets,
                Msg::Widgets,
                look,
            ));
        }
        let mut blocks = vec![group_flush("Desktop", card(rows, look), look)];

        if enabled && widgets {
            let mut cards: Vec<Element<'a, Msg>> = Vec::new();
            for kind in WidgetKind::ALL {
                let p = pref(ctx, kind);
                let mut rows: Vec<Element<'a, Msg>> =
                    vec![switch_row(kind_label(kind), Some(kind_detail(kind).into()), p.shown, move |on| Msg::Shown(kind, on), look)];
                if p.shown {
                    let sizes: Vec<(WidgetSize, &'static str)> = kind.sizes().iter().map(|s| (*s, s.label())).collect();
                    rows.push(row("Size", None, segmented_control(&sizes, p.size, move |s| Msg::Size(kind, s), false, look), look));
                    rows.push(row(
                        "Position",
                        Some("The corner it is kept near, on every display it is on".into()),
                        select(&self.corner_labels, Some(p.corner.index()), move |i| Msg::Corner(kind, i), look),
                        look,
                    ));
                }
                cards.push(card(rows, look));
            }
            let hint = widget::container(text::<Msg>(
                "On the desktop, drag a widget to move it, or right-click it to resize or remove it.",
                FONT_SUB,
                look.fg_subtle,
                Weight::Normal,
            ))
            .padding([0.0, card_pad_h()]);
            cards.push(hint.into());
            blocks.push(group("Widgets", widget::column::with_children(cards).spacing(10).width(Length::Fill).into(), look));
        }

        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_words() {
        for kind in WidgetKind::ALL {
            assert!(!kind_label(kind).is_empty() && !kind_detail(kind).is_empty());
        }
    }
}
