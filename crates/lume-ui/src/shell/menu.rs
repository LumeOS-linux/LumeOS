//! A menu: its rows on a sheet with a menu's corners. The measures are
//! `[menu]`; where the pointer goes in the menus that follow it themselves is
//! still [`crate::shell::menu_plate`]'s.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Padding};
use cosmic::widget::{self, container};

use lume_tokens::Set;

use crate::palette::{Palette, Place, SEEN};
use crate::relief::Relief;
use crate::shell::faint::faint;
use crate::shell::lift::Lift;
use crate::shell::{button, hand, row, sheet, stop};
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
    /// What a program draws itself, and how tall it is: see [`own`].
    Own(Element<'a, M>, f32),
}

impl<M> Line<'_, M> {
    /// Whether the keyboard stops on it.
    pub fn takes(&self) -> bool {
        match self {
            Line::Item(item) => item.enabled,
            Line::Back(..) => true,
            Line::Separator | Line::Header(_) | Line::Note(_) | Line::Own(..) => false,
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
            Line::Own(_, height) => *height,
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
    /// Whether it is, of what can be.
    checked: Option<bool>,
    sub: bool,
    closes: bool,
    danger: bool,
    enabled: bool,
    lit: bool,
}

pub fn item<'a, M>(label: impl Into<Cow<'a, str>>, message: M) -> Item<'a, M> {
    Item { label: label.into(), detail: None, message, icon: None, key: None, checked: None, sub: false, closes: false, danger: false, enabled: true, lit: false }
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

/// A control among the lines, `height` tall: a segmented one as wide as the
/// menu, a name and its stepper. As wide as the rows' plates, with no room of
/// its own: a word begins `[menu] text_pad_l` in, as theirs. It is no row, so
/// nothing lights under it and the keyboard's arrows go by it.
pub fn own<'a, M>(content: impl Into<Element<'a, M>>, height: f32) -> Line<'a, M> {
    Line::Own(content.into(), height)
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
        self.checked = Some(checked);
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

    /// What it does cannot be undone: it is red before the pointer is on it,
    /// too, where red reads (on the dark glass it is in the common ink). Only for what deletes for good. Move to Trash is a plain line,
    /// and what closes or quits is [`Item::closes`].
    #[must_use]
    pub fn danger(mut self) -> Self {
        self.danger = true;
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
    Menu { lines, palette, width: tokens::now().menu.width.into(), tall: false, marks_left: false, most: None, above: None, lit: None, on_pointer: None, scroll_id: None, keys: false }
}

/// How wide a menu has to be for a row of it, with an icon, to say all of its
/// name and of its shortcut. It is measured letter by letter: to be kept. The
/// check at the right and the arrow of a submenu are not counted.
pub fn width_for(label: &str, key: Option<&str>) -> f32 {
    let t = &tokens::now().menu;
    let said = |words, style: Style| text::width(words, style.font(), style.size()).ceil();
    let key = key.map_or(0.0, |key| t.key_gap + t.icon_gap + said(key, Style::Compact));
    2.0 * t.card_pad + t.text_pad_l + t.icon_col + t.icon_gap + said(label, Style::Row) + key + t.text_pad_r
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
    keys: bool,
}

/// A row when the pointer or the keyboard is on it.
#[derive(Debug, Clone, Copy)]
struct Lit {
    plate: [Color; 2],
    pressed: [Color; 2],
    ink: Color,
    /// What is fainter than the name.
    faint: Color,
    /// With a raised control's shadows.
    raised: bool,
}

fn lit(set: &Set, p: &Palette, closes: bool) -> Lit {
    let c = &p.control;
    if closes {
        let ink = p.on_still(p.danger, c.danger_soft);
        return Lit { plate: [c.danger_soft; 2], pressed: [c.danger_soft; 2], ink, faint: ink, raised: false };
    }
    let [plate, pressed] = p.menu_veils(set);
    if plate.a > 0.0 {
        return Lit { plate: [plate; 2], pressed: [pressed; 2], ink: p.fg, faint: p.subtle_on(pressed), raised: false };
    }
    // All in the whole ink over the dark glass, where nothing else reads.
    let faint = if p.dark && p.place != Place::Solid { p.fg } else { p.fg_subtle };
    Lit { plate: [c.top, c.base], pressed: [c.top, c.base], ink: p.fg, faint, raised: true }
}

/// The check of what is on, in one colour: seen on a line that is lit, and
/// pressed, too.
fn mark(set: &Set, p: &Palette) -> Color {
    p.on_plates(p.mark(), &p.menu_veils(set), SEEN, false)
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

    /// The line lit, by its place in the list: where the keyboard is, or the
    /// one whose menu is open. The one under the pointer is lit too, unless
    /// it is told to the program ([`Menu::on_pointer`]): then no other is. While
    /// Tab or an arrow has the keyboard on a line, that one is, and not the
    /// one under a pointer that is still.
    #[must_use]
    pub fn lit(mut self, line: Option<usize>) -> Self {
        self.lit = line;
        self
    }

    /// Told the line the pointer moves on, by its place in the list, while it
    /// is not the one lit: with [`Menu::lit`], one line is, the last that the
    /// pointer or the keyboard went to. A pointer that is still says nothing.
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

    /// The arrows go to its lines from the moment it opens, not only once Tab
    /// has come in to it. For one that is open by itself over the program, with
    /// no field over its lines and no keys of the program's in it.
    #[must_use]
    pub fn keys(mut self) -> Self {
        self.keys = true;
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
        let (left, on, most, above) = (self.marks_left, self.lit, self.most, self.above);
        let (on_pointer, scroll_id, keys) = (self.on_pointer, self.scroll_id, self.keys);
        // Whose it is to say which line is lit: the program's or the pointer's.
        let told = on_pointer.is_some();
        let icons = self.lines.iter().any(|l| matches!(l, Line::Item(i) if i.icon.is_some() || (left && i.checked == Some(true))));
        let lines = self.lines;
        let takes: Vec<bool> = lines.iter().map(Line::takes).collect();
        sheet::sheet(self.palette, |p| {
            let rows = lines.into_iter().enumerate().map(|(i, line)| {
                let lit = on == Some(i);
                let message = on_pointer.as_ref().filter(|_| line.takes()).map(|message| message(i));
                let begins = lit || matches!(&line, Line::Item(i) if i.lit);
                let row = stop::chosen(one(line, p, Row { icons, left, tall, lit, told }), begins);
                match message {
                    // On a move, not on coming in: that is told of a row that
                    // comes under a pointer that is still, too. Lit it has
                    // nothing to tell, and is the same widgets: a press that
                    // began before it was is still its own.
                    Some(message) => {
                        let area = widget::mouse_area(row);
                        if lit { area.into() } else { area.on_move(move |_| message.clone()).into() }
                    }
                    None => row,
                }
            });
            let rows: Element<'a, M> = widget::column::with_children(rows.collect::<Vec<Element<'a, M>>>()).into();
            // Where the program says it, it says of the keyboard, too.
            let rows = if p.nevoa && !told { hand::hand(rows, takes) } else { rows };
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
            // Round what scrolls, to bring the row the keyboard goes to in sight.
            let rows = if keys { stop::open(rows, &p) } else { stop::stop(rows, &p) };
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
    /// The pointer lights none.
    told: bool,
}

fn one<'a, M: Clone + 'static>(line: Line<'a, M>, p: Palette, Row { icons, left, tall, lit: on, told }: Row) -> Element<'a, M> {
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
        Line::Own(content, height) => {
            return container(content).width(Length::Fill).center_y(height).into();
        }
        Line::Back(title, message) => {
            let title = text::emphasized(title, Style::Callout);
            let row = widget::row::with_capacity(2).spacing(t.icon_gap).align_y(Alignment::Center);
            let arrow = crate::symbol::symbol(crate::symbol::sym::CHEVRON_LEFT, t.sub, Style::Row.weight());
            return pressed_row(row.push(arrow).push(title).into(), Some(message), p, height, on, told, false, p.fg);
        }
        Line::Item(item) => item,
    };
    let on = on || item.lit;
    let shown = |c: Color| if item.enabled { c } else { Color { a: c.a * t.disabled, ..c } };
    let red = item.danger.then(|| p.on_soft(p.danger, p.control.danger_soft));
    let ink = shown(red.unwrap_or(p.fg));
    let mut row_of = widget::row::with_capacity(6).spacing(t.icon_gap).align_y(Alignment::Center);
    if icons {
        let mark = (left && item.checked == Some(true)).then(|| row::check_of(t.check, shown(mark(tokens::now(), &p))).into());
        let icon = item.icon.or(mark).unwrap_or_else(|| widget::Space::new().into());
        row_of = row_of.push(container(icon).center_x(t.icon_col));
    }
    // It has no ink of its own, to take the row's under the pointer.
    let line = |words: text::Text<'a>| words.wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))).width(Length::Fill);
    let name = line(text::text(item.label, Style::Row));
    row_of = match item.detail {
        Some(detail) => {
            let detail = faint(line(text::subheadline(detail)));
            row_of.push(widget::column::with_capacity(2).push(name).push(detail).width(Length::Fill))
        }
        None => row_of.push(name),
    };
    if item.checked == Some(true) && !left {
        row_of = row_of.push(row::check_of(t.check, shown(mark(tokens::now(), &p))));
    }
    if let Some(key) = item.key {
        row_of = row_of.push(widget::Space::new().width(t.key_gap - t.icon_gap));
        row_of = row_of.push(faint(text::text(key, Style::Compact).wrapping(Wrapping::None)));
    }
    if item.sub {
        row_of = row_of.push(faint(crate::symbol::symbol(crate::symbol::sym::CHEVRON_RIGHT, t.sub, Style::Row.weight())));
    }
    let message = item.enabled.then_some(item.message);
    let row = pressed_row(row_of.into(), message, p, height, on, told, item.closes || item.danger, ink);
    match item.checked {
        Some(it_is) => crate::told::ticked(it_is, row),
        None => row,
    }
}

/// What is pressed of a menu, `content` on its plate.
#[allow(clippy::too_many_arguments)]
fn pressed_row<'a, M: Clone + 'static>(content: Element<'a, M>, message: Option<M>, p: Palette, height: f32, on: bool, told: bool, closes: bool, ink: Color) -> Element<'a, M> {
    let t = &tokens::now().menu;
    let Lit { plate, pressed, ink: over, faint: over_faint, raised } = lit(tokens::now(), &p, closes);
    let off = message.is_none();
    let content = container(content).center_y(height).padding(Padding { left: t.text_pad_l, right: t.text_pad_r, ..Padding::ZERO });
    let icon = match &message {
        _ if ink != p.fg && message.is_some() => ink,
        Some(_) => p.fg_subtle,
        None => Color { a: p.fg_subtle.a * t.disabled, ..p.fg_subtle },
    };
    let style = move |plate: Option<[Color; 2]>, ink: Color| {
        let mut s = widget::button::Style::new();
        s.background = plate.map(button::plate);
        s.border_radius = t.highlight_radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(if plate.is_some() { over_faint } else { icon });
        s
    };
    let (rest, rest_ink) = if on && message.is_some() { (Some(plate), over) } else { (None, ink) };
    let (hover, hover_ink) = if told { (rest, rest_ink) } else { (Some(plate), over) };
    let around = button::lifted(tokens::now(), &p);
    let around = if !raised || message.is_none() || (told && !on) { Relief { shadows: Default::default(), ..around } } else { around };
    let button = widget::button::custom(content)
        .padding(0)
        .width(Length::Fill)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest, rest_ink)),
            disabled: Box::new(move |_| style(None, ink)),
            hovered: Box::new(move |_, _| style(hover, hover_ink)),
            pressed: Box::new(move |_, _| style(Some(pressed), over)),
        })
        .on_press_maybe(message);
    let row = Lift::new(button, around, t.highlight_radius);
    let row: Element<'a, M> = if on { row.into() } else { row.under_pointer().into() };
    if off { stop::out(row, &p) } else { row }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::advanced::widget::{Tree, tree};

    fn shape(tree: &Tree) -> Vec<tree::Tag> {
        std::iter::once(tree.tag).chain(tree.children.iter().flat_map(shape)).collect()
    }

    /// A widget of another kind in its place would begin anew, and a press
    /// that began on it would be lost.
    #[test]
    fn a_line_that_lights_is_the_same_widgets() {
        let p = Palette::new(true, Color::BLACK, 1.0);
        let view = |lit: Option<usize>, told: bool| {
            let lines = vec![item("Open", 0).icon(widget::Space::new()).into(), separator(), item("Close", 1).key("Ctrl+W").closes().into()];
            let menu = menu(lines, p).lit(lit);
            let view: Element<'_, usize> = if told { menu.on_pointer(|i| i).view() } else { menu.view() };
            shape(&Tree::new(view.as_widget()))
        };
        for told in [true, false] {
            let still = view(None, told);
            assert!(still.len() > 10, "all of it: {}", still.len());
            for lit in [0, 2] {
                assert!(view(Some(lit), told) == still, "line {lit}, told {told}");
            }
        }
    }

    /// The plate is told from the sheet, and what is written on it reads: on
    /// glass over white and over black, and on the solid sheet. In the dark it
    /// is a veil too, of the ink.
    #[test]
    fn in_the_light_the_lit_line_is_seen_on_its_sheet() {
        use crate::palette::{contrast, over};
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        let accent = |dark: bool| match set.palette.accent.get(dark) {
            lume_tokens::Paint::Color { opaque, .. } => tokens::color(opaque),
            _ => unreachable!(),
        };
        for own in [None, Some(Color::from_rgb8(0x00, 0x6E, 0xCE)), Some(Color::from_rgb8(0xE8, 0xA3, 0x17))] {
            let solid = Palette::of(&set, false, own.unwrap_or(accent(false)), 1.0, true);
            let glass = solid.with_popup_material(Some(set.popup_glass.opacity)).popup_look_of(&set, 0.0).on_sheet();
            let on = |ground: Color| over(ground, glass.card.bg, glass.card.bg.a);
            for (name, p, sheet) in [("solid", solid, solid.sheet.solid), ("over white", glass, on(Color::WHITE)), ("over black", glass, on(Color::BLACK))] {
                let l = lit(&set, &p, false);
                assert!(!l.raised && l.plate[0] == l.plate[1]);
                for (state, plate) in [("lit", l.plate[0]), ("pressed", l.pressed[0])] {
                    let under = over(sheet, plate, plate.a);
                    let [seen, word, faint, check] = [sheet, l.ink, l.faint, mark(&set, &p)].map(|c| contrast(c, under));
                    println!("{own:?} {name} {state}: sheet {seen:.2}, word {word:.2}, shortcut {faint:.2}, mark {check:.2}");
                    assert!(seen >= 1.15 && word >= 4.5 && faint >= 4.49 && check >= 2.99, "{own:?} {name} {state}: {seen:.2} {word:.2} {faint:.2} {check:.2}");
                }
                let deep = |plate: Color| contrast(sheet, over(sheet, plate, plate.a));
                assert!(deep(l.pressed[0]) > deep(l.plate[0]) + 0.05, "{own:?} {name}: pressed is deeper");
                let red = lit(&set, &p, true);
                assert_eq!((red.plate, red.raised), ([p.control.danger_soft; 2], false));
            }
        }
        let dark = Palette::of(&set, true, accent(true), 1.0, true);
        let l = lit(&set, &dark, false);
        let veil = |a: f32| [Color { a, ..dark.fg }; 2];
        assert_eq!((l.plate, l.pressed, l.raised), (veil(0.13), veil(0.19), false));
    }

    #[test]
    fn a_line_of_the_program_s_own_is_as_tall_as_it_says() {
        let set = tokens::now();
        let p = Palette::new(true, Color::WHITE, 1.0);
        let lines = vec![item("A", ()).into(), separator(), own(widget::Space::new(), 40.0), item("B", ()).into()];
        assert!(!lines[2].takes());
        let menu: Menu<'_, ()> = menu(lines, p);
        let own_at = menu.line_y(2);
        assert_eq!(menu.line_y(3) - own_at, 40.0);
        assert_eq!(menu.height(), menu.line_y(3) + set.menu.row_h + set.menu.card_pad);
    }

    #[test]
    fn a_line_begins_where_those_over_it_end() {
        let p = Palette::new(true, Color::BLACK, 1.0);
        let t = &tokens::now().menu;
        let menu = menu(vec![item("Open", ()).into(), separator(), item("Close", ()).into()], p).above(widget::Space::new(), 40.0);
        assert_eq!(menu.line_y(0), t.card_pad + 40.0);
        assert_eq!(menu.line_y(2), menu.line_y(0) + t.row_h + 2.0 * t.sep_gap + t.sep_h);
        assert_eq!(menu.height(), menu.line_y(2) + t.row_h + t.card_pad);
        assert!(!menu.lines[1].takes() && menu.lines[2].takes());
    }
}
