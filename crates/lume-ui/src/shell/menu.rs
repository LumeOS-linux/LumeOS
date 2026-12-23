//! A menu: its rows on a sheet with a menu's corners. The measures are
//! `[menu]`; where the pointer goes in the menus that follow it themselves is
//! still [`crate::shell::menu_plate`]'s.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Padding};
use cosmic::widget::{self, container};

use crate::palette::Palette;
use crate::relief::Relief;
use crate::shell::lift::Lift;
use crate::shell::{button, row, sheet};
use crate::text::{self, Style};
use crate::tokens;

/// A line of a menu.
#[allow(missing_debug_implementations)]
pub enum Line<'a, M> {
    Item(Item<'a, M>),
    Separator,
    Header(Cow<'a, str>),
    /// Back to the menu this one came out of.
    Back(Cow<'a, str>, M),
    /// Said where the rows would be: `Loading…`.
    Note(Cow<'a, str>),
}

impl<M> Line<'_, M> {
    /// Whether the keyboard stops on it.
    pub fn takes(&self) -> bool {
        match self {
            Line::Item(item) => item.enabled,
            Line::Back(..) => true,
            Line::Separator | Line::Header(_) | Line::Note(_) => false,
        }
    }

    fn height(&self, tall: bool) -> f32 {
        let t = &tokens::now().menu;
        match self {
            Line::Item(item) if item.detail.is_some() => t.double_row_h,
            Line::Item(_) => if tall { t.tall_row_h } else { t.row_h },
            Line::Separator => t.sep_h + 2.0 * t.sep_gap,
            Line::Header(_) => Style::Subheadline.line_height() + t.header_pad[0] + t.header_pad[2],
            Line::Back(..) | Line::Note(_) => t.row_h,
        }
    }
}

/// What can be chosen in it.
#[allow(missing_debug_implementations)]
pub struct Item<'a, M> {
    label: Cow<'a, str>,
    detail: Option<Cow<'a, str>>,
    message: M,
    icon: Option<Element<'a, M>>,
    key: Option<Cow<'a, str>>,
    checked: bool,
    sub: bool,
    closes: bool,
    enabled: bool,
    lit: bool,
}

pub fn item<'a, M>(label: impl Into<Cow<'a, str>>, message: M) -> Item<'a, M> {
    Item { label: label.into(), detail: None, message, icon: None, key: None, checked: false, sub: false, closes: false, enabled: true, lit: false }
}

pub fn separator<'a, M>() -> Line<'a, M> {
    Line::Separator
}

/// What the rows under it are of.
pub fn header<'a, M>(text: impl Into<Cow<'a, str>>) -> Line<'a, M> {
    Line::Header(text.into())
}

/// The way back, called what the menu shown is.
pub fn back<'a, M>(title: impl Into<Cow<'a, str>>, message: M) -> Line<'a, M> {
    Line::Back(title.into(), message)
}

pub fn note<'a, M>(text: impl Into<Cow<'a, str>>) -> Line<'a, M> {
    Line::Note(text.into())
}

impl<'a, M> Item<'a, M> {
    /// Under its name, where it is: the row is taller.
    #[must_use]
    pub fn detail(mut self, detail: impl Into<Cow<'a, str>>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// In the column at the left: an icon, a picture, or a mark of the
    /// program's own.
    #[must_use]
    pub fn icon(mut self, icon: impl Into<Element<'a, M>>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// The keys that do the same.
    #[must_use]
    pub fn key(mut self, key: impl Into<Cow<'a, str>>) -> Self {
        self.key = Some(key.into());
        self
    }

    #[must_use]
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// It opens another menu.
    #[must_use]
    pub fn sub(mut self) -> Self {
        self.sub = true;
        self
    }

    /// It closes or quits what the menu is of.
    #[must_use]
    pub fn closes(mut self) -> Self {
        self.closes = true;
        self
    }

    #[must_use]
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// The keyboard is on it.
    #[must_use]
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }
}

impl<'a, M> From<Item<'a, M>> for Line<'a, M> {
    fn from(item: Item<'a, M>) -> Self {
        Line::Item(item)
    }
}

/// The menu of `lines`. `palette` is the one its surface draws with.
pub fn menu<'a, M: Clone + 'static>(lines: Vec<Line<'a, M>>, palette: Palette) -> Menu<'a, M> {
    Menu { lines, palette, width: Length::Shrink, tall: false, marks_left: false, most: None, above: None, lit: None, on_pointer: None, scroll_id: None }
}

/// See [`menu`].
#[allow(missing_debug_implementations)]
pub struct Menu<'a, M> {
    lines: Vec<Line<'a, M>>,
    palette: Palette,
    width: Length,
    tall: bool,
    marks_left: bool,
    most: Option<f32>,
    above: Option<(Element<'a, M>, f32)>,
    lit: Option<usize>,
    on_pointer: Option<Box<dyn Fn(usize) -> M + 'a>>,
    scroll_id: Option<widget::Id>,
}

/// A row's plate and ink when the pointer or the keyboard is on it.
fn lit(p: &Palette, closes: bool) -> ([Color; 2], Color) {
    let c = &p.control;
    if closes { ([c.danger_soft; 2], p.on_soft(p.danger)) } else { ([c.top, c.base], p.fg) }
}

impl<'a, M: Clone + 'static> Menu<'a, M> {
    #[must_use]
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// With taller rows, of a list to choose from.
    #[must_use]
    pub fn tall(mut self) -> Self {
        self.tall = true;
        self
    }

    /// The mark of what is on goes in the icons' column, not at the right.
    #[must_use]
    pub fn marks_left(mut self) -> Self {
        self.marks_left = true;
        self
    }

    /// Its lines scroll when they are taller than this.
    #[must_use]
    pub fn scroll(mut self, most: f32) -> Self {
        self.most = Some(most);
        self
    }

    /// Something of the program's over the lines, `height` tall.
    #[must_use]
    pub fn above(mut self, content: impl Into<Element<'a, M>>, height: f32) -> Self {
        self.above = Some((content.into(), height));
        self
    }

    /// The keyboard is on line `line`, by its place in the list.
    #[must_use]
    pub fn lit(mut self, line: Option<usize>) -> Self {
        self.lit = line;
        self
    }

    /// Told the line the pointer comes onto, by its place in the list: the
    /// one lit is the last that the pointer or the keyboard went to.
    #[must_use]
    pub fn on_pointer(mut self, message: impl Fn(usize) -> M + 'a) -> Self {
        self.on_pointer = Some(Box::new(message));
        self
    }

    /// What its scroll is called, to bring the line of the keyboard in view.
    #[must_use]
    pub fn scroll_id(mut self, id: widget::Id) -> Self {
        self.scroll_id = Some(id);
        self
    }

    /// How tall it is, to place it before it is drawn.
    pub fn height(&self) -> f32 {
        let lines: f32 = self.lines.iter().map(|l| l.height(self.tall)).sum();
        self.top() + self.most.map_or(lines, |most| lines.min(most)) + tokens::now().menu.card_pad
    }

    /// Where line `line` begins, from the sheet's top, not scrolled.
    pub fn line_y(&self, line: usize) -> f32 {
        self.top() + self.lines.iter().take(line).map(|l| l.height(self.tall)).sum::<f32>()
    }

    fn top(&self) -> f32 {
        tokens::now().menu.card_pad + self.above.as_ref().map_or(0.0, |(_, height)| *height)
    }

    pub fn view(self) -> Element<'a, M> {
        let t = &tokens::now().menu;
        let (width, tall) = (self.width, self.tall);
        let fill = if width == Length::Shrink { Length::Shrink } else { Length::Fill };
        let (left, on, most, above) = (self.marks_left, self.lit, self.most, self.above);
        let (on_pointer, scroll_id) = (self.on_pointer, self.scroll_id);
        let icons = self.lines.iter().any(|l| matches!(l, Line::Item(i) if i.icon.is_some() || (left && i.checked)));
        let lines = self.lines;
        sheet::sheet(self.palette, |p| {
            let rows = lines.into_iter().enumerate().map(|(i, line)| {
                let told = on_pointer.as_ref().filter(|_| line.takes()).map(|message| message(i));
                let row = one(line, p, Row { icons, left, tall, lit: on == Some(i), width: fill });
                match told {
                    Some(message) => widget::mouse_area(row).on_enter(message).into(),
                    None => row,
                }
            });
            let rows: Element<'a, M> = widget::column::with_children(rows.collect::<Vec<Element<'a, M>>>()).into();
            let rows = match most {
                Some(most) => {
                    let rows = widget::scrollable(rows);
                    let rows = match scroll_id {
                        Some(id) => rows.id(id),
                        None => rows,
                    };
                    container(rows).max_height(most).into()
                },
                None => rows,
            };
            match above {
                Some((above, height)) => widget::column::with_capacity(2).push(container(above).height(height)).push(rows).into(),
                None => rows,
            }
        })
        .menu()
        .padding(t.card_pad)
        .width(width)
        .view()
    }
}

impl<'a, M: Clone + 'static> From<Menu<'a, M>> for Element<'a, M> {
    fn from(m: Menu<'a, M>) -> Self {
        m.view()
    }
}

/// How a menu's rows are.
#[derive(Debug, Clone, Copy)]
struct Row {
    icons: bool,
    left: bool,
    tall: bool,
    lit: bool,
    width: Length,
}

fn one<'a, M: Clone + 'static>(line: Line<'a, M>, p: Palette, Row { icons, left, tall, lit: on, width }: Row) -> Element<'a, M> {
    let t = &tokens::now().menu;
    let height = line.height(tall);
    let item = match line {
        Line::Separator => {
            let line = p.control.line;
            let rule = container(widget::Space::new().width(Length::Fill).height(t.sep_h)).class(cosmic::style::Container::Custom(
                Box::new(move |_| container::Style { background: Some(Background::Color(line)), ..Default::default() }),
            ));
            return container(rule).padding([t.sep_gap, t.text_pad_l]).into();
        }
        Line::Header(text) => {
            let [top, x, bottom] = t.header_pad;
            let text = text::text(text, Style::Subheadline).class(cosmic::style::Text::Color(p.fg_subtle));
            return container(text).padding(Padding { top, right: x, bottom, left: x }).into();
        }
        Line::Note(text) => {
            let text = text::text(text, Style::Callout).class(cosmic::style::Text::Color(p.fg_subtle));
            return container(text).center_y(height).padding([0.0, t.text_pad_l]).into();
        }
        Line::Back(title, message) => {
            let title = text::emphasized(title, Style::Callout);
            let row = widget::row::with_capacity(2).spacing(t.icon_gap).align_y(Alignment::Center);
            let arrow = crate::symbol::symbol(crate::symbol::sym::CHEVRON_LEFT, t.sub, Style::Row.weight());
            return pressed_row(row.push(arrow).push(title).into(), Some(message), p, height, width, on, false, p.fg);
        }
        Line::Item(item) => item,
    };
    let on = on || item.lit;
    let shown = |c: Color| if item.enabled { c } else { Color { a: c.a * t.disabled, ..c } };
    let (ink, faint) = (shown(p.fg), shown(p.fg_subtle));
    let mut row_of = widget::row::with_capacity(6).spacing(t.icon_gap).align_y(Alignment::Center);
    if icons {
        let mark = (left && item.checked).then(|| row::check_of(t.check, shown(p.accent_text())).into());
        let icon = item.icon.or(mark).unwrap_or_else(|| widget::Space::new().into());
        row_of = row_of.push(container(icon).center_x(t.icon_col));
    }
    // It has no ink of its own, to take the row's under the pointer.
    let line = |words: text::Text<'a>| words.wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))).width(width);
    let name = line(text::text(item.label, Style::Row));
    row_of = match item.detail {
        Some(detail) => {
            let detail = line(text::subheadline(detail)).class(cosmic::style::Text::Color(faint));
            row_of.push(widget::column::with_capacity(2).push(name).push(detail).width(width))
        }
        None => row_of.push(name),
    };
    if item.checked && !left {
        row_of = row_of.push(row::check_of(t.check, shown(p.accent_text())));
    }
    if let Some(key) = item.key {
        row_of = row_of.push(widget::Space::new().width(t.key_gap - t.icon_gap));
        row_of = row_of.push(text::text(key, Style::Compact).wrapping(Wrapping::None).class(cosmic::style::Text::Color(faint)));
    }
    if item.sub {
        row_of = row_of.push(crate::symbol::symbol(crate::symbol::sym::CHEVRON_RIGHT, t.sub, Style::Row.weight()).class(cosmic::style::Text::Color(faint)));
    }
    let message = item.enabled.then_some(item.message);
    pressed_row(row_of.into(), message, p, height, width, on, item.closes, ink)
}

/// What is pressed of a menu, `content` on its plate.
#[allow(clippy::too_many_arguments)]
fn pressed_row<'a, M: Clone + 'static>(content: Element<'a, M>, message: Option<M>, p: Palette, height: f32, width: Length, on: bool, closes: bool, ink: Color) -> Element<'a, M> {
    let t = &tokens::now().menu;
    let (plate, over) = lit(&p, closes);
    let content = container(content).center_y(height).padding(Padding { left: t.text_pad_l, right: t.text_pad_r, ..Padding::ZERO });
    let icon = if message.is_some() { p.fg_subtle } else { Color { a: p.fg_subtle.a * t.disabled, ..p.fg_subtle } };
    let style = move |plate: Option<[Color; 2]>, ink: Color| {
        let mut s = widget::button::Style::new();
        s.background = plate.map(button::plate);
        s.border_radius = t.highlight_radius.into();
        s.text_color = Some(ink);
        // Its icon is fainter than its name, but the red of what closes.
        s.icon_color = Some(if closes && plate.is_some() { ink } else { icon });
        s
    };
    let (rest, rest_ink) = if on && message.is_some() { (Some(plate), over) } else { (None, ink) };
    // Under the pointer it is a raised control; what closes is flat.
    let around = button::lifted(tokens::now(), &p);
    let around = if closes || message.is_none() { Relief { shadows: Default::default(), ..around } } else { around };
    let button = widget::button::custom(content)
        .padding(0)
        .width(width)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest, rest_ink)),
            disabled: Box::new(move |_| style(None, ink)),
            hovered: Box::new(move |_, _| style(Some(plate), over)),
            pressed: Box::new(move |_, _| style(Some(plate), over)),
        })
        .on_press_maybe(message);
    let row = Lift::new(button, around, t.highlight_radius);
    if on { row.into() } else { row.under_pointer().into() }
}
