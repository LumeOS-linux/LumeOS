// SPDX-License-Identifier: GPL-3.0-only
//! macOS Finder-inspired "Show View Options / Visible Columns" floating
//! inspector panel: compact utility titlebar with left close traffic light,
//! crisp macOS blue checkboxes (`Show Columns:`), subtle inline reorder
//! chevrons and drag-to-reorder, folder-scope checkbox, and compact footer
//! (`Use Defaults` / `Done`).

use std::path::PathBuf;
use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, mouse};
use cosmic::widget;
use lume_ui::told;

use crate::Message;
use crate::look::{self, Act};
use crate::viewprefs::{Column, Columns, Place};

/// Compact macOS Finder View Options inspector width.
pub const WIDTH: f32 = 304.0;
const MAX_LIST_H: f32 = 340.0;

const CHECK_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12"><path d="M2.2 6.3 4.8 8.9 9.8 3.3" fill="none" stroke="#ffffff" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const UP_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12"><path d="M2.8 7.5 6 4.3 9.2 7.5" fill="none" stroke="#000000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const DOWN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12"><path d="M2.8 4.5 6 7.7 9.2 4.5" fill="none" stroke="#000000" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const CLOSE_X_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8" viewBox="0 0 8 8"><path d="M1.8 1.8 6.2 6.2M6.2 1.8 1.8 6.2" fill="none" stroke="#4d0000" stroke-width="1.35" stroke-linecap="round"/></svg>"##;

#[derive(Clone, Debug)]
pub enum Event {
    Toggle(Column, bool),
    MoveUp(Column),
    MoveDown(Column),
    /// Hovering a row for subtle macOS highlight & reorder controls.
    Hover(Option<Column>),
    /// Hovering the top-left red utility close dot.
    CloseHover(bool),
    /// A press on a row: it may become a drag.
    Press(Column),
    /// The pointer came over a row (the drop target while dragging).
    Over(Column),
    /// The button came up over a row: a drop there, or a click on it.
    Release(Column),
    /// The button came up anywhere else.
    Cancel,
    OnlyThisFolder(bool),
    Revert,
    Close,
    /// The list scrolled: px hidden above and below.
    Scrolled(f32, f32),
}

pub struct ColumnsDialog {
    pub cols: Columns,
    pub place: Place,
    /// The folder "Only apply to ..." is about.
    pub folder: Option<PathBuf>,
    pub only_this_folder: bool,
    /// The folder had its own columns when the dialog opened.
    pub banner: bool,
    hovered: Option<Column>,
    close_hovered: bool,
    drag: Option<(Column, Option<Column>)>,
    scrolled: (f32, f32),
}

/// What closing the dialog asks the app to do.
pub enum Outcome {
    Folder(PathBuf, Columns),
    Defaults(Columns, Option<PathBuf>),
    /// The trash's columns, or Recents'.
    Place(Place, Columns),
}

impl ColumnsDialog {
    pub fn new(cols: Columns, place: Place, folder: Option<PathBuf>, custom: bool) -> Self {
        Self {
            cols,
            place,
            folder,
            only_this_folder: custom,
            banner: custom,
            hovered: None,
            close_hovered: false,
            drag: None,
            scrolled: (0.0, 0.0),
        }
    }

    pub fn animating(&self) -> bool {
        false
    }

    pub fn prune(&mut self) {}

    /// Applies an event; `Some` when the dialog closes.
    pub fn update(&mut self, event: Event, defaults: Columns) -> Option<Outcome> {
        match event {
            Event::Toggle(col, on) => self.cols.set(col, on),
            Event::MoveUp(col) | Event::MoveDown(col) => {
                let rows: Vec<Column> = self.cols.configurable(self.place).collect();
                if let Some(i) = rows.iter().position(|c| *c == col) {
                    let to = if matches!(event, Event::MoveUp(_)) { i.checked_sub(1) } else { Some(i + 1) };
                    if let Some(to) = to.filter(|&t| t < rows.len()) {
                        self.cols.move_to(col, to, self.place);
                    }
                }
            }
            Event::Hover(col) => self.hovered = col,
            Event::CloseHover(on) => self.close_hovered = on,
            Event::Scrolled(above, below) => self.scrolled = (above, below),
            Event::Press(col) => self.drag = Some((col, None)),
            Event::Over(col) => {
                self.hovered = Some(col);
                if let Some((from, over)) = &mut self.drag {
                    *over = (col != *from).then_some(col);
                }
            }
            Event::Release(col) => match self.drag.take() {
                Some((from, Some(target))) if target == col => {
                    let rows: Vec<Column> = self.cols.configurable(self.place).collect();
                    if let Some(to) = rows.iter().position(|c| *c == target) {
                        self.cols.move_to(from, to, self.place);
                    }
                }
                // Pressed and released on the same row: a click flips it.
                Some((from, None)) if from == col => {
                    self.cols.toggle(col);
                }
                _ => {}
            },
            Event::Cancel => self.drag = None,
            Event::OnlyThisFolder(on) => self.only_this_folder = on,
            Event::Revert => {
                self.cols = defaults.with_widths_of(&self.cols);
                self.only_this_folder = false;
                self.banner = false;
            }
            Event::Close => {
                if matches!(self.place, Place::Trash | Place::Recent) {
                    return Some(Outcome::Place(self.place, self.cols));
                }
                return Some(match (&self.folder, self.only_this_folder) {
                    (Some(dir), true) => Outcome::Folder(dir.clone(), self.cols),
                    _ => Outcome::Defaults(self.cols, self.folder.clone()),
                });
            }
        }
        None
    }

    fn folder_name(&self) -> Option<String> {
        self.folder
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub fn view(&self) -> Element<'_, Message> {
        let ev = |e: Event| Message::ColumnsDialogEvent(e);
        let theme = cosmic::theme::active();
        let dark = theme.cosmic().is_dark;
        let fg: Color = theme.cosmic().on_bg_color().into();
        let new = look::nevoa();
        let p = look::palette();
        let fg = if new { p.fg } else { fg };
        let subtle = if new { p.fg_subtle } else { Color { a: if dark { 0.56 } else { 0.52 }, ..fg } };
        let accent: Color = theme.cosmic().accent_color().into();
        let divider_c = if new {
            p.control.line
        } else if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.09)
        } else {
            Color::from_rgba(0.0, 0.0, 0.0, 0.08)
        };

        // ---- macOS Utility Inspector Title Bar (left red close dot + centered title) ----
        let close_glyph: Element<'_, Message> = if self.close_hovered {
            widget::svg(widget::svg::Handle::from_memory(CLOSE_X_SVG)).width(7).height(7).into()
        } else {
            widget::Space::new().width(0).height(0).into()
        };
        let close_dot = widget::mouse_area(
            widget::container(close_glyph)
            .width(13)
            .height(13)
            .center(13)
            .class(cosmic::style::Container::Custom(Box::new(|_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color::from_rgb8(0xFF, 0x5F, 0x57))),
                border: Border {
                    radius: 6.5.into(),
                    width: 0.5,
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.16),
                },
                ..Default::default()
            }))),
        )
        .interaction(mouse::Interaction::Pointer)
        .on_enter(ev(Event::CloseHover(true)))
        .on_exit(ev(Event::CloseHover(false)))
        .on_press(ev(Event::Close));

        let header = widget::container(
            widget::row::with_children(vec![
                widget::container(told::called("Close", close_dot)).width(24).align_x(Alignment::Start).into(),
                widget::container(
                    lume_ui::text::emphasized("Visible Columns", lume_ui::text::Style::Body)
                        .class(cosmic::style::Text::Color(fg)),
                )
                .width(Length::Fill)
                .center_x(Length::Fill)
                .into(),
                widget::Space::new().width(24).into(),
            ])
            .align_y(Alignment::Center),
        )
        .height(38)
        .padding([0.0, 14.0])
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(if dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.03)
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.025)
            })),
            border: Border {
                radius: [lume_ui::tokens::RADIUS_DIALOG, lume_ui::tokens::RADIUS_DIALOG, 0.0, 0.0].into(),
                ..Default::default()
            },
            ..Default::default()
        })));

        let header: Element<'_, Message> = if new {
            widget::container(
                widget::row::with_capacity(2)
                    .push(lume_ui::text::headline("Visible Columns").width(Length::Fill))
                    .push(look::close_button(ev(Event::Close)))
                    .align_y(Alignment::Center),
            )
            .center_y(44)
            .padding([0.0, 8.0, 0.0, 16.0])
            .into()
        } else {
            header.into()
        };

        let hairline = move || -> Element<'_, Message> {
            widget::container(widget::Space::new())
                .width(Length::Fill)
                .height(1.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(divider_c)),
                    ..Default::default()
                })))
                .into()
        };

        let pad_x = if new { 16.0 } else { 14.0 };
        let mut body = widget::column::with_capacity(8).push(header).push(hairline());

        // ---- Optional folder scope section (macOS Finder style) ----
        if self.folder.is_some() {
            let scope_label = match self.folder_name() {
                Some(name) => format!("Only apply to \u{201C}{name}\u{201D}"),
                None => "Only apply to this folder".into(),
            };
            let scope_row = widget::mouse_area(
                widget::container(
                    widget::row::with_children(vec![
                        if new { look::bare_tick(self.only_this_folder, scope_label.clone(), |on| Message::ColumnsDialogEvent(Event::OnlyThisFolder(on))) } else { mac_checkbox(self.only_this_folder, false, accent, dark) },
                        lume_ui::text::body(scope_label)
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Color(fg))
                            .into(),
                    ])
                    .spacing(9)
                    .align_y(Alignment::Center),
                )
                .padding([10.0, pad_x])
                .width(Length::Fill),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(ev(Event::OnlyThisFolder(!self.only_this_folder)));
            let scope_row = if new { scope_row.into() } else { told::ticked(self.only_this_folder, scope_row) };
            body = body.push(scope_row).push(hairline());
        }

        // ---- "Show Columns:" compact macOS checkbox list ----
        let section_label = widget::container(
            lume_ui::text::styled("Show Columns:", lume_ui::text::Style::Subheadline, true)
                .class(cosmic::style::Text::Color(subtle)),
        )
        .padding(Padding { top: 10.0, right: pad_x, bottom: 4.0, left: pad_x });

        let cols: Vec<Column> = self.cols.configurable(self.place).collect();
        let rows_n = cols.len();
        let mut list_col = widget::column::with_capacity(rows_n + 1).spacing(2);

        // Fixed "Name" column row (always checked, gently dimmed like Finder).
        let name_row = widget::container(
            widget::row::with_children(vec![
                if new { lume_ui::shell::checkbox::checkbox(true, "Name", p).bare().view() } else { mac_checkbox(true, true, accent, dark) },
                lume_ui::text::body("Name")
                    .class(cosmic::style::Text::Color(subtle))
                    .width(Length::Fill)
                    .into(),
                lume_ui::text::styled("Always", lume_ui::text::Style::Caption, false)
                    .class(cosmic::style::Text::Color(if new { p.control.ink_3 } else { Color { a: 0.42, ..fg } }))
                    .into(),
            ])
            .spacing(9)
            .align_y(Alignment::Center),
        )
        .height(28)
        .padding([0.0, 8.0])
        .align_y(Alignment::Center)
        .width(Length::Fill);
        list_col = list_col.push(name_row);

        for (i, col) in cols.into_iter().enumerate() {
            list_col = list_col.push(self.column_row(col, i, rows_n, fg, subtle, accent, dark));
        }

        let total_h = (rows_n as f32 + 1.0) * 30.0 + 14.0;
        let list_padded = widget::container(list_col).padding([2.0, 8.0, 10.0, 8.0]).width(Length::Fill);
        let list: Element<'_, Message> = if total_h > MAX_LIST_H {
            lume_ui::shell::fast_wheel::fast_wheel(list_padded)
                .height(Length::Fixed(MAX_LIST_H))
                .on_scroll(|v| {
                    let y = v.absolute_offset().y;
                    let below = v.content_bounds().height - v.bounds().height - y;
                    Message::ColumnsDialogEvent(Event::Scrolled(y, below.max(0.0)))
                })
                .into()
        } else {
            list_padded.into()
        };

        body = body.push(section_label).push(list).push(hairline());

        // ---- macOS Finder Footer ("Use Defaults" on left, "Done" primary pill on right) ----
        let mut footer_items: Vec<Element<'_, Message>> = Vec::with_capacity(3);
        if self.banner || self.only_this_folder {
            footer_items.push(secondary_pill("Use Defaults", ev(Event::Revert), fg, dark));
        }
        footer_items.push(widget::Space::new().width(Length::Fill).into());
        footer_items.push(primary_pill("Done", ev(Event::Close), accent));

        let footer = widget::container(
            widget::row::with_children(footer_items)
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .padding([12.0, pad_x])
        .width(Length::Fill);

        body = body.push(footer);

        // Releases outside the rows end a drag; scroll events are captured so the folder stays put.
        widget::mouse_area(widget::container(body).width(WIDTH))
            .only_covers()
            .on_release(ev(Event::Cancel))
            .on_scroll(|_| Message::None)
            .into()
    }

    fn column_row(
        &self,
        col: Column,
        index: usize,
        count: usize,
        fg: Color,
        subtle: Color,
        accent: Color,
        dark: bool,
    ) -> Element<'_, Message> {
        let ev = |e: Event| Message::ColumnsDialogEvent(e);
        let on = self.cols.get(col);
        let hovered = self.hovered == Some(col);
        let dragging = self.drag.is_some_and(|(from, _)| from == col);
        let target = self.drag.is_some_and(|(_, over)| over == Some(col));

        let can_up = index > 0;
        let can_down = index + 1 < count;

        let reorder_alpha = if hovered { 0.72 } else { 0.28 };
        let up_btn = told::called_by(|| format!("Move {} up", col.label()), reorder_button(UP_SVG, can_up, reorder_alpha, fg, ev(Event::MoveUp(col))));
        let down_btn = told::called_by(|| format!("Move {} down", col.label()), reorder_button(DOWN_SVG, can_down, reorder_alpha, fg, ev(Event::MoveDown(col))));

        let row_line = widget::row::with_children(vec![
            if look::nevoa() { look::bare_tick(on, col.label(), move |on| Message::ColumnsDialogEvent(Event::Toggle(col, on))) } else { mac_checkbox(on, false, accent, dark) },
            lume_ui::text::body(col.label())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(if on { fg } else { subtle }))
                .width(Length::Fill)
                .into(),
            widget::row::with_children(vec![up_btn, down_btn]).spacing(2).align_y(Alignment::Center).into(),
        ])
        .spacing(9)
        .align_y(Alignment::Center);

        let styled = widget::container(row_line)
            .width(Length::Fill)
            .height(28)
            .padding([0.0, 6.0, 0.0, 8.0])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                if look::nevoa() {
                    return look::object(dragging, target, hovered);
                }
                let bg = if dragging {
                    Some(Background::Color(Color { a: 0.12, ..accent }))
                } else if hovered {
                    Some(Background::Color(if dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.07)
                    } else {
                        Color::from_rgba(0.0, 0.0, 0.0, 0.05)
                    }))
                } else {
                    None
                };
                cosmic::iced::widget::container::Style {
                    background: bg,
                    border: Border {
                        width: if target { 1.5 } else { 0.0 },
                        color: accent,
                        radius: 7.0.into(),
                    },
                    ..Default::default()
                }
            })));

        let row = widget::mouse_area(styled)
            .interaction(mouse::Interaction::Pointer)
            .on_press(ev(Event::Press(col)))
            .on_enter(ev(Event::Over(col)))
            .on_exit(ev(Event::Hover(None)))
            .on_release(ev(Event::Release(col)));
        // The new look's box is one by itself; today's is a drawing.
        if look::nevoa() { row.into() } else { told::ticked(on, told::called(col.label(), row)) }
    }
}

/// Crisp macOS Tahoe borderless neutral grey checkbox (16 × 16, 4.5 px radius, foreground checkmark).
fn mac_checkbox<'a>(checked: bool, disabled: bool, _accent: Color, dark: bool) -> Element<'a, Message> {
    let alpha = if disabled { 0.45 } else { 1.0 };
    let ink = if dark {
        Color::from_rgba(0.96, 0.96, 0.97, alpha)
    } else {
        Color::from_rgba(0.11, 0.11, 0.12, alpha)
    };
    let inner: Element<'a, Message> = if checked {
        widget::svg(widget::svg::Handle::from_memory(CHECK_SVG))
            .class(cosmic::theme::Svg::Custom(Rc::new(move |_| cosmic::iced::widget::svg::Style {
                color: Some(ink),
            })))
            .width(10)
            .height(10)
            .into()
    } else {
        widget::Space::new().width(0).height(0).into()
    };
    let fill = if dark {
        Color::from_rgb8(0x3A, 0x3A, 0x3E)
    } else {
        Color::from_rgb8(0xE5, 0xE5, 0xE7)
    };
    widget::container(inner)
        .width(16)
        .height(16)
        .center(16)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(fill)),
                border: Border { radius: 4.5.into(), ..Default::default() },
                ..Default::default()
            }
        })))
        .into()
}

fn reorder_button<'a>(
    svg_bytes: &'static [u8],
    enabled: bool,
    alpha: f32,
    fg: Color,
    msg: Message,
) -> Element<'a, Message> {
    let tint = Color { a: if enabled { alpha } else { 0.12 }, ..fg };
    let glyph = widget::svg(widget::svg::Handle::from_memory(svg_bytes))
        .width(11)
        .height(11)
        .class(cosmic::theme::Svg::Custom(Rc::new(move |_| cosmic::iced::widget::svg::Style {
            color: Some(tint),
        })));
    widget::button::custom(widget::container(glyph).width(18).height(18).center(18))
        .padding(0)
        .class(lume_ui::flat_class(0.0, 5.0))
        .on_press_maybe(enabled.then_some(msg))
        .into()
}

fn secondary_pill<'a>(label: &'static str, msg: Message, fg: Color, dark: bool) -> Element<'a, Message> {
    if look::nevoa() {
        return look::new_button(label, Act::Plain, Some(msg));
    }
    // macOS Tahoe capsule secondary button (30 px height, full pill radius).
    let base = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.11) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.08) };
    let hover = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.18) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.14) };
    let pressed = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.24) } else { Color::from_rgba(0.059, 0.090, 0.165, 0.19) };
    let make = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 999.0.into();
        s.text_color = Some(fg);
        s
    };
    widget::button::custom(
        widget::container(
            lume_ui::text::body(label)
                .font(lume_ui::text::Style::Caption.font_emphasized())
                .class(cosmic::style::Text::Color(fg)),
        )
        .padding([0.0, 14.0])
        .height(30)
        .center(Length::Shrink),
    )
    .padding(0)
    .height(30)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| make(base)),
        disabled: Box::new(move |_| make(base)),
        hovered: Box::new(move |_, _| make(hover)),
        pressed: Box::new(move |_, _| make(pressed)),
    })
    .on_press(msg)
    .into()
}

fn primary_pill<'a>(label: &'static str, msg: Message, accent: Color) -> Element<'a, Message> {
    if look::nevoa() {
        return look::new_button(label, Act::Main, Some(msg));
    }
    // Authentic macOS Tahoe Finder "Done" primary pill button (30 px tall, 13 px Semibold, capsule).
    let hover = Color {
        r: (accent.r * 0.90).clamp(0.0, 1.0),
        g: (accent.g * 0.90).clamp(0.0, 1.0),
        b: (accent.b * 0.90).clamp(0.0, 1.0),
        a: 1.0,
    };
    let pressed = Color {
        r: (accent.r * 0.80).clamp(0.0, 1.0),
        g: (accent.g * 0.80).clamp(0.0, 1.0),
        b: (accent.b * 0.80).clamp(0.0, 1.0),
        a: 1.0,
    };
    let make = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 999.0.into();
        s.text_color = Some(Color::WHITE);
        s
    };
    widget::button::custom(
        widget::container(
            lume_ui::text::emphasized(label, lume_ui::text::Style::Body)
                .class(cosmic::style::Text::Color(Color::WHITE)),
        )
        .padding([0.0, 20.0])
        .height(30)
        .center(Length::Shrink),
    )
    .padding(0)
    .height(30)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| make(accent)),
        disabled: Box::new(move |_| make(accent)),
        hovered: Box::new(move |_, _| make(hover)),
        pressed: Box::new(move |_, _| make(pressed)),
    })
    .on_press(msg)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewprefs::ViewPrefs;

    #[test]
    fn what_is_chosen_in_the_trash_is_the_trash_s_alone() {
        let prefs = ViewPrefs::default();
        for (place, cols) in [(Place::Trash, prefs.trash_columns), (Place::Recent, prefs.recent_columns)] {
            let mut dialog = ColumnsDialog::new(cols, place, None, false);
            assert!(dialog.update(Event::Toggle(Column::Type, true), prefs.columns).is_none());
            let outcome = dialog.update(Event::Close, prefs.columns);
            assert!(matches!(outcome, Some(Outcome::Place(p, c)) if p == place && c.get(Column::Type)));
        }
    }
}
