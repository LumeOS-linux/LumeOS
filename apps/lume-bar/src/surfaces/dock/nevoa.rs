//! The Dock in the new look: its plate, the name over an icon and the windows'
//! card, on the sheets, cards and controls of lume_ui. Nothing here decides
//! what a click does, nor where an icon goes: that is the Dock's, the same in
//! both looks.

use cosmic::iced::{Alignment, Padding};
use cosmic::iced::advanced::text::EllipsizeHeightLimit;
use cosmic::iced::widget::text::{Ellipsize, Wrapping};
use lume_ui::palette::{Place, SEEN, atop};
use lume_ui::shell::button::{self, button};
use lume_ui::shell::fit::Line;
use lume_ui::shell::label::{self, label};
use lume_ui::shell::sheet::{card, sheet};
use lume_ui::text::{self as ui_text, Style};
use lume_ui::tokens;

use super::*;

/// Whether the Dock and the previews are drawn in the new look. The one place
/// that asks, and it goes with the old one.
pub(in crate::surfaces) fn on() -> bool {
    crate::surfaces::kit::nevoa()
}

pub(super) const SHAPE: Shape = Shape {
    dot_off: 4.0,
    dot_focused: 12.0,
    dot_minimized: 5.0,
    separator_inset: 0.18,
    tip_air: 16.5,
    menu_air: 9.5,
    peek_air: 9.5,
    plate_spare: 2.5,
    head_gap: 10.0,
    foot_gap: 0.0,
};

/// The plate of an app with no icon and the sign on it, both opaque: the
/// Dock's glass takes the colour of anything, and an app's icon does not. The
/// line around it is the sheets', and opaque too: the glass may come to the
/// plate's own colour (F94).
pub(super) fn no_icon(look: &Look) -> (Color, Color, Color) {
    let plate = atop(look.control.fill_2, look.sheet.solid);
    (plate, atop(look.fg_subtle, plate), atop(look.sheet.line, plate))
}

/// `ink`, the secondary or the accent, for a window's dot on a plate of
/// `alpha`, the opacity in use: itself, or as near to it as is seen (3 to 1)
/// over the worst there can be behind; the whole ink where nothing is. How
/// clear the plate is was chosen by the user and stays.
pub(super) fn dot(ink: Color, look: &Look, alpha: f32) -> Color {
    let mut p = *look;
    // As `plate` draws it.
    p.card.bg = if look.popup_opacity.is_some() { Color { a: alpha, ..look.card.bg } } else { look.sheet.solid };
    p.place = Place::Window;
    // An accent the user picked nears the whole ink too: at the nearest
    // lightness that is seen here it could go the other way, and be lost over
    // everything else.
    p.picked = false;
    // A dot has no veil under the pointer.
    p.control.fill = Color::TRANSPARENT;
    p.on_row(ink, SEEN)
}

/// The mark of the window in use, and the line around it: the accent on its own
/// where it is seen, else, in the dark, the accent as it is in a line of the
/// ink it would have neared, so that its colour is not lost (F94). By the worst
/// behind the plate and not by what is there now: the mark has one shape.
pub(super) fn in_use(look: &Look, alpha: f32) -> (Color, Option<Color>) {
    let seen = dot(look.accent, look, alpha);
    if look.dark && seen != look.accent { (look.accent, Some(dot(look.fg, look, alpha))) } else { (seen, None) }
}

/// A mark with a line, drawn at `x`, `y` and `w` by `h`, and how wide the line
/// is, on an output of `px` pixels per logical one: all on whole pixels, about
/// the same middle. A line of 1 that is half on a pixel is half its ink.
pub(super) fn on_grid(x: f32, y: f32, w: f32, h: f32, px: f32) -> (Rectangle, f32) {
    let side = |v: f32| (v * px).round();
    let at = |v: f32, long: f32| ((v + long / 2.0) * px - side(long) / 2.0).round() / px;
    (Rectangle { x: at(x, w), y: at(y, h), width: side(w) / px, height: side(h) / px }, px.round().max(1.0) / px)
}

/// The middle, across the edge, of a row whose dots of `dot` start at `at`:
/// where the marks with a line have theirs once [`on_grid`], so that the dots
/// between them are on it too.
pub(super) fn row_middle(at: f32, dot: f32, px: f32) -> f32 {
    let deep = SHAPE.dot_minimized;
    on_grid(0.0, at + (dot - deep) / 2.0, deep, deep, px).0.center_y()
}

/// The room beside the windows' card, which its shadow takes.
pub(super) fn card_room() -> f32 {
    tokens::now().sheet.shadow_blur
}

/// Around the tile of the window in use, outside it.
const RING: f32 = 2.0;
/// Between what is in the card's head.
const HEAD_GAP: f32 = 8.0;
/// A round button over a picture.
const ACTION: f32 = 22.0;
/// The tile's foot to what is written in it.
const FOOT_PAD: f32 = 3.0;

/// The plate: a sheet as opaque as the Dock's own setting says.
pub(super) fn plate<'a>(look: &Look, alpha: f32, size: Size, radius: f32) -> Element<'a, Msg> {
    let mut look = *look;
    look.card.bg.a = alpha;
    // Its glass is its own, not the popups': with the blur off there is none, and the sheet is solid.
    if look.popup_opacity.is_some() {
        look.place = Place::Sheet;
    }
    sheet(look, |_| widget::Space::new().width(size.width).height(size.height)).corners(radius).view()
}

/// An app's name, on a small sheet with no arrow.
pub(super) fn name<'a>(name: String, look: &Look) -> Element<'a, Msg> {
    sheet(*look, |_| {
        container(ui_text::text(name, Style::Readout).wrapping(Wrapping::None)).height(TIP_H).align_y(Alignment::Center)
    })
    .padding([0.0, NAME_PAD])
    .corners(tokens::now().dock.tip_radius)
    .view()
}

fn one_line<'a>(text: impl Into<std::borrow::Cow<'a, str>> + 'a, style: Style, strong: bool, ink: Color) -> widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    ui_text::styled(text, style, strong)
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(ink))
}

/// What a press on a tile's picture or foot does.
fn raise(w: &hypr::Client) -> Msg {
    Msg::Raise(w.address.clone(), w.workspace.name.clone())
}

impl Dock {
    /// [`Dock::windows_card`] in the new look.
    pub(super) fn windows_sheet<'a>(
        &'a self,
        app: &'a App,
        widths: &[f32],
        thumb_h: f32,
        width: f32,
        hovered_addr: Option<&str>,
        look: &Look,
        hypr: &hypr::State,
    ) -> Element<'a, Msg> {
        sheet(*look, |p| {
            let tiles = app.windows.iter().zip(widths).map(|(w, &tw)| {
                let hovered = hovered_addr.is_some_and(|a| a == w.address);
                self.tile(app, w, Size::new(tw, thumb_h), hovered, &p, hypr)
            });
            // Each tile has its ring's room around it, which the gaps give.
            let row = widget::row::with_children(tiles.collect::<Vec<_>>()).spacing(TILE_GAP - 2.0 * RING);
            widget::column::with_children(vec![self.head(app, &p), row.into()]).spacing(SHAPE.head_gap - RING)
        })
        .menu()
        // At the sides and the foot the tiles' rings are in the margin; over the head there are none.
        .padding(Padding { top: PEEK_PAD, ..Padding::new(PEEK_PAD - RING) })
        .width(width)
        .view()
    }

    /// The card's head. Where it does not fit the name gives way, and "+ New"
    /// stays whole; one window is seen to be one, and is not counted (F94).
    pub(super) fn head<'a>(&'a self, app: &'a App, p: &Look) -> Element<'a, Msg> {
        let mut said = Line::new(HEAD_GAP)
            .push(self.icon(app, MENU_ICON, 1.0, p, self.scale))
            .word(one_line(&app.name, Style::Headline, false, p.fg));
        if app.windows.len() > 1 {
            said = said.push(label(format!("{} windows", app.windows.len()), label::Kind::Neutral, *p).view());
        }
        let row = widget::row::with_children(vec![
            container(said).width(Length::Fill).into(),
            button("+ New", *p).size(button::Size::Small).on_press(Msg::New(app.key.clone())).view(),
        ])
        .spacing(HEAD_GAP)
        .align_y(Alignment::Center);
        container(row).padding([0.0, 2.0 + RING]).height(PEEK_HEAD).align_y(Alignment::Center).into()
    }

    /// A window: its picture, its title, where it is and what a press does.
    fn tile<'a>(&'a self, app: &'a App, w: &'a hypr::Client, thumb: Size, hovered: bool, p: &Look, hypr: &hypr::State) -> Element<'a, Msg> {
        let minimized = core::minimized(w);
        let focused = !minimized && core::focused(w);
        let tile = card(*p, |p| {
            let title = Some(w.title.trim()).filter(|t| !t.is_empty()).unwrap_or(app.name.as_str());
            let place = window_location(w, hypr);
            let (hint, ink) = match (minimized, focused) {
                (true, _) => ("Restore", p.fg_subtle),
                (_, true) => ("Focused", p.accent_text()),
                _ => ("Switch", p.fg_subtle),
            };
            let place = (!place.is_empty()).then(|| label(place, label::Kind::Neutral, p).view());
            let meta = widget::row::with_capacity(3)
                .push_maybe(place)
                .push(widget::Space::new().width(Length::Fill))
                .push(one_line(hint, Style::Subheadline, false, ink))
                .align_y(Alignment::Center);
            let foot = widget::column::with_children(vec![
                one_line(title, Style::Callout, true, p.fg).width(Length::Fill).into(),
                meta.into(),
            ])
            .spacing(2.0);
            let foot = container(foot).padding([0.0, FOOT_PAD]).width(thumb.width).height(TILE_FOOT).align_y(Alignment::End);
            widget::column::with_children(vec![
                self.picture(app, w, thumb, hovered, &p),
                mouse_area(foot).on_press(raise(w)).into(),
            ])
        })
        .padding(TILE_PAD)
        .view();
        let ring = if focused { p.accent } else { Color::TRANSPARENT };
        let radius = tokens::now().sheet.card_radius + RING;
        container(tile)
            .padding(RING)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                border: Border { radius: radius.into(), width: RING, color: ring },
                ..Default::default()
            })))
            .into()
    }

    /// The window's picture, its state over it and, under the pointer, what can
    /// be done to it.
    fn picture<'a>(&'a self, app: &'a App, w: &'a hypr::Client, size: Size, hovered: bool, p: &Look) -> Element<'a, Msg> {
        let minimized = core::minimized(w);
        let shot: Element<'a, Msg> = match self.thumbs.get(&w.address).and_then(|(_, h)| h.as_ref()) {
            Some(h) => image(h.clone())
                .width(size.width)
                .height(size.height)
                .content_fit(ContentFit::Cover)
                .border_radius([THUMB_RADIUS; 4])
                .into(),
            None => container(self.icon(app, (size.height * 0.34).clamp(40.0, PEEK_ICON_MAX), 1.0, p, self.scale))
                .center_x(size.width)
                .center_y(size.height)
                .into(),
        };
        let (under, line) = (p.control.fill_2, p.control.line);
        let framed = |fill: Option<Color>, line: Color| {
            cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: fill.map(Into::into),
                border: Border { radius: THUMB_RADIUS.into(), width: 1.0, color: line },
                ..Default::default()
            }))
        };
        let shot = container(shot).width(size.width).height(size.height).class(framed(Some(under), Color::TRANSPARENT));
        // The line is over the picture, whose own edge may be of any colour. The press is
        // taken under the buttons, which come after.
        let line = container(widget::Space::new().width(size.width).height(size.height)).class(framed(None, line));
        let mut layers: Vec<Element<'a, Msg>> = vec![mouse_area(shot).on_press(raise(w)).into(), line.into()];

        let state = match (minimized, core::focused(w)) {
            (true, _) => Some(("Minimized", label::Kind::OnPicture)),
            (_, true) => Some(("Active", label::Kind::Solid)),
            _ => None,
        };
        if let Some((text, kind)) = state {
            layers.push(pin(label(text, kind, *p).view()).x(TILE_PAD).y(TILE_PAD).into());
        }
        if hovered {
            let toggle = Msg::ToggleWinMin(w.address.clone(), w.workspace.name.clone(), w.workspace.id);
            let actions = widget::row::with_children(vec![
                action(if minimized { "↗" } else { "−" }, toggle, [p.picture.plate, p.picture.plate], p.picture.ink, p),
                action("×", Msg::CloseWin(w.address.clone()), [p.window.close_hover, p.window.close_pressed], p.window.on_close, p),
            ])
            .spacing(5.0);
            let x = size.width - 2.0 * ACTION - 5.0 - TILE_PAD;
            layers.push(pin(actions).x(x.max(TILE_PAD)).y(TILE_PAD).into());
        }
        stack(layers).width(size.width).height(size.height).into()
    }
}

/// A round button over a picture, the same whatever the theme; its plate under
/// the pointer and pressed, and its sign then.
fn action<'a>(sign: &'static str, message: Msg, [hover, pressed]: [Color; 2], lit: Color, p: &Look) -> Element<'a, Msg> {
    let c = p.picture;
    let style = move |plate: Color, ink: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(plate.into());
        s.text_color = Some(ink);
        s.border_radius = (ACTION / 2.0).into();
        s
    };
    widget::button::custom(container(ui_text::text(sign, Style::Callout)).center_x(ACTION).center_y(ACTION))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(c.button, c.ink)),
            disabled: Box::new(move |_| style(c.button, c.ink)),
            hovered: Box::new(move |_, _| style(hover, lit)),
            pressed: Box::new(move |_, _| style(pressed, lit)),
        })
        .on_press(message)
        .into()
}
