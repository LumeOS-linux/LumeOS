//! The table drawn: its titles and its rows. Only the rows in sight are
//! built (`virtual_list`), at the design's 25 px.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding};
use cosmic::widget::{self, Space, container, mouse_area};
use lume_ui::shell::fast_wheel::fast_wheel;
use lume_ui::symbol::sym;
use lume_ui::virtual_list::{self, virtual_list};

use crate::icons::Icons;
use crate::look::Look;
use crate::table::{Column, Field, Key, Row, Table};
use crate::{fmt, foot, nevoa, text};

pub const ROW_H: f32 = 25.0;
pub const TITLES_H: f32 = 27.5;
/// Between the window's edge and the rows' plates.
const SIDE: f32 = 10.0;
/// Between a column's edge and its text.
const CELL: f32 = 10.0;
/// Over the first row and under the last.
pub const EDGE: f32 = 2.5;
const MARK: f32 = 17.5;
const ARROW: f32 = 12.5;
const GAP: f32 = 7.5;
const RADIUS: f32 = 7.0;
const TEXT: f32 = 12.5;
/// The name's own inset, less than a cell's: the arrow stands out.
const LEAD: f32 = 5.0;

/// `v` on a whole physical pixel.
pub fn snap(v: f32, scale: f32) -> f32 {
    (v * scale).round() / scale
}

/// What a table's view says.
pub struct Says<M> {
    pub select: fn(Key) -> M,
    pub open: fn(Key) -> M,
    pub toggle: fn(Key) -> M,
    pub order: fn(Field) -> M,
    pub range: fn(virtual_list::Update) -> M,
}

fn title<'a, M: Clone + 'static>(column: &Column, table: &Table, look: &Look, scale: f32, say: fn(Field) -> M) -> Element<'a, M> {
    let (field, down) = table.order();
    let on = field == column.field;
    let (weight, color) = if on { (Weight::Semibold, look.fg) } else { (Weight::Normal, look.sub) };
    let mut items: Vec<Element<'a, M>> = vec![text::label(column.title, 11.0, weight, color).into()];
    if on {
        let arrow = if down { sym::CHEVRON_DOWN } else { sym::CHEVRON_UP };
        items.push(text::glyph(arrow, 7.5, Weight::Bold, look.fg).into());
    }
    let numeric = column.field.numeric();
    let row = widget::row::with_children(items).spacing(4).align_y(Alignment::Center);
    let cell = container(row)
        .width(if column.field == Field::Name { Length::Fill } else { Length::Fixed(column.width) })
        .height(Length::Fill)
        .padding([0.0, CELL])
        .align_x(if numeric { Alignment::End } else { Alignment::Start })
        .align_y(Alignment::Center);
    let press: Element<'a, M> = mouse_area(cell).on_press(say(column.field)).into();
    let press = match column.field.note() {
        Some(note) if look.nevoa => {
            let words = text::label(note, 11.0, Weight::Semibold, look.fg);
            widget::tooltip(press, nevoa::note(words, look), widget::tooltip::Position::Bottom)
                .gap(2)
                .class(cosmic::theme::Container::custom(|_| container::Style::default()))
                .into()
        }
        Some(note) => widget::tooltip(press, text::label(note, 11.0, Weight::Normal, look.fg), widget::tooltip::Position::Bottom)
            .gap(2)
            .class(cosmic::theme::Container::custom({
                let look = *look;
                move |_| container::Style {
                    background: Some(Background::Color(look.plate)),
                    border: Border { radius: 6.0.into(), width: 1.0 / scale, color: look.line },
                    ..Default::default()
                }
            }))
            .into(),
        None => press,
    };
    if column.field == Field::Name {
        return press;
    }
    // The hairline before each column but the first.
    let hair = container(Space::new()).width(1.0 / scale).height(15).class(foot::fill(look.line));
    widget::row::with_children(vec![hair.into(), press]).align_y(Alignment::Center).into()
}

/// The room a column takes, its hairline included.
fn width(column: &Column, scale: f32) -> f32 {
    column.width + 1.0 / scale
}

/// The titles' line.
pub fn titles<'a, M: Clone + 'static>(table: &Table, look: &Look, scale: f32, say: &Says<M>) -> Element<'a, M> {
    let name = Column { field: Field::Name, title: "Name", width: 0.0 };
    let mut items = vec![title(&name, table, look, scale, say.order)];
    items.extend(table.tab.columns().iter().map(|c| title(c, table, look, scale, say.order)));
    let line = container(Space::new()).width(Length::Fill).height(1.0 / scale).class(foot::fill(look.line));
    let row = widget::row::with_children(items).width(Length::Fill).height(Length::Fill).align_y(Alignment::Center);
    container(widget::column::with_children(vec![row.into(), line.into()]))
        .padding([0.0, SIDE])
        .width(Length::Fill)
        .height(snap(TITLES_H, scale))
        .into()
}

fn row<'a, M: Clone + 'static>(
    at: usize,
    row: &'a Row,
    table: &Table,
    icons: &Icons,
    look: &Look,
    scale: f32,
    say: &Says<M>,
) -> Element<'a, M> {
    let selected = table.selected.as_ref() == Some(&row.key);
    let faded = |c: Color| if row.gone { Color { a: c.a * 0.4, ..c } } else { c };
    let (fg, sub) = if selected && !look.nevoa { (look.on_accent, look.on_accent) } else { (faded(look.fg), faded(look.sub)) };

    let size = if look.nevoa { nevoa::row_size() } else { TEXT };
    let mut name: Vec<Element<'a, M>> = Vec::with_capacity(6);
    let arrow: Element<'a, M> = match row.open {
        Some(open) => {
            let glyph = if open { sym::CHEVRON_DOWN } else { sym::CHEVRON_RIGHT };
            let glyph = container(text::glyph(glyph, 8.5, Weight::Bold, sub))
                .center_x(Length::Fixed(ARROW))
                .center_y(Length::Fill);
            mouse_area(glyph).on_press((say.toggle)(row.key.clone())).into()
        }
        None => Space::new().width(ARROW).into(),
    };
    name.push(arrow);
    name.push(Space::new().width(GAP).into());
    name.push(icons.view(&row.mark, MARK, sub));
    name.push(Space::new().width(GAP).into());
    name.push(text::label(&*row.name, size, Weight::Normal, fg).into());
    if let Some(count) = &row.count {
        name.push(Space::new().width(GAP).into());
        name.push(text::number(count.as_str(), 11.0, Weight::Normal, sub).into());
    }
    let lead = if row.child() { LEAD + MARK } else { LEAD };
    let name = container(widget::row::with_children(name).align_y(Alignment::Center))
        .padding(Padding { left: lead, right: CELL, ..Padding::ZERO })
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::Center)
        .clip(true);

    let (sorted, _) = table.order();
    let mut items: Vec<Element<'a, M>> = vec![name.into()];
    for (column, value) in table.tab.columns().iter().zip(&row.cells) {
        // What the table is sorted by reads first.
        let color = if column.field == sorted { fg } else { sub };
        let numeric = column.field.numeric();
        let value = if value == fmt::NONE || !numeric {
            text::label(value.as_str(), size, Weight::Normal, color)
        } else {
            text::number(value.as_str(), size, Weight::Normal, color)
        };
        items.push(
            container(value)
                .width(width(column, scale))
                .padding([0.0, CELL])
                .align_x(if numeric { Alignment::End } else { Alignment::Start })
                .into(),
        );
    }
    let (plate, line) = match () {
        () if selected && look.nevoa => {
            let (plate, line) = nevoa::chosen(look);
            (Some(plate), line)
        }
        () if selected => (Some(look.accent), Color::TRANSPARENT),
        () if at % 2 == 0 => (Some(look.zebra), Color::TRANSPARENT),
        () => (None, Color::TRANSPARENT),
    };
    let radius = if look.nevoa { lume_ui::tokens::now().control.radius } else { RADIUS };
    let line_w = if line.a > 0.0 { 1.0 / scale } else { 0.0 };
    let cells = container(widget::row::with_children(items).align_y(Alignment::Center).height(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: plate.map(Background::Color),
            border: Border { radius: radius.into(), width: line_w, color: line },
            ..Default::default()
        })));
    let mut area = mouse_area(cells).on_press((say.select)(row.key.clone()));
    if !matches!(row.key, Key::Interface(_)) {
        area = area.on_double_press((say.open)(row.key.clone()));
    }
    container(area).padding([0.0, SIDE]).width(Length::Fill).height(Length::Fill).into()
}

/// The rows, in their own scroll.
pub fn rows<'a, M: Clone + 'static>(
    table: &'a Table,
    list: &virtual_list::State,
    id: widget::Id,
    icons: &Icons,
    look: &Look,
    scale: f32,
    say: Says<M>,
) -> Element<'a, M> {
    if table.rows.is_empty() {
        let words = match () {
            () if !table.is_ready() => "",
            () if !table.query.trim().is_empty() => "No Results",
            () => "Nothing to Show",
        };
        return container(text::label(words, 13.0, Weight::Normal, look.sub))
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into();
    }
    let list = virtual_list(list, table.rows.len(), snap(ROW_H, scale), say.range, |at| {
        row(at, &table.rows[at], table, icons, look, scale, &say)
    })
    .padding_top(snap(EDGE, scale))
    .padding_bottom(snap(EDGE, scale));
    // Not its `on_scroll`: that would build the window again at every frame.
    fast_wheel(list).id(id).width(Length::Fill).height(Length::Fill).into()
}
