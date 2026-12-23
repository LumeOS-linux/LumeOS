// SPDX-License-Identifier: GPL-3.0-only
//! What lies over the window: the menu under the title, the dialogs and the
//! graphs' tip.

use std::borrow::Cow;
use std::sync::Arc;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Point};
use cosmic::widget::{self, Space, container, mouse_area};
use lume_ui::relief::relief;
use lume_ui::shell::button::Kind;
use lume_ui::symbol::sym;

use crate::icons::Icons;
use crate::look::Look;
use crate::table::{Scope, Target};
use crate::{fmt, foot, nevoa, text};

pub const MENU_W: f32 = 180.0;
const DIALOG_W: f32 = 330.0;

/// What a dialog asks or tells.
#[derive(Debug, Clone, PartialEq)]
pub enum Dialog {
    /// `again`: it was asked before and still runs.
    Quit { target: Target, again: bool },
    Details(Target),
    /// It could not be quit: its name and why.
    Failed(Arc<str>, String),
}

/// A button whose plate shows under the pointer.
fn plate<'a, M: Clone + 'static>(
    content: impl Into<Element<'a, M>>,
    rest: Color,
    hover: Color,
    radius: f32,
    on_press: M,
) -> widget::Button<'a, M> {
    let style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = radius.into();
        s
    };
    widget::button::custom(content)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(Color { a: (hover.a * 1.3).min(1.0), ..hover })),
        })
        .on_press(on_press)
}

/// The scopes, under the title. `lit` is the one under the pointer.
pub fn menu<'a, M: Clone + 'static>(
    now: Scope,
    lit: Option<Scope>,
    look: &Look,
    pick: fn(Scope) -> M,
    enter: fn(Option<Scope>) -> M,
) -> Element<'a, M> {
    let lit_radius = lume_ui::tokens::now().menu.highlight_radius;
    let rows = Scope::ALL.map(|scope| -> Element<'a, M> {
        let on = lit == Some(scope);
        let color = if on { look.on_accent } else { look.fg };
        let check: Element<'a, M> = if scope == now {
            text::glyph(sym::CHECKMARK, 10.0, Weight::Semibold, color).into()
        } else {
            Space::new().into()
        };
        let row = widget::row::with_children(vec![
            container(check).width(18).into(),
            text::label(scope.label(), 13.0, Weight::Normal, color).into(),
        ])
        .align_y(Alignment::Center);
        let plate = if on { look.accent } else { Color::TRANSPARENT };
        let row = container(row)
            .width(Length::Fill)
            .height(27)
            .padding([0.0, 8.0])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(plate)),
                border: Border { radius: lit_radius.into(), ..Default::default() },
                ..Default::default()
            })));
        mouse_area(row).on_press(pick(scope)).on_enter(enter(Some(scope))).on_exit(enter(None)).into()
    });
    relief(
        container(widget::column::with_children(rows)).padding(6).width(MENU_W),
        look.floating(),
        14.0,
    )
    .into()
}

/// What a dialog's buttons say.
pub struct Says<M> {
    pub cancel: M,
    pub quit: M,
    pub force: M,
}

pub fn dialog<'a, M: Clone + 'static>(dialog: &'a Dialog, icons: &Icons, look: &Look, say: Says<M>) -> Element<'a, M> {
    let nevoa = look.nevoa;
    let button = |kind: Kind, label: &'static str, ink: Color, rest: Color, hover: Color, on: M| -> Element<'a, M> {
        if nevoa {
            return nevoa::press(label, kind, look.palette, on);
        }
        let label = container(text::label(label, 12.5, Weight::Medium, ink)).center_x(Length::Fill).center_y(Length::Fill);
        plate(label, rest, hover, 15.0, on).width(Length::Fill).height(30).into()
    };
    let quiet = |label, on| button(Kind::Neutral, label, look.fg, look.button, look.button_hover, on);
    let main = |label, on| {
        let deeper = lume_ui::palette::over(look.accent, Color::BLACK, 0.10);
        button(Kind::Primary, label, look.on_accent, look.accent, deeper, on)
    };
    let mark = |target: &Target| icons.view(&target.mark, 45.0, look.sub);
    let title = |words: String| -> Element<'a, M> {
        if nevoa {
            return nevoa::heading(words, look);
        }
        widget::text(words).size(lume_ui::text::px(14.0)).font(heading()).class(ink(look.fg)).into()
    };
    let body = |words: Cow<'a, str>| -> Element<'a, M> {
        if nevoa {
            return nevoa::body(words, look);
        }
        widget::text(words).size(lume_ui::text::px(12.0)).class(ink(look.sub)).into()
    };
    // Under the mark, under the title, over the buttons, between them.
    let [under_mark, under_title, over_buttons, between] = if nevoa { [6.0, 6.0, 18.0, 8.0] } else { [10.0, 5.0, 17.5, 7.5] };

    let mut items: Vec<Element<'a, M>> = Vec::new();
    let space = |items: &mut Vec<Element<'a, M>>, h: f32| items.push(Space::new().height(h).into());
    let buttons = match dialog {
        Dialog::Quit { target, again } => {
            items.push(mark(target));
            space(&mut items, under_mark);
            items.push(title(format!("Quit “{}”?", target.name)));
            space(&mut items, under_title);
            let many = target.ids.len();
            let words = match (*again, many) {
                (again, _) if !target.others.is_empty() => {
                    let first = if again { "It was asked to quit and is still running. " } else { "" };
                    format!(
                        "{first}{} may end with it. Unsaved changes may be lost if you force it to quit.",
                        listed(&target.others)
                    )
                }
                (true, _) => "It was asked to quit and is still running. Force Quit ends it now; unsaved changes are lost.".into(),
                (false, 0 | 1) => "Unsaved changes may be lost if you force it to quit.".into(),
                (false, many) => format!(
                    "It has {} processes and will be asked to close. Unsaved changes may be lost if you force it to quit.",
                    fmt::count(many as u64)
                ),
            };
            items.push(body(words.into()));
            vec![
                quiet("Cancel", say.cancel),
                button(Kind::Danger, "Force Quit", look.danger, look.button, look.button_hover, say.force),
                main("Quit", say.quit),
            ]
        }
        Dialog::Details(target) => {
            items.push(mark(target));
            space(&mut items, under_mark);
            items.push(title(target.name.to_string()));
            space(&mut items, 10.0);
            let u = &target.usage;
            let mut list = vec![
                ("Process ID", if target.pid == 0 { fmt::NONE.into() } else { target.pid.to_string() }, None),
                ("User", target.user.to_string(), None),
                ("% CPU", fmt::or_none(u.cpu, fmt::tenth), None),
                ("CPU Time", fmt::time(u.cpu_time), None),
                ("Memory", fmt::or_none(u.memory, fmt::bytes), None),
                ("Swap", fmt::or_none(u.swap, fmt::bytes), None),
                ("Threads", fmt::count(u.threads.into()), None),
                ("Data Written", fmt::or_none(u.written, fmt::bytes), None),
            ];
            list.extend(target.guard.reason().map(|why| ("Protected", why, None)));
            items.push(foot::facts(list, false, look));
            vec![quiet("Close", say.cancel)]
        }
        Dialog::Failed(name, why) => {
            items.push(title(format!("“{name}” could not be quit")));
            space(&mut items, under_title);
            items.push(body(why.as_str().into()));
            vec![main("OK", say.cancel)]
        }
    };
    space(&mut items, over_buttons);
    items.push(widget::row::with_children(buttons).spacing(between).into());
    if nevoa {
        return nevoa::dialog(items, DIALOG_W, look);
    }
    let card = container(widget::column::with_children(items)).padding(20).width(DIALOG_W);
    relief(card, look.floating(), 18.0).into()
}

/// `A, B and C`, or the first ones and how many more.
fn listed(names: &[std::sync::Arc<str>]) -> String {
    const MOST: usize = 5;
    let more = names.len().saturating_sub(MOST);
    let mut parts: Vec<String> = names.iter().take(MOST).map(|n| n.to_string()).collect();
    if more > 0 {
        parts.push(format!("{more} more"));
    }
    match parts.pop() {
        Some(last) if !parts.is_empty() => format!("{} and {last}", parts.join(", ")),
        last => last.unwrap_or_default(),
    }
}

fn heading() -> cosmic::iced::Font {
    cosmic::iced::Font { weight: Weight::Semibold, ..cosmic::font::default() }
}

fn ink(color: Color) -> cosmic::style::Text {
    cosmic::style::Text::Color(color)
}

/// How far a graph's tip is from the pointer, beside it.
const AWAY: f32 = 12.0;

/// How wide a tip of these lines may be, with letters `scale` times the
/// usual: never less than it is.
fn tip_width(lines: &[(Color, String)], note: Option<&str>, scale: f32) -> f32 {
    // Of the widest there is, "CPU + GPU  17.5 W", a letter takes 6.2.
    let letters = |s: &str| s.chars().count() as f32 * 7.0 * scale;
    let lines = lines.iter().map(|(_, words)| letters(words) + 13.5).fold(0.0, f32::max);
    lines.max(note.map_or(0.0, letters)) + 2.0 * nevoa::TIP_PAD[1]
}

/// Whether a tip `wide` goes at the right of the pointer at `x`, in a window
/// `width` wide; else it goes at the left, and is never over what is pointed.
fn is_at_right(x: f32, wide: f32, width: f32) -> bool {
    x + AWAY + wide <= width - 8.0
}

/// A graph's tip, over and right of the pointer, inside a window `width` wide.
pub fn tip<'a, M: 'a>(
    at: Point,
    lines: Vec<(Color, String)>,
    note: Option<String>,
    width: f32,
    look: &Look,
) -> Element<'a, M> {
    const LINE: f32 = 15.0;
    let wide = tip_width(&lines, note.as_deref(), lume_ui::text::scale());
    let many = lines.len() + usize::from(note.is_some());
    let mut items: Vec<Element<'a, M>> = lines
        .into_iter()
        .map(|(color, words)| {
            widget::row::with_children(vec![
                foot::swatch(color),
                text::number(words, 11.0, Weight::Medium, look.fg).into(),
            ])
            .spacing(6)
            .height(LINE)
            .align_y(Alignment::Center)
            .into()
        })
        .collect();
    items.extend(note.map(|n| container(text::number(n, 11.0, Weight::Normal, look.sub)).height(LINE).into()));
    let height = many as f32 * LINE + 10.0;
    let lines = widget::column::with_children(items);
    let card: Element<'a, M> = if look.nevoa {
        nevoa::tip(lines, look)
    } else {
        let floating = lume_ui::relief::Relief { shadows: look.card().shadows, ..look.floating() };
        relief(container(lines).padding([5.0, 8.0]), floating, 8.0).into()
    };
    let y = (at.y - height - 8.0).max(8.0);
    if look.nevoa && !is_at_right(at.x, wide, width) {
        // Its right side is what is known: laid out from there.
        let card = container(card).width((at.x - AWAY).round()).align_x(Alignment::End);
        return cosmic::iced::widget::pin(card).y(y.round()).into();
    }
    // The widest tip there is stays inside.
    let last = if look.nevoa { f32::INFINITY } else { width - 160.0 };
    let x = (at.x + AWAY).min(last).max(8.0);
    cosmic::iced::widget::pin(card).x(x.round()).y(y.round()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tip_is_beside_the_pointer_and_inside_the_window() {
        let line = |s: &str| (Color::WHITE, s.to_string());
        let tips = [
            (vec![line("CPU  70 °C"), line("GPU  57 °C")], Some("33 s ago")),
            (vec![line("CPU + GPU  17.5 W")], Some("48 s ago")),
            (vec![line("Written  99.9 MB/s"), line("Read  99.9 MB/s")], Some("120 s ago")),
            (vec![], Some("Core 16: 100.0 %")),
        ];
        for scale in [1.0, 15.0 / 13.0] {
            for width in [crate::MIN_SIZE.width, crate::SIZE.width, 2560.0] {
                for (lines, note) in &tips {
                    let wide = tip_width(lines, *note, scale);
                    let sides = [10.0, 90.0, 200.0].map(|from_edge| {
                        let x = width - from_edge;
                        let right = is_at_right(x, wide, width);
                        let (left, end) = if right { (x + AWAY, x + AWAY + wide) } else { (x - AWAY - wide, x - AWAY) };
                        assert!(left >= 8.0 && end <= width - 8.0, "{from_edge}: {left} to {end} of {width}");
                        assert!(left > x || end < x, "over the pointer");
                        right
                    });
                    assert_eq!(sides, [false, false, true], "{lines:?}");
                }
            }
        }
    }

    #[test]
    fn a_long_list_says_how_many_more() {
        let of = |n: usize| listed(&["a", "b", "c", "d", "e", "f", "g"][..n].iter().map(|s| (*s).into()).collect::<Vec<_>>());
        assert_eq!((of(1).as_str(), of(2).as_str(), of(7).as_str()), ("a", "a and b", "a, b, c, d, e and 2 more"));
    }
}
