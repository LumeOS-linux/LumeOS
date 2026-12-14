// SPDX-License-Identifier: GPL-3.0-or-later
//! 15 × 15 capture-pixel nearest-neighbour magnifier loupe + coordinates pill
//! (`SelectorWindow.qml` `id: loupe` + `id: coords`).

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::core::text::Wrapping;
use cosmic::iced::widget::{column, pin};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Point, Rectangle, Size, mouse};
use cosmic::widget::{container, text};

use super::Msg;
use super::toolbar::overlay;
use crate::Look;

/// Capture pixels sampled per axis (`SelectorWindow.qml:629`).
pub(super) const LOUPE_N: i32 = 15;
/// Half-span around the centre pixel (`(15 - 1) / 2`).
const HALF_N: i32 = 7;
/// Logical size of each zoomed capture pixel (`SelectorWindow.qml:630`).
pub(super) const LOUPE_CELL: f32 = 8.0;
/// Square pixel viewport side length (`15 * 8 = 120`, `SelectorWindow.qml:635`).
pub(super) const LOUPE_BOX: f32 = LOUPE_N as f32 * LOUPE_CELL;
/// Vertical gap between pixel viewport and coords pill (`SelectorWindow.qml:636,672`).
const COORDS_GAP: f32 = 6.0;
/// Coords pill height (`SelectorWindow.qml:673`).
const COORDS_H: f32 = 22.0;
/// Total loupe item height (`SelectorWindow.qml:636`).
pub(super) const LOUPE_TOTAL_H: f32 = LOUPE_BOX + COORDS_GAP + COORDS_H;
/// Pointer offset (`SelectorWindow.qml:637-638`).
const LOUPE_OFFSET: f32 = 24.0;
/// Margin from right/bottom edges before flipping (`SelectorWindow.qml:637-638`).
const LOUPE_EDGE: f32 = 8.0;

/// Magnifier display policy (`Config.qml:82` `magnifier`: `"drag"` | `"always"` | `"off"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code)]
pub(super) enum Magnifier {
    #[default]
    Drag,
    Always,
    Off,
}

/// Capture pixel coordinates under the pointer (`SelectorWindow.qml:631-632`).
pub(super) fn capture_center(pointer: Point, k: f32, frame_w: u32, frame_h: u32) -> (i32, i32) {
    let max_x = (frame_w as i32 - 1).max(0);
    let max_y = (frame_h as i32 - 1).max(0);
    let cx = ((pointer.x * k).floor() as i32).clamp(0, max_x);
    let cy = ((pointer.y * k).floor() as i32).clamp(0, max_y);
    (cx, cy)
}

/// Top-left position of the loupe relative to the pointer (`SelectorWindow.qml:637-638`).
pub(super) fn loupe_pos(pointer: Point, sw: f32, sh: f32) -> Point {
    let px = pointer.x.clamp(0.0, sw);
    let py = pointer.y.clamp(0.0, sh);
    let x = if px + LOUPE_OFFSET + LOUPE_BOX > sw - LOUPE_EDGE {
        px - LOUPE_OFFSET - LOUPE_BOX
    } else {
        px + LOUPE_OFFSET
    };
    let y = if py + LOUPE_OFFSET + LOUPE_TOTAL_H > sh - LOUPE_EDGE {
        py - LOUPE_OFFSET - LOUPE_TOTAL_H
    } else {
        py + LOUPE_OFFSET
    };
    Point::new(x.round(), y.round())
}

/// Builds the positioned loupe + coords pill layer (`SelectorWindow.qml:627-689`).
#[allow(clippy::too_many_arguments)]
pub(super) fn view<'a>(
    pixels: &'a [u8],
    frame_w: u32,
    frame_h: u32,
    k: f32,
    pointer: Point,
    sw: f32,
    sh: f32,
    look: &Look,
) -> Element<'a, Msg> {
    let (cx, cy) = capture_center(pointer, k, frame_w, frame_h);
    let pos = loupe_pos(pointer, sw, sh);

    let canvas: Element<'a, Msg> = Element::new(LoupeCanvas {
        pixels,
        frame_w,
        frame_h,
        cx,
        cy,
        accent: look.accent,
    });

    // `coords` pill (`SelectorWindow.qml:669-688`): 22 px capsule, surface @ 0.92,
    // 1 px `Theme.outline`, 11 px semibold text.
    let bg = Color { a: 0.92, ..look.card.bg };
    let border_color = overlay(look, 0.14);
    let coords: Element<'a, Msg> = container(
        text(format!("{cx}, {cy}"))
            .size(lume_ui::text::px(11.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg)),
    )
    .height(COORDS_H)
    .padding([0, 8])
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(Background::Color(bg)),
        border: Border { radius: (COORDS_H / 2.0).into(), width: 1.0, color: border_color },
        ..Default::default()
    })))
    .into();

    let body = column![canvas, coords].spacing(COORDS_GAP).align_x(Alignment::Center);
    pin(body).x(pos.x).y(pos.y).into()
}

/// Draws the 15 × 15 zoomed capture pixels directly from the frozen RGBA slice
/// (zero allocations, zero texture uploads, exact nearest-neighbour).
struct LoupeCanvas<'a> {
    pixels: &'a [u8],
    frame_w: u32,
    frame_h: u32,
    cx: i32,
    cy: i32,
    accent: Color,
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for LoupeCanvas<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(LOUPE_BOX), Length::Fixed(LOUPE_BOX))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, _limits: &layout::Limits) -> layout::Node {
        layout::Node::new(Size::new(LOUPE_BOX, LOUPE_BOX))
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
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let ox = bounds.x;
        let oy = bounds.y;

        // Black backing (`SelectorWindow.qml:642`), also visible where sample falls off-frame.
        renderer.fill_quad(
            renderer::Quad { bounds, ..renderer::Quad::default() },
            Background::Color(Color::BLACK),
        );

        let fw = self.frame_w as i32;
        let fh = self.frame_h as i32;
        let stride = self.frame_w as usize * 4;
        for row in 0..LOUPE_N {
            let sy = self.cy - HALF_N + row;
            if sy < 0 || sy >= fh {
                continue;
            }
            let row_off = sy as usize * stride;
            let py = oy + row as f32 * LOUPE_CELL;
            for col in 0..LOUPE_N {
                let sx = self.cx - HALF_N + col;
                if sx < 0 || sx >= fw {
                    continue;
                }
                let off = row_off + sx as usize * 4;
                if off + 3 > self.pixels.len() {
                    continue;
                }
                let r = self.pixels[off];
                let g = self.pixels[off + 1];
                let b = self.pixels[off + 2];
                if r == 0 && g == 0 && b == 0 {
                    continue;
                }
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: Rectangle {
                            x: ox + col as f32 * LOUPE_CELL,
                            y: py,
                            width: LOUPE_CELL,
                            height: LOUPE_CELL,
                        },
                        ..renderer::Quad::default()
                    },
                    Background::Color(Color::from_rgb8(r, g, b)),
                );
            }
        }

        // Centre pixel reticle (`SelectorWindow.qml:653-661`).
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle {
                    x: ox + HALF_N as f32 * LOUPE_CELL - 1.0,
                    y: oy + HALF_N as f32 * LOUPE_CELL - 1.0,
                    width: LOUPE_CELL + 2.0,
                    height: LOUPE_CELL + 2.0,
                },
                border: Border { radius: 0.0.into(), width: 1.0, color: Color::WHITE },
                ..renderer::Quad::default()
            },
            Background::Color(Color::TRANSPARENT),
        );

        // 2 px accent frame over the pixels (`SelectorWindow.qml:662-667`).
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border { radius: 0.0.into(), width: 2.0, color: self.accent },
                ..renderer::Quad::default()
            },
            Background::Color(Color::TRANSPARENT),
        );
    }
}
