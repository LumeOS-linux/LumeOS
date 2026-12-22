// SPDX-License-Identifier: GPL-3.0-only

//! The keyboard as a widget: a [`Board`] drawn and given its events, every
//! finger's own. It is as large as its card; a popover of accents comes out
//! of the top of it, so there has to be room there ([`crate::layout::POPOVER_OUT`]).
//!
//! It asks for a frame when something changed, at the board's deadline while
//! a key is held, and one after the other while something moves. At rest it
//! asks for none.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::Instant;

use cosmic::iced::advanced::layout::{self, Layout as Node};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::svg::{self, Renderer as _};
use cosmic::iced::advanced::text::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse};
use cosmic::iced::alignment::Vertical;
use cosmic::iced::font::Weight;
use cosmic::iced::{Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Size, touch, window};

use crate::board::{Board, Output, Pointer, Target};
use crate::layout::{self as keys, Does, Icon, Key, Kind, Layout};
use crate::look::{Look, Tones};

/// The keyboard's card, logical pixels.
pub fn size(size: crate::board::Size) -> Size {
    let l = keys::layout(size, keys::Page::Letters);
    Size::new(l.width, l.height)
}

/// `board` drawn as `look`; what happens on it goes to `on`.
pub fn keyboard<'a, Message: 'a>(
    board: &'a RefCell<Board>,
    look: Look,
    on: impl Fn(Output) -> Message + 'a,
) -> cosmic::Element<'a, Message> {
    Element::new(Keyboard { board, look, on: Box::new(on) })
}

struct Keyboard<'a, Message> {
    board: &'a RefCell<Board>,
    look: Look,
    on: Box<dyn Fn(Output) -> Message + 'a>,
}

impl<Message> Widget<Message, cosmic::Theme, cosmic::Renderer> for Keyboard<'_, Message> {
    fn size(&self) -> Size<Length> {
        let l = self.board.borrow().layout();
        Size::new(Length::Fixed(l.width), Length::Fixed(l.height))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, _limits: &layout::Limits) -> layout::Node {
        // Its own size, whatever there is: a surface cut by the edge of the
        // screen cuts the shadow, never the keys.
        let l = self.board.borrow().layout();
        layout::Node::new(Size::new(l.width, l.height))
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        event: &Event,
        node: Node<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let origin = node.position();
        let on_card = |p: Point| Point::new(p.x - origin.x, p.y - origin.y);
        let mut board = self.board.borrow_mut();
        let mut out = Vec::new();
        let now = Instant::now();
        let mut changed = false;
        let mut taken = false;
        match event {
            Event::Touch(touch) => match *touch {
                touch::Event::FingerPressed { id, position } => {
                    taken = board.down(Pointer::Finger(id.0), on_card(position), now, &mut out);
                    changed = taken;
                }
                touch::Event::FingerMoved { id, position } => {
                    changed = board.moved(Pointer::Finger(id.0), on_card(position), now);
                }
                touch::Event::FingerLifted { id, .. } => {
                    board.up(Pointer::Finger(id.0), now, &mut out);
                    changed = true;
                }
                touch::Event::FingerLost { id, .. } => {
                    board.cancel(Pointer::Finger(id.0), &mut out);
                    changed = true;
                }
            },
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(at) = cursor.position() {
                    taken = board.down(Pointer::Mouse, on_card(at), now, &mut out);
                    changed = taken;
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                changed = board.moved(Pointer::Mouse, on_card(*position), now);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                board.up(Pointer::Mouse, now, &mut out);
                changed = true;
            }
            // Held, the pointer never leaves; it does when the compositor
            // takes it over.
            Event::Mouse(mouse::Event::CursorLeft) => {
                board.cancel(Pointer::Mouse, &mut out);
                changed = !out.is_empty();
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let by = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * 43.0,
                    mouse::ScrollDelta::Pixels { y, .. } => *y,
                };
                if let Some(at) = cursor.position() {
                    taken = board.wheel(on_card(at), by);
                    changed = taken;
                }
            }
            Event::Window(window::Event::RedrawRequested(at)) => board.tick(*at, &mut out),
            _ => return,
        }
        if taken {
            shell.capture_event();
        }
        if changed || board.moving() {
            shell.request_redraw();
        } else if let Some(at) = board.deadline() {
            shell.request_redraw_at(at);
        }
        drop(board);
        for o in out {
            shell.publish((self.on)(o));
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        node: Node<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let board = self.board.borrow();
        let l = board.layout();
        match cursor.position_in(node.bounds()) {
            Some(at) if l.handle.contains(at) && !l.hide.contains(at) && !l.resize.contains(at) => {
                mouse::Interaction::Grab
            }
            _ => mouse::Interaction::None,
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        style: &renderer::Style,
        node: Node<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let board = self.board.borrow();
        let bounds = node.bounds();
        let scale = style.scale_factor as f32;
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let mut pen = Pen {
            renderer,
            look: &self.look,
            layout: board.layout(),
            // The card starts on a whole pixel, and so does all of it.
            x: (bounds.x * scale).round_ties_even(),
            y: (bounds.y * scale).round_ties_even(),
            scale,
            viewport: *viewport,
        };
        pen.board(&board, Instant::now());
    }
}

/// Draws in the physical pixels of the card.
struct Pen<'a> {
    renderer: &'a mut cosmic::Renderer,
    look: &'a Look,
    layout: &'static Layout,
    x: f32,
    y: f32,
    scale: f32,
    viewport: Rectangle,
}

impl Pen<'_> {
    /// `v` logical pixels in whole physical ones.
    fn p(&self, v: f32) -> f32 {
        (v * self.scale).round_ties_even()
    }

    fn rect(&self, r: Rectangle) -> Rectangle {
        let (x, y) = (self.p(r.x), self.p(r.y));
        Rectangle { x, y, width: self.p(r.width), height: self.p(r.height) }
    }

    /// Physical pixels of the card, as the renderer has them.
    fn to_window(&self, r: Rectangle) -> Rectangle {
        let s = self.scale;
        Rectangle { x: (self.x + r.x) / s, y: (self.y + r.y) / s, width: r.width / s, height: r.height / s }
    }

    fn plate(&mut self, at: Rectangle, radius: f32, tones: &Tones, opacity: f32) {
        let bounds = self.to_window(at);
        for (plate, o) in tones.at(self.look.tone) {
            lume_ui::smooth::draw(self.renderer, bounds, radius, plate, self.scale, o * opacity);
        }
    }

    /// `s` in the middle of (`x`, `y`), `size` logical pixels tall.
    fn text(&mut self, s: &str, (x, y): (f32, f32), size: f32, color: Color, (font, align): (Font, text::Alignment), clip: Rectangle) {
        let size = self.p(size) / self.scale;
        let line = (size * 1.4 * self.scale).round() / self.scale;
        let at = Point::new((self.x + x) / self.scale, (self.y + y) / self.scale);
        self.renderer.fill_text(
            text::Text {
                content: s.to_string(),
                bounds: Size::new(self.layout.width, line),
                size: Pixels(size),
                line_height: text::LineHeight::Absolute(Pixels(line)),
                font,
                align_x: align,
                align_y: Vertical::Center,
                shaping: text::Shaping::Advanced,
                wrapping: text::Wrapping::None,
                ellipsize: text::Ellipsize::None,
            },
            at,
            color,
            clip,
        );
    }

    fn label(&mut self, s: &str, at: (f32, f32), size: f32, color: Color) {
        self.text(s, at, size, color, (self.look.font, text::Alignment::Center), self.viewport);
    }

    /// `icon` in the middle of `at`.
    fn icon(&mut self, icon: &svg::Handle, at: Rectangle, size: f32, color: Color) {
        let side = self.p(size);
        let bounds = self.to_window(Rectangle {
            x: (at.x + (at.width - side) / 2.0).round(),
            y: (at.y + (at.height - side) / 2.0).round(),
            width: side,
            height: side,
        });
        // The colour paints it whole: how clear it is goes apart.
        let picture = svg::Svg::new(icon.clone()).color(Color { a: 1.0, ..color }).opacity(color.a);
        self.renderer.draw_svg(picture, bounds, bounds);
    }

    /// In a layer over the ones before it, cut at `clip`.
    fn layer(&mut self, clip: Rectangle, f: impl FnOnce(&mut Pen<'_>)) {
        let (look, layout, x, y, scale, viewport) = (self.look, self.layout, self.x, self.y, self.scale, self.viewport);
        self.renderer.with_layer(clip, |renderer| f(&mut Pen { renderer, look, layout, x, y, scale, viewport }));
    }

    fn board(&mut self, board: &Board, now: Instant) {
        let l = self.layout;
        let look = self.look;
        let card = self.rect(Rectangle { x: 0.0, y: 0.0, width: l.width, height: l.height });
        self.plate(card, l.radius, &look.card, 1.0);
        let handle = Rectangle { x: ((card.width - self.p(40.0)) / 2.0).round(), y: self.p(16.0), width: self.p(40.0), height: self.p(5.0) };
        self.plate(handle, 2.5, &look.handle, 1.0);
        for (at, on) in [(l.hide, Target::Hide), (l.resize, Target::Resize)] {
            let at = self.button(at);
            self.plate(at, 14.0, &look.function, 1.0);
            self.plate(at, 14.0, &look.function_down, board.pressed(on, now));
        }
        for (i, key) in l.keys.iter().enumerate() {
            let at = l.on_grid(key.at, self.scale);
            let (up, down) = match key.kind {
                _ if board.is_on(key) => (&look.on, &look.on_down),
                Kind::Letter => (&look.letter, &look.letter_down),
                Kind::Function => (&look.function, &look.function_down),
                Kind::Action => (&look.lit, &look.lit_down),
            };
            let pressed = board.pressed(Target::Key(i), now);
            if pressed < 1.0 {
                self.plate(at, l.key_radius, up, 1.0);
            }
            self.plate(at, l.key_radius, down, pressed);
        }
        self.tab_plate(board);
        // The labels, over every plate: images are drawn in the order they
        // come, but not among the drawings of a file.
        self.layer(self.viewport, |pen| pen.labels(board));
        self.emoji(board, now);
        self.popover(board);
    }

    /// A round button: as wide as tall, against its own side.
    fn button(&self, at: Rectangle) -> Rectangle {
        let side = self.p(at.width);
        let x = if at.x < self.layout.width / 2.0 {
            self.p(at.x)
        } else {
            self.p(self.layout.width) - self.p(self.layout.width - at.x - at.width) - side
        };
        Rectangle { x, y: self.p(at.y), width: side, height: side }
    }

    fn labels(&mut self, board: &Board) {
        let l = self.layout;
        let look = self.look;
        let grow = match board.size() {
            crate::board::Size::Compact => Icon::Grow,
            crate::board::Size::Expanded => Icon::Shrink,
        };
        for (at, icon) in [(l.hide, Icon::Hide), (l.resize, grow)] {
            self.icon(drawing(icon, false), self.button(at), 15.0, look.ink);
        }
        for key in &l.keys {
            let at = l.on_grid(key.at, self.scale);
            let on = board.is_on(key);
            let ink = match key.kind {
                _ if on => look.ink_on,
                Kind::Action => look.ink_lit,
                _ => look.ink,
            };
            self.key(board, key, at, ink, on);
        }
    }

    fn key(&mut self, board: &Board, key: &Key, at: Rectangle, ink: Color, on: bool) {
        let expanded = board.size() == crate::board::Size::Expanded;
        let subtle = if on { Color { a: 0.56, ..self.look.ink_on } } else { self.look.subtle };
        let middle = (at.x + at.width / 2.0, at.y + at.height / 2.0);
        if let Some(icon) = key.icon {
            // On the compact, Caps Lock is on the same key as Shift.
            let icon = if icon == Icon::Shift && !expanded && board.caps() { Icon::Caps } else { icon };
            let size = if icon == Icon::Enter { 19.0 } else { 20.0 };
            self.icon(drawing(icon, on && icon != Icon::Tab), at, size, ink);
            return;
        }
        let label = board.label_of(key);
        match key.shifted {
            _ if key.does == Does::Space => self.label(&label, middle, 12.0, self.look.subtle),
            _ if key.kind == Kind::Function => self.label(&label, middle, if expanded { 12.0 } else { 15.0 }, ink),
            Some(shifted) => {
                // Two lines, in the middle of the key together.
                let (above, below, lines) = if key.dead { (17.0, 24.0, [20.0, 16.0]) } else { (12.0, 17.0, [15.0, 19.0]) };
                let [first, second] = lines.map(|v| self.p(v));
                let top = middle.1 - (first + second) / 2.0;
                let nudge = if key.dead { self.p(2.0) / 2.0 } else { 0.0 };
                self.label(shifted, (middle.0, top + first / 2.0 + nudge), above, subtle);
                self.label(key.label, (middle.0, top + first + second / 2.0), below, ink);
            }
            None => self.label(&label, middle, if expanded { 19.0 } else { 21.0 }, ink),
        }
    }

    /// The disc of the category that is open.
    fn tab_plate(&mut self, board: &Board) {
        let Some(g) = self.layout.grid else { return };
        let at = g.tab_at(board.tab());
        let middle = Point::new(at.center_x() * self.scale, at.center_y() * self.scale);
        let side = self.p(26.0);
        let disc = Rectangle { x: (middle.x - side / 2.0).round(), y: (middle.y - side / 2.0).round(), width: side, height: side };
        let look = self.look;
        self.plate(disc, 13.0, &look.veil, 1.0);
    }

    fn emoji(&mut self, board: &Board, now: Instant) {
        let Some(g) = self.layout.grid else { return };
        let look = self.look;
        let bold = Font { weight: Weight::Semibold, ..look.font };
        let tab = board.tab();
        let title = if tab == 0 { keys::FREQUENT } else { keys::CATEGORIES[tab - 1] };
        let count = board.emoji_count();
        self.layer(self.viewport, |pen| {
            let at = (pen.p(g.title.x), pen.p(g.title.y) + pen.p(11.0) * 0.6);
            pen.text(title, at, 11.0, look.subtle, (bold, text::Alignment::Left), pen.viewport);
            for i in 0..keys::TABS {
                let at = g.tab_at(i);
                let at = Rectangle { x: at.x * pen.scale, y: at.y * pen.scale, width: at.width * pen.scale, height: at.height * pen.scale };
                pen.icon(tab_drawing(i), at, 16.0, if i == tab { look.accent } else { look.subtle });
            }
            if count == 0 {
                let at = pen.rect(g.at);
                pen.label(keys::NO_RECENTS, (at.center_x(), at.center_y()), 13.0, look.subtle);
            }
        });
        let scroll = board.scroll();
        let first = (scroll / g.row) as usize * g.columns;
        let rows = (g.at.height / g.row).ceil() as usize + 1;
        // A little of the next row shows only while it is on its way.
        let clip = self.to_window(self.rect(g.at));
        let font = lume_emoji::font::cached();
        self.layer(clip, |pen| {
            for i in first..(first + rows * g.columns).min(count) {
                let Some(emoji) = board.emoji_at(i) else { break };
                let cell = pen.rect(g.cell_at(i, scroll));
                let down = board.pressed(Target::Grid(Some(i)), now);
                if down > 0.0 {
                    let side = pen.p(38.0);
                    let veil = Rectangle {
                        x: (cell.center_x() - side / 2.0).round(),
                        y: (cell.center_y() - side / 2.0).round(),
                        width: side,
                        height: side,
                    };
                    pen.plate(veil, 10.0, &look.veil, down);
                }
                let middle = (cell.center_x(), cell.center_y());
                match font {
                    Some(family) => pen.text(emoji, middle, 25.0, Color::WHITE, (Font::with_name(family), text::Alignment::Center), clip),
                    // Not known yet: never the search through every font.
                    None => pen.icon(tab_drawing(1), cell, 18.0, look.subtle),
                }
            }
        });
    }

    fn popover(&mut self, board: &Board) {
        let Some(p) = board.popover() else { return };
        let look = self.look;
        let x = self.p(p.at.x);
        let key = self.layout.on_grid(self.layout.keys[p.key].at, self.scale);
        let height = self.p(p.at.height);
        let cell = self.p(keys::ACCENT);
        let width = p.accents.len() as f32 * cell + self.p(2.0 * keys::POPOVER_PAD);
        let at = Rectangle { x, y: key.y - height - self.p(keys::POPOVER_GAP), width, height };
        // Out of the card its shadow is lighter: lume-comp takes anything
        // darker for a card and puts glass under it.
        let card = self.rect(Rectangle { x: 0.0, y: 0.0, width: self.layout.width, height: self.layout.height });
        let out = Rectangle { x: -400.0, y: -400.0, width: card.width + 800.0, height: 400.0 };
        if at.y < self.p(60.0) {
            self.layer(self.to_window(out), |pen| pen.plate(at, 17.0, &look.popover_out, 1.0));
        }
        let inside = Rectangle { x: out.x, width: out.width, ..card };
        self.layer(self.to_window(inside), |pen| pen.plate(at, 17.0, &look.popover, 1.0));
        self.layer(self.viewport, |pen| {
            let pad = pen.p(keys::POPOVER_PAD);
            for (i, accent) in p.accents.iter().enumerate() {
                let at = Rectangle { x: at.x + pad + i as f32 * cell, y: at.y + pad, width: cell, height: pen.p(46.0) };
                let picked = p.picked == Some(i);
                if picked {
                    pen.plate(at, 12.0, &look.lit, 1.0);
                }
                let label = if board.upper() { crate::compose::upper(accent) } else { accent.to_string() };
                let ink = if picked { look.ink_lit } else { look.ink };
                pen.label(&label, (at.center_x(), at.center_y()), 22.0, ink);
            }
        });
    }
}

/// The drawing of a key, `full` when the key is on.
fn drawing(icon: Icon, full: bool) -> &'static svg::Handle {
    static ALL: OnceLock<Vec<[svg::Handle; 2]>> = OnceLock::new();
    const PATHS: [(Icon, &str); 13] = [
        (Icon::Backspace, r#"<path d="M8.5 5h11a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2h-11L2.5 12z"/><path d="m11.5 9.3 5.4 5.4m0-5.4-5.4 5.4"/>"#),
        (Icon::Shift, r#"<path FILL d="M12 3.5 3.8 12.3h4.4v7h7.6v-7h4.4z"/>"#),
        (Icon::Caps, r#"<path FILL d="M12 3 4 11.4h4.3v4.4h7.4v-4.4H20z"/><path d="M8.3 19.6h7.4"/>"#),
        (Icon::Enter, r#"<path d="M20 5.5v5.7a3 3 0 0 1-3 3H4.5m4.6-4.7-4.6 4.7 4.6 4.7"/>"#),
        (Icon::Tab, r#"<path d="M3.5 12H17m-5-5.2 5.2 5.2L12 17.2M20.8 6v12"/>"#),
        (
            Icon::Emoji,
            r#"<circle cx="12" cy="12" r="9"/><path d="M8.2 14.2a4.6 4.6 0 0 0 7.6 0"/><path d="M9 9.3v.5m6-.5v.5" stroke-width="2.4"/>"#,
        ),
        (
            Icon::Hide,
            r#"<rect x="2.5" y="3.5" width="19" height="11.5" rx="2.6"/><path d="M6.3 7.2h.01m3.8 0h.01m3.8 0h.01m3.8 0h.01M8 11.3h8m-7 7 3 2.6 3-2.6"/>"#,
        ),
        (Icon::Grow, r#"<path d="M14 4h6v6m0-6-6.6 6.6M10 20H4v-6m0 6 6.6-6.6"/>"#),
        (Icon::Shrink, r#"<path d="M20 10h-6V4m0 6 6.4-6.4M4 14h6v6m0-6-6.4 6.4"/>"#),
        (Icon::Left, r#"<path d="m14.5 6-6 6 6 6"/>"#),
        (Icon::Right, r#"<path d="m9.5 6 6 6-6 6"/>"#),
        (Icon::Up, r#"<path d="m6 14.5 6-6 6 6"/>"#),
        (Icon::Down, r#"<path d="m6 9.5 6 6 6-6"/>"#),
    ];
    let all = ALL.get_or_init(|| {
        let of = |path: &str, fill: &str| {
            let path = path.replace("FILL", fill);
            svg::Handle::from_memory(
                format!(
                    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">{path}</svg>"##
                )
                .into_bytes(),
            )
        };
        PATHS.iter().map(|(_, path)| [of(path, ""), of(path, r##"fill="#000""##)]).collect()
    });
    let i = PATHS.iter().position(|(i, _)| *i == icon).unwrap_or(0);
    &all[i][usize::from(full)]
}

/// The symbol of a tab of the emoji: the bar's picker's.
fn tab_drawing(i: usize) -> &'static svg::Handle {
    static ALL: OnceLock<[svg::Handle; keys::TABS]> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        [
            &include_bytes!("../assets/clock.svg")[..],
            include_bytes!("../assets/mood.svg"),
            include_bytes!("../assets/waving_hand.svg"),
            include_bytes!("../assets/pets.svg"),
            include_bytes!("../assets/restaurant.svg"),
            include_bytes!("../assets/directions_car.svg"),
            include_bytes!("../assets/sports_esports.svg"),
            include_bytes!("../assets/lightbulb.svg"),
            include_bytes!("../assets/tag.svg"),
            include_bytes!("../assets/flag.svg"),
        ]
        .map(svg::Handle::from_memory)
    });
    &all[i]
}

#[cfg(test)]
mod tests;
