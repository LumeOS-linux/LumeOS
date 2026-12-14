// SPDX-License-Identifier: GPL-3.0-or-later
//! Cursor guide chip by the pointer (`SelectorWindow.qml` `id: guide` + `collapseTimer`).

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::border::Radius;
use cosmic::iced::core::text::Wrapping;
use cosmic::iced::widget::row;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Point, Rectangle, Size, mouse};
use cosmic::widget::{container, text};
use lume_shell_core::shot::Action;

use super::{Msg, kit};
use crate::Look;

/// Delay before the cursor guide collapses to its glyph (`SelectorWindow.qml:575`).
pub(super) const COLLAPSE_MS: u64 = 1200;
/// Height and collapsed width of the guide pill (`SelectorWindow.qml:587-588`).
const GUIDE_H: f32 = 30.0;
/// Offset from the pointer (`SelectorWindow.qml:585-586`).
const GUIDE_OFFSET: f32 = 16.0;
/// Margin from the right/bottom screen edge before flipping (`SelectorWindow.qml:585-586`).
const GUIDE_EDGE: f32 = 8.0;
/// Framework7 icon optical scale (`main.rs` `F7_SCALE`).
const F7_SCALE: f32 = 0.9;

/// Exact text shown by the cursor guide for each action (`SelectorWindow.qml:615`).
pub(super) fn label(action: Action) -> &'static str {
    match action {
        Action::Copy => "Copy · Shift adjusts",
        Action::Annotate => "Annotate",
        Action::Ocr => "Copy text",
    }
}

/// Top-left position of the guide relative to the pointer (`SelectorWindow.qml:585-586`).
pub(super) fn guide_pos(pointer: Point, width: f32, sw: f32, sh: f32) -> Point {
    let x = if pointer.x + GUIDE_OFFSET + width > sw - GUIDE_EDGE {
        pointer.x - GUIDE_OFFSET - width
    } else {
        pointer.x + GUIDE_OFFSET
    };
    let y = if pointer.y + GUIDE_OFFSET + GUIDE_H > sh - GUIDE_EDGE {
        pointer.y - GUIDE_OFFSET - GUIDE_H
    } else {
        pointer.y + GUIDE_OFFSET
    };
    Point::new(x.round(), y.round())
}

/// Builds the full-screen positioned cursor guide (`SelectorWindow.qml:568-624`).
///
/// `width_t` (`0.0` collapsed .. `1.0` expanded, decel-eased) drives width;
/// `text_opacity` (`0.0..=1.0`, linear) drives label fade.
pub(super) fn view<'a>(action: Action, pointer: Point, width_t: f32, text_opacity: f32, look: &Look) -> Element<'a, Msg> {
    let (icon_name, f7) = match action {
        // `fill: 1` (SelectorWindow.qml `gRow`): always the filled glyph.
        Action::Copy => ("content_copy_filled", false),
        Action::Annotate => ("pencil_filled", false),
        Action::Ocr => ("document_scanner_filled", false),
    };
    let icon_sz = if f7 { (16.0 * F7_SCALE).round() } else { 16.0 };
    let icon_el: Element<'a, Msg> = container(kit::icon(icon_name, icon_sz, look.fg_on_accent))
        .width(16)
        .height(16)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into();

    let text_color = Color { a: look.fg_on_accent.a * text_opacity.clamp(0.0, 1.0), ..look.fg_on_accent };
    let label_el = text(label(action))
        .size(lume_ui::text::px(13.0))
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(text_color));

    let content: Element<'a, Msg> = row![icon_el, label_el].spacing(6).align_y(Alignment::Center).into();

    Element::new(CursorGuide {
        content,
        pointer,
        width_t: width_t.clamp(0.0, 1.0),
        accent: look.accent,
    })
}

struct CursorGuide<'a> {
    content: Element<'a, Msg>,
    pointer: Point,
    width_t: f32,
    accent: Color,
}

#[derive(Default)]
struct GuideState {
    pill: Rectangle,
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for CursorGuide<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<GuideState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(GuideState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let full = limits.max();
        let row_limits = layout::Limits::new(Size::ZERO, Size::new(full.width, GUIDE_H));
        let row_node = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &row_limits);
        let row_size = row_node.size();

        // `width: collapsed ? 30 : gRow.implicitWidth + 22` (`SelectorWindow.qml:588`).
        let expanded_w = row_size.width + 22.0;
        let width = (GUIDE_H + (expanded_w - GUIDE_H) * self.width_t).round();
        let pos = guide_pos(self.pointer, width, full.width, full.height);

        // `Row { x: 7; anchors.verticalCenter: parent.verticalCenter }` (`SelectorWindow.qml:602-603`).
        let row_node = row_node.move_to(Point::new(pos.x + 7.0, pos.y + (GUIDE_H - row_size.height) / 2.0));
        tree.state.downcast_mut::<GuideState>().pill = Rectangle::new(pos, Size::new(width, GUIDE_H));

        layout::Node::with_children(full, vec![row_node])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child_layout) = layout.children().next() {
            self.content.as_widget_mut().operate(&mut tree.children[0], child_layout, renderer, operation);
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        mouse::Interaction::None
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let origin = layout.bounds().position();
        let pill = tree.state.downcast_ref::<GuideState>().pill;
        let pill = Rectangle { x: origin.x + pill.x, y: origin.y + pill.y, width: pill.width, height: pill.height };

        // Teardrop radii: topLeft 6, others 15 (`SelectorWindow.qml:589-592`).
        renderer.fill_quad(
            renderer::Quad {
                bounds: pill,
                border: Border {
                    radius: Radius { top_left: 6.0, top_right: 15.0, bottom_right: 15.0, bottom_left: 15.0 },
                    width: 0.0,
                    color: Color::TRANSPARENT,
                },
                ..renderer::Quad::default()
            },
            Background::Color(self.accent),
        );

        if let Some(child_layout) = layout.children().next() {
            renderer.with_layer(pill, |renderer| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    &pill,
                );
            });
        }
    }
}
