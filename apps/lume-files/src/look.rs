// SPDX-License-Identifier: GPL-3.0-only
//! What the program is drawn with. In the new look it is lume-ui's; in
//! today's it is what each part had. Which of the two is in use, everything
//! asks here.

use std::borrow::Cow;
use std::cell::Cell;

use cosmic::Element;
use cosmic::iced::{Alignment, Color, Length};
use cosmic::widget::{self, TextInput};
use lume_ui::palette::Palette;
use lume_ui::shell::button::{Kind, Size, button as shell_button};

use crate::Message;

/// Whether the window is drawn in the new look.
pub fn nevoa() -> bool {
    lume_ui::tokens::now().nevoa()
}

thread_local! {
    /// Whether the window has the focus: what is chosen is quieter without it.
    static FOCUSED: Cell<bool> = const { Cell::new(true) };
    /// Making one reads the settings: a view asks for it many times.
    static PALETTE: Cell<Option<Palette>> = const { Cell::new(None) };
}

/// The palette of the window.
pub fn palette() -> Palette {
    PALETTE.get().unwrap_or_else(|| {
        let palette = Palette::current();
        PALETTE.set(Some(palette));
        palette
    })
}

/// The palette of what is written on the window's bar and beside its places,
/// which show what is behind them. Never a menu's, a dialog's or the page's:
/// they would show it too.
pub fn on_glass() -> Palette {
    lume_ui::sidebar::on_glass(&palette())
}

/// `veil`, under the pointer, on the place shown, which is on a plate already:
/// as strong as its name is still read on the two, down to none.
pub fn veil_on_place(p: &Palette, veil: Color) -> Color {
    use lume_ui::palette::{Place, READS, contrast, over};
    if p.place != Place::Window {
        return veil;
    }
    let behind = f32::from(u8::from(p.dark));
    let glass = over(Color::from_rgb(behind, behind, behind), p.card.bg, p.card.bg.a);
    let plate = over(glass, p.control.top, p.control.top.a);
    /// The steps it is weakened by.
    const STEPS: u8 = 8;
    let share = |step: u8| Color { a: veil.a * f32::from(step) / f32::from(STEPS), ..veil };
    let reads = |veil: &Color| contrast(p.fg, over(plate, *veil, veil.a)) >= READS;
    (1..=STEPS).rev().map(share).find(reads).unwrap_or(Color::TRANSPARENT)
}

/// The accent of a line or of a mark there; the palette's own where nothing
/// shows through.
fn glass_accent(p: &Palette) -> Color {
    if p.place == lume_ui::palette::Place::Window { p.mark() } else { p.accent }
}

/// The theme, the accent or the tokens changed: it is read again.
pub fn changed() {
    PALETTE.set(None);
}

pub fn focus(focused: bool) {
    FOCUSED.set(focused);
}

/// The palette of a menu, which has a surface of its own: of the popups'
/// material while lume-comp has it (its tone is the theme's there), solid
/// otherwise. It has no shadow (`unshadowed`).
pub fn popup_palette() -> Palette {
    let p = palette();
    unshadowed(if p.popup_opacity.is_some() { p.popup_look(p.popup_tone()).on_sheet() } else { p })
}

/// A sheet that is all of its surface: the shadow it throws would have but its
/// corners to be seen in, as dark squares.
pub fn unshadowed(mut p: Palette) -> Palette {
    p.sheet.shadow = Color::TRANSPARENT;
    p.sheet.contact = Color::TRANSPARENT;
    p
}

/// A dialog: its title, what it says one part under the other, a button apart
/// at the left end of its foot and the others at the right one.
pub struct Ask<'a> {
    title: Cow<'a, str>,
    parts: Vec<Element<'a, Message>>,
    leading: Option<Element<'a, Message>>,
    actions: Vec<Element<'a, Message>>,
    width: f32,
    gap: f32,
}

pub fn ask<'a>(title: impl Into<Cow<'a, str>>, width: f32) -> Ask<'a> {
    let gap = f32::from(cosmic::theme::spacing().space_s);
    Ask { title: title.into(), parts: Vec::new(), leading: None, actions: Vec::new(), width, gap }
}

/// Between the parts of a dialog, in the new look.
const PARTS_GAP: f32 = 12.0;

impl<'a> Ask<'a> {
    pub fn part(mut self, part: impl Into<Element<'a, Message>>) -> Self {
        self.parts.push(part.into());
        self
    }

    pub fn leading(mut self, button: Element<'a, Message>) -> Self {
        self.leading = Some(button);
        self
    }

    pub fn action(mut self, label: &'a str, act: Act, message: Option<Message>) -> Self {
        self.actions.push(button(label, act, message));
        self
    }

    /// Between its lines, in today's look.
    pub fn gap(mut self, gap: u16) -> Self {
        self.gap = f32::from(gap);
        self
    }

    pub fn view(self) -> Element<'a, Message> {
        if nevoa() {
            let mut dialog = lume_ui::shell::dialog::dialog(self.title, palette()).width(self.width);
            if !self.parts.is_empty() {
                dialog = dialog.body(widget::column::with_children(self.parts).spacing(PARTS_GAP));
            }
            if let Some(button) = self.leading {
                dialog = dialog.leading(button);
            }
            return self.actions.into_iter().fold(dialog, |d, button| d.action(button)).view();
        }
        let foot = widget::row::with_capacity(5)
            .push_maybe(self.leading)
            .push(widget::space::horizontal())
            .extend(self.actions)
            .spacing(cosmic::theme::spacing().space_xs)
            .align_y(Alignment::Center);
        let content = widget::column::with_capacity(6)
            .push(lume_ui::text::headline(self.title))
            .extend(self.parts)
            .push(foot)
            .spacing(self.gap);
        crate::ops::dialog_card_public(content.into(), self.width)
    }
}

/// The quieter ink.
pub fn dim(theme: &cosmic::Theme) -> cosmic::iced::widget::text::Style {
    if nevoa() {
        return cosmic::iced::widget::text::Style { color: Some(palette().fg_subtle), ..Default::default() };
    }
    lume_ui::dim(theme)
}

/// What a dialog says, quieter than its title.
pub fn said<'a>(text: impl Into<Cow<'a, str>> + 'a) -> Element<'a, Message> {
    quiet(lume_ui::text::body(text))
}

/// The same, smaller.
pub fn said_small<'a>(text: impl Into<Cow<'a, str>> + 'a) -> Element<'a, Message> {
    quiet(lume_ui::text::subheadline(text))
}

fn quiet(text: widget::Text<'_, cosmic::Theme, cosmic::Renderer>) -> Element<'_, Message> {
    text.class(cosmic::style::Text::Custom(dim)).into()
}

/// A box to tick, with what it is of beside it.
pub fn tick<'a>(checked: bool, label: impl Into<Cow<'a, str>>, message: impl Fn(bool) -> Message + 'static) -> Element<'a, Message> {
    let label = label.into();
    if nevoa() {
        let bare = label.is_empty();
        let tick = lume_ui::shell::checkbox::checkbox(checked, label, palette()).on_toggle(message(!checked));
        return if bare { tick.bare().view() } else { tick.view() };
    }
    widget::checkbox(checked).label(label).on_toggle(message).into()
}

/// The new look's box alone, where `name` is written by it already.
pub fn bare_tick<'a>(checked: bool, name: impl Into<Cow<'a, str>>, message: impl Fn(bool) -> Message + 'static) -> Element<'a, Message> {
    lume_ui::shell::checkbox::checkbox(checked, name, palette()).bare().on_toggle(message(!checked)).view()
}

/// How far along something is, 0 to 1.
pub fn progress<'a>(value: f32) -> Element<'a, Message> {
    use lume_ui::shell::level;
    if nevoa() {
        return level::level(value, level::Kind::Accent, palette());
    }
    cosmic::iced::widget::progress_bar(0.0..=1.0, value).girth(4.0).into()
}

/// How full a disc is, under its name in the sidebar.
pub fn usage<'a>(value: f32) -> Element<'a, Message> {
    use lume_ui::shell::level;
    let p = on_glass();
    level::level(value, level::Kind::Accent, Palette { accent: glass_accent(&p), ..p })
}

/// How tall a [`progress`] is.
pub fn progress_h() -> f32 {
    if nevoa() { lume_ui::tokens::now().level.height } else { 4.0 }
}

/// A button that opens a list to choose from, with the mark of one.
pub fn chooser_button<'a>(label: String, message: Option<Message>) -> Element<'a, Message> {
    const MARK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="none" stroke="#2e3436" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M8 10l4-4 4 4M8 14l4 4 4-4"/></svg>"##;
    let mut mark = widget::icon::from_svg_bytes(MARK);
    mark.symbolic = true;
    shell_button(label, palette()).trailing(mark).on_press_maybe(message).view()
}

/// A plate inside a dialog, with what it is about.
pub fn plate<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    use cosmic::iced::{Background, Border};
    let content = widget::container(content).padding([8, 10]).width(Length::Fill);
    if nevoa() {
        return lume_ui::shell::sheet::card(palette(), |_| content).width(Length::Fill).view();
    }
    content
        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
            let c = t.cosmic();
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(c.primary(t.transparent).base.into())),
                border: Border {
                    radius: lume_ui::tokens::RADIUS_GROUP.into(),
                    width: 1.0,
                    color: c.bg_divider().into(),
                },
                ..Default::default()
            }
        })))
        .into()
}

/// What pressing a dialog's button means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Plain,
    /// The one the dialog is for.
    Main,
    /// It writes over a file: red in the new look, today's main one.
    Overwrite,
    /// What it does cannot be undone.
    Danger,
}

impl Act {
    fn kind(self) -> Kind {
        match self {
            Act::Plain => Kind::Neutral,
            Act::Main => Kind::Primary,
            Act::Overwrite | Act::Danger => Kind::Danger,
        }
    }
}

/// A dialog's button; without a message it is off.
pub fn button<'a>(label: impl Into<Cow<'a, str>>, act: Act, message: Option<Message>) -> Element<'a, Message> {
    let label = label.into();
    if nevoa() {
        return new_button(label, act, message);
    }
    match act {
        Act::Plain => widget::button::standard(label),
        Act::Main | Act::Overwrite => widget::button::suggested(label),
        Act::Danger => widget::button::destructive(label),
    }
    .on_press_maybe(message)
    .into()
}

/// The same for what has buttons of its own in today's look.
pub fn new_button<'a>(label: impl Into<Cow<'a, str>>, act: Act, message: Option<Message>) -> Element<'a, Message> {
    let button = shell_button(label, palette()).kind(act.kind()).on_press_maybe(message);
    if act == Act::Plain { button.view() } else { button.strong().view() }
}

/// A button that is only its glyph until the pointer is on it, `side` square.
pub fn glyph_button<'a>(glyph: impl Into<Element<'a, Message>>, side: f32, message: Option<Message>) -> Element<'a, Message> {
    let p = palette();
    glyph_button_in(p, p.control.ink_3, glyph, side, false, message)
}

/// The same, on the window's bar; `open` while the menu it opens is.
pub fn bar_button<'a>(
    glyph: impl Into<Element<'a, Message>>,
    side: f32,
    open: bool,
    message: Option<Message>,
) -> Element<'a, Message> {
    let p = on_glass();
    glyph_button_in(p, bar_off(&p), glyph, side, open, message)
}

/// A glyph on the bar with nothing to do: as every control that is off. Not a
/// fainter ink of what is read, which glass brings up to the full one.
fn bar_off(p: &Palette) -> Color {
    p.off(p.fg, lume_ui::tokens::now().control.disabled)
}

/// `off` is the glyph's ink with no `message`.
fn glyph_button_in<'a>(
    p: Palette,
    off: Color,
    glyph: impl Into<Element<'a, Message>>,
    side: f32,
    open: bool,
    message: Option<Message>,
) -> Element<'a, Message> {
    let ring = glass_accent(&p);
    let radius = lume_ui::tokens::now().control.radius_small.min(side / 2.0);
    let ink = if message.is_some() { p.fg } else { off };
    let style = move |veil: Option<cosmic::iced::Color>, focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(cosmic::iced::Background::Color);
        s.border_radius = radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        if focused {
            s.outline_width = lume_ui::tokens::now().control.focus_w;
            s.outline_color = ring;
        }
        s
    };
    widget::button::custom(widget::container(glyph).center_x(side).center_y(side))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(open.then_some(p.control.fill_2), focused)),
            disabled: Box::new(move |_| style(None, false)),
            hovered: Box::new(move |focused, _| style(Some(p.control.fill_2), focused)),
            pressed: Box::new(move |focused, _| style(Some(p.control.fill), focused)),
        })
        .on_press_maybe(message)
        .into()
}

/// A symbol as heavy as the text it is beside.
pub fn glyph<'a>(s: lume_ui::symbol::Symbol, size: f32) -> cosmic::iced::widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    lume_ui::symbol::symbol(s, size, lume_ui::text::Style::Body.weight())
}

/// What closes a card, at the right end of its head.
pub fn close_button<'a>(message: Message) -> Element<'a, Message> {
    use lume_ui::symbol::{sym, symbol};
    glyph_button(symbol(sym::XMARK, 11.0, lume_ui::text::Style::Row.weight()), 28.0, Some(message))
}

/// What is pointed at, chosen or about to take a drop.
pub fn object(chosen: bool, drop: bool, hovered: bool) -> cosmic::iced::widget::container::Style {
    object_in(palette(), chosen, drop, hovered)
}

/// A place in the sidebar that is about to take a drop.
pub fn place_under_drop() -> cosmic::iced::widget::container::Style {
    object_in(on_glass(), false, true, false)
}

fn object_in(p: Palette, chosen: bool, drop: bool, hovered: bool) -> cosmic::iced::widget::container::Style {
    use cosmic::iced::{Background, Border, Color};
    let set = lume_ui::tokens::now();
    let fill = match (drop, chosen, hovered) {
        (true, ..) => Some(p.control.chosen),
        (_, true, _) => Some(if FOCUSED.get() { p.control.chosen } else { p.control.fill_2 }),
        (_, _, true) => Some(p.control.fill),
        _ => None,
    };
    let (width, color) = if drop {
        (DROP_RING_W, glass_accent(&p))
    } else if chosen && p.dark && FOCUSED.get() {
        (1.0, p.control.chosen_line)
    } else {
        (0.0, Color::TRANSPARENT)
    };
    cosmic::iced::widget::container::Style {
        background: fill.map(Background::Color),
        border: Border { radius: set.control.radius.into(), width, color },
        ..Default::default()
    }
}

/// The corners of an item of the folder; `today` are today's.
pub fn object_radius(today: f32) -> f32 {
    if nevoa() { lume_ui::tokens::now().control.radius } else { today }
}

/// The plate and the edge drawn under an item, with its hover at `hover`
/// (0 to 1) of the way.
pub fn item(selected: bool, hover: f32) -> Option<(cosmic::iced::Color, cosmic::iced::Border)> {
    let style = object(selected, false, hover > 0.0);
    let Some(cosmic::iced::Background::Color(mut fill)) = style.background else { return None };
    if !selected {
        fill.a *= hover;
    }
    Some((fill, style.border))
}

/// The plate of the place shown, and what it casts, at `opacity`; flat in a
/// window without the focus.
pub fn raised(opacity: f32) -> (cosmic::iced::Background, [cosmic::iced::Shadow; 2]) {
    use cosmic::iced::{Background, Color, Gradient, Radians, Shadow, gradient::Linear};
    let (p, set) = (on_glass(), lume_ui::tokens::now());
    let faded = |c: Color| Color { a: c.a * opacity, ..c };
    if !FOCUSED.get() {
        return (Background::Color(faded(p.control.fill)), [Shadow::default(); 2]);
    }
    let down = Linear::new(Radians(std::f32::consts::PI))
        .add_stop(0.0, faded(p.control.top))
        .add_stop(1.0, faded(p.control.base));
    let shadows = lume_ui::shell::button::raised(set, &p, [p.control.top, p.control.base]).shadows;
    (Background::Gradient(Gradient::Linear(down)), shadows.map(|s| Shadow { color: faded(s.color), ..s }))
}

/// Around what a drop would go into.
const DROP_RING_W: f32 = 2.0;

/// A line across what it parts, from end to end.
pub fn rule<'a>() -> Element<'a, Message> {
    let line = palette().control.line;
    widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(lume_ui::tokens::now().sheet.line_w)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(cosmic::iced::Background::Color(line)),
            ..Default::default()
        })))
        .into()
}

/// The one at the other end of the buttons, beside them and not one of them.
pub fn aside<'a>(label: &'a str, message: Message) -> Element<'a, Message> {
    if nevoa() { new_button(label, Act::Plain, Some(message)) } else { widget::button::text(label).on_press(message).into() }
}

/// A small one in the operations' panel: `stops` when it ends what is going
/// on, which is said in red without a red plate.
pub fn small_button<'a>(label: &'a str, stops: bool, message: Message) -> Element<'a, Message> {
    if nevoa() {
        let kind = if stops { Kind::Stop } else { Kind::Neutral };
        return shell_button(label, palette()).size(Size::Small).kind(kind).on_press(message).view();
    }
    if stops { widget::button::destructive(label) } else { widget::button::text(label) }.on_press(message).into()
}

/// What is typed in.
pub fn field(input: TextInput<'_, Message>) -> TextInput<'_, Message> {
    field_of(input, false)
}

/// The same, on the window's bar or beside its places.
pub fn field_on_glass(input: TextInput<'_, Message>) -> TextInput<'_, Message> {
    if nevoa() { lume_ui::shell::field::field(input, false, on_glass()) } else { input }
}

/// The same as [`field`]; `wrong` when what is in it is.
pub fn field_of(input: TextInput<'_, Message>, wrong: bool) -> TextInput<'_, Message> {
    if nevoa() { lume_ui::shell::field::field(input, wrong, palette()) } else { input }
}

/// The bar along the window's top, over the sidebar and the folder; none in
/// today's look, whose toolbar is over the folder.
pub fn bar_h() -> f32 {
    if nevoa() { lume_ui::shell::window::height() } else { 0.0 }
}

/// The corners of what is painted from the page's own top: the one by the
/// sidebar is as round as the page is inside its line
/// (`lume_ui::shell::window::page`), or its paint would be square over it.
pub fn page_corners() -> cosmic::iced::border::Radius {
    if nevoa() { [(lume_ui::tokens::now().window.page_radius - 1.0).max(0.0), 0.0, 0.0, 0.0].into() } else { 0.0.into() }
}

/// The strip of the tabs, when there are any.
pub fn tabs_h() -> f32 {
    if nevoa() { 36.0 } else { lume_ui::tokens::TAB_H + 4.0 }
}

/// What is over the folder's items before the tabs.
pub fn over_items() -> f32 {
    if nevoa() { 0.0 } else { lume_ui::unified::STRIP_H }
}

/// What is chosen among a few on the bar, raised in the track of its group.
pub fn choice<'a>(glyph: impl Into<Element<'a, Message>>, chosen: bool, message: Message) -> Element<'a, Message> {
    use lume_ui::shell::button;
    let (p, set) = (on_glass(), lume_ui::tokens::now());
    let t = &set.segmented;
    let (radius, h) = (t.thumb_radius, t.height - 2.0 * t.gap);
    let ink = if chosen { p.fg } else { p.fg_subtle };
    let style = move |over: bool| {
        let mut s = widget::button::Style::new();
        s.border_radius = radius.into();
        s.text_color = Some(if over { p.fg } else { ink });
        s
    };
    let button = widget::button::custom(widget::container(glyph).center_x(32.0).center_y(h))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(false)),
            disabled: Box::new(move |_| style(false)),
            hovered: Box::new(move |_, _| style(true)),
            pressed: Box::new(move |_, _| style(true)),
        })
        .on_press(message);
    if !chosen {
        return button.into();
    }
    lume_ui::relief::relief(button, button::raised(set, &p, [p.control.top, p.control.base]), radius).into()
}

/// The track of a group of [`choice`]s.
pub fn choices(items: Vec<Element<'_, Message>>) -> Element<'_, Message> {
    let (p, t) = (on_glass(), &lume_ui::tokens::now().segmented);
    let (fill, radius, gap) = (p.control.fill_2, t.radius, t.gap);
    widget::container(widget::row::with_children(items).spacing(gap))
        .padding(gap)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(cosmic::iced::Background::Color(fill)),
            border: cosmic::iced::Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// The bar's field that is not typed in yet: pressing it opens it.
pub fn closed_field<'a>(content: impl Into<Element<'a, Message>>, width: f32, message: Message) -> Element<'a, Message> {
    let (p, t) = (on_glass(), &lume_ui::tokens::now().field);
    let ink = p.subtle_on(p.control.fill);
    let style = move |_: bool| {
        let mut s = widget::button::Style::new();
        s.background = Some(cosmic::iced::Background::Color(p.control.fill));
        s.border_radius = t.radius.into();
        s.border_width = t.edge_w;
        s.border_color = p.control.line;
        s.text_color = Some(ink);
        s
    };
    widget::button::custom(widget::container(content).center_y(t.height).padding([0.0, t.pad_x]))
        .padding(0)
        .width(width)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(focused)),
            disabled: Box::new(move |_| style(false)),
            hovered: Box::new(move |focused, _| style(focused)),
            pressed: Box::new(move |focused, _| style(focused)),
        })
        .on_press(message)
        .into()
}

/// The same field open, typed in: as tall, and what it says in its place.
pub fn open_field<'a>(query: &'a str, id: widget::Id, width: f32) -> TextInput<'a, Message> {
    use lume_ui::symbol::sym;
    let p = on_glass();
    let ink = p.subtle_on(p.control.fill);
    let magnifier = field_glyph(sym::MAGNIFYINGGLASS).class(cosmic::style::Text::Color(ink));
    let line = lume_ui::text::Style::Body.line_height();
    let clear = glyph_button_in(p, bar_off(&p), field_glyph(sym::XMARK_CIRCLE_FILL), line, false, Some(Message::SearchInput(String::new())));
    let input = widget::text_input("Search", query)
        .id(id)
        .on_input(Message::SearchInput)
        .on_submit(|_| Message::SearchSubmit)
        .leading_icon(magnifier.into());
    let input = if query.is_empty() { input } else { input.trailing_icon(clear) };
    field_on_glass(input).width(width)
}

/// A glyph in the bar's field, no taller than the line that is typed: the
/// input grows with its icons.
pub fn field_glyph<'a>(s: lume_ui::symbol::Symbol) -> cosmic::iced::widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    let body = lume_ui::text::Style::Body;
    glyph(s, body.size()).line_height(cosmic::iced::widget::text::LineHeight::Absolute(body.line_height().into()))
}

/// Between that glyph and the words, as the input has it.
pub const FIELD_GAP: f32 = 8.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// As `lume_ui::sidebar::on_glass` leaves it: the plate as strong as the
    /// name still reads on, over white behind a dark window.
    #[test]
    fn the_place_shown_is_read_under_the_pointer_too() {
        use lume_ui::palette::{Place, READS, contrast, over};
        // The new look's own, whichever this was built with.
        let mut solid = Palette::new(true, Color::from_rgb8(0xAB, 0xB1, 0xFF), 1.0);
        solid.fg = Color::from_rgb8(0xF4, 0xF4, 0xF2);
        let white = |a: f32| Color { a, ..Color::WHITE };
        (solid.control.top, solid.control.fill, solid.control.fill_2) = (white(0.15), white(0.07), white(0.13));
        assert_eq!(veil_on_place(&solid, solid.control.fill), solid.control.fill, "solid: as it was");
        for percent in [86.0_f32, 70.0] {
            let mut p = solid;
            (p.place, p.card.bg) = (Place::Window, Color { a: percent / 100.0, ..Color::from_rgb8(31, 31, 31) });
            let glass = over(Color::WHITE, p.card.bg, p.card.bg.a);
            let reads = |plate: Color, veil: Color| contrast(p.fg, over(over(glass, plate, plate.a), veil, veil.a));
            let mut top = p.control.top;
            while reads(top, Color::TRANSPARENT) < READS {
                top.a -= 0.001;
            }
            p.control.top = top;
            for veil in [p.control.fill, p.control.fill_2] {
                let shown = veil_on_place(&p, veil);
                assert!(reads(top, shown) >= READS, "{percent} %: {:.2}", reads(top, shown));
            }
            // At the drawing's opacity it still tells the pointer is there, and
            // pressed; at 70 %, the two together would not read.
            let [hover, pressed] = [p.control.fill, p.control.fill_2].map(|veil| veil_on_place(&p, veil).a);
            if percent > 80.0 {
                assert!(hover == p.control.fill.a && pressed > hover, "{hover} {pressed}");
            } else {
                assert!(hover < 0.01 && pressed < 0.02, "{hover} {pressed}");
            }
        }
    }

    /// Opened, the bar's field stays as it was: it neither grows nor moves.
    #[test]
    fn the_bar_s_field_opens_in_its_place() {
        use cosmic::iced::advanced::{layout::Limits, widget::Tree};
        use cosmic::iced::core::renderer::Headless;
        if !nevoa() {
            return;
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let size = |mut element: Element<'_, Message>| {
            let mut tree = Tree::new(&element);
            let limits = Limits::new(cosmic::iced::Size::ZERO, cosmic::iced::Size::new(600.0, 600.0));
            element.as_widget_mut().layout(&mut tree, &renderer, &limits).size()
        };
        let closed = size(closed_field(lume_ui::text::body("Search"), 176.0, Message::SearchToggle));
        for query in ["", "harbor"] {
            assert_eq!(size(open_field(query, widget::Id::unique(), 176.0).into()), closed, "{query:?}");
        }
    }

    /// Whatever the window shows of what is behind it.
    #[test]
    fn a_glyph_that_is_off_on_the_bar_does_not_look_on() {
        use lume_ui::palette::{Place, READS, contrast, over};
        for dark in [true, false] {
            for percent in [100.0_f32, 86.0, 70.0] {
                let mut p = Palette::new(dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0);
                if percent < 100.0 {
                    (p.place, p.card.bg.a) = (Place::Window, percent / 100.0);
                }
                let p = lume_ui::sidebar::on_glass(&p);
                let behind = if dark { Color::WHITE } else { Color::BLACK };
                let bar = over(behind, p.card.bg, p.card.bg.a);
                let (on, off) = (contrast(p.fg, bar), contrast(bar_off(&p), bar));
                assert!(on >= READS, "dark {dark} at {percent} %: {on:.2}");
                assert!(off < 0.6 * on, "dark {dark} at {percent} %: {off:.2} off, {on:.2} on");
            }
        }
    }

    #[test]
    fn only_what_destroys_is_red() {
        assert_eq!([Act::Plain, Act::Main].map(Act::kind), [Kind::Neutral, Kind::Primary]);
        assert_eq!([Act::Overwrite, Act::Danger].map(Act::kind), [Kind::Danger; 2]);
    }
}
