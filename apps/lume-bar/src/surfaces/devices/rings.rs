//! Drawn graphics for the Devices island: the macOS Batteries ring strip
//! (`DevicesIsland.qml`), the 8-spoke spinner (`Spinner.qml`), and the circular
//! menu icon disc (`MenuIconDisc.qml`).

use std::f32::consts::{FRAC_PI_2, TAU};
use std::fmt::Write as _;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, overlay};
use cosmic::iced::widget::{stack, svg};
use cosmic::iced::{Alignment, Background, Border, Color, Event, Length, Padding, Rectangle, Size, Vector, mouse};
use cosmic::widget::{self, container, text};
use lume_ui::palette;
use lume_ui::shell::level::{Kind, level};
use lume_ui::text::Style;

use crate::Look;
use crate::surfaces::kit;

use super::{Msg, TabId, TabInfo, look};

/// A single ring + glyph + charging bolt + percentage label (`DevicesIsland.qml`).
pub fn ring_strip<'a>(
    look: &Look,
    tabs: &[TabInfo],
    current: Option<&TabId>,
    card_width: f32,
) -> Element<'a, Msg> {
    let n = tabs.len().max(1) as f32;
    let strip_w = card_width - 20.0;
    // QML: Math.min(64, (strip.width - 6 * (n - 1)) / Math.max(1, n))
    let tab_w = ((strip_w - 6.0 * (n - 1.0)) / n).min(64.0).max(32.0);
    let tab_h = 76.0; // tabsH (90) - 14
    let ring_size = (tab_w - 8.0).min(40.0).max(20.0);
    let green = look.success;

    let items: Vec<Element<'a, Msg>> = tabs
        .iter()
        .map(|tab| {
            let sel = current == Some(&tab.id);
            let plate_bg = if sel {
                palette::over(look.card.bg, look.fg, 0.08)
            } else {
                look.card.bg
            };
            let track_color = palette::over(plate_bg, look.fg, 0.14);
            let arc_color = if tab.charging {
                green
            } else if tab.level >= 0 && tab.level <= 20 {
                look.danger
            } else {
                green
            };

            let ring_canvas: Element<'a, Msg> =
                battery_ring_svg(tab.level, track_color, arc_color, ring_size);

            // QML: (icon === "airpods" ? 22 : 17) * ring.width / 40
            let base_glyph = if tab.icon == "airpods" { 22.0 } else { 17.0 };
            let glyph_sz = base_glyph * ring_size / 40.0;
            let glyph_color = if tab.live { look.fg } else { look.fg_subtle };
            let glyph_el = container(kit::icon(tab.icon, glyph_sz, glyph_color))
                .width(ring_size)
                .height(ring_size)
                .center_x(ring_size)
                .center_y(ring_size);

            // Slight outer box (+6 w, +4 h) so the charging bolt badge can sit
            // at the ring's shoulder (`rightMargin: -3, topMargin: -2`).
            let ring_box: Element<'a, Msg> = if tab.charging {
                let knockout = Color { a: 1.0, ..plate_bg };
                let badge = container(kit::icon("bolt_fill", 10.8, green))
                    .width(15)
                    .height(15)
                    .center_x(15)
                    .center_y(15)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(knockout.into()),
                        border: Border { radius: 7.5.into(), ..Default::default() },
                        ..Default::default()
                    })));
                let centered_ring = container(stack![ring_canvas, glyph_el])
                    .padding(Padding { top: 2.0, right: 3.0, bottom: 0.0, left: 3.0 });
                stack![
                    centered_ring,
                    container(badge)
                        .width(ring_size + 6.0)
                        .height(ring_size + 2.0)
                        .align_x(Alignment::End)
                        .align_y(Alignment::Start),
                ]
                .into()
            } else {
                container(stack![ring_canvas, glyph_el])
                    .padding(Padding { top: 2.0, right: 3.0, bottom: 0.0, left: 3.0 })
                    .into()
            };

            let pct_label = if tab.level >= 0 {
                format!("{}%", tab.level)
            } else if tab.live {
                "—".into()
            } else {
                "Offline".into()
            };
            let pct_text = text(pct_label)
                .size(lume_ui::text::px(11.0))
                .font(if sel { cosmic::font::semibold() } else { cosmic::font::default() })
                .wrapping(cosmic::iced::widget::text::Wrapping::None)
                .class(cosmic::style::Text::Color(if tab.live { look.fg } else { look.fg_subtle }));

            let col = widget::column::with_children(vec![
                ring_box,
                container(pct_text).padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 0.0 }).into(),
            ])
            .align_x(Alignment::Center);

            let plate_fill = if sel { Some(Background::Color(plate_bg)) } else { None };
            let hover_fill = Some(Background::Color(palette::over(look.card.bg, look.fg, if sel { 0.10 } else { 0.05 })));
            let id = tab.id.clone();

            widget::button::custom(
                container(col)
                    .padding(Padding { top: 4.0, right: 0.0, bottom: 0.0, left: 0.0 })
                    .width(tab_w)
                    .height(tab_h)
                    .align_x(Alignment::Center),
            )
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = plate_fill;
                    s.border_radius = 12.0.into();
                    s
                }),
                disabled: Box::new(move |_| {
                    let mut s = widget::button::Style::new();
                    s.background = plate_fill;
                    s.border_radius = 12.0.into();
                    s
                }),
                hovered: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = hover_fill;
                    s.border_radius = 12.0.into();
                    s
                }),
                pressed: Box::new(move |_, _| {
                    let mut s = widget::button::Style::new();
                    s.background = hover_fill;
                    s.border_radius = 12.0.into();
                    s
                }),
            })
            .on_press(Msg::Select(id))
            .into()
        })
        .collect();

    let strip_row = container(widget::row::with_children(items).spacing(6).align_y(Alignment::Center))
        .padding(Padding { top: 10.0, right: 10.0, bottom: 3.0, left: 10.0 })
        .width(Length::Fill)
        .align_x(Alignment::Center);

    widget::column::with_children(vec![strip_row.into(), kit::divider(look)]).into()
}

/// The new look's strip: each device's symbol, its percentage and a short
/// bar, the one shown on the plate of what is chosen.
pub fn level_strip<'a>(look: &Look, tabs: &[TabInfo], current: Option<&TabId>, card_width: f32) -> Element<'a, Msg> {
    let n = tabs.len().max(1) as f32;
    let tab_w = ((card_width - 20.0 - 6.0 * (n - 1.0)) / n).clamp(32.0, 64.0);
    let radius = look::row_radius();
    let c = look.control;

    let tile = |tab: &TabInfo| {
        let on = current == Some(&tab.id);
        let (rest, lit, held) = if on { (Some(c.row_on), c.row_on_hover, c.row_on_pressed) } else { (None, c.fill, c.pressed) };
        let ink = if tab.live { look.fg } else { look.subtle_on(held) };
        let said = match tab.level {
            0.. => format!("{}%", tab.level),
            _ if tab.live => "—".into(),
            _ => "Offline".into(),
        };
        let said = lume_ui::text::styled(said, Style::Subheadline, on)
            .wrapping(cosmic::iced::widget::text::Wrapping::None)
            .class(cosmic::style::Text::Color(ink));
        let bolt = tab.charging.then(|| kit::icon("bolt_fill", 11.0, look.success));
        let full = if look::is_low(tab.level, tab.charging) { Kind::Stop } else { Kind::Good };
        let symbol = kit::icon(tab.icon, if tab.icon == "airpods" { 26.0 } else { 22.0 }, ink);
        let content = widget::column::with_children(vec![
            container(symbol).center_y(28).into(),
            container(widget::row::with_capacity(2).push(said).push_maybe(bolt).spacing(2).align_y(Alignment::Center)).center_y(16).into(),
            container(level(tab.level.max(0) as f32 / 100.0, full, *look)).width((tab_w - 8.0).min(40.0)).into(),
        ]);
        let content = content.spacing(5).align_x(Alignment::Center);
        let plate = move |fill: Option<Color>| {
            let mut s = widget::button::Style::new();
            s.background = fill.map(Background::Color);
            s.border_radius = radius.into();
            s
        };
        widget::button::custom(container(content).padding(Padding { top: 7.0, ..Padding::ZERO }).height(76).center_x(tab_w))
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| plate(rest)),
                disabled: Box::new(move |_| plate(rest)),
                hovered: Box::new(move |_, _| plate(Some(lit))),
                pressed: Box::new(move |_, _| plate(Some(held))),
            })
            .on_press(Msg::Select(tab.id.clone()))
            .into()
    };
    let strip = widget::row::with_children(tabs.iter().map(tile).collect::<Vec<_>>()).spacing(6).align_y(Alignment::Center);
    let strip = container(strip).padding(Padding { top: 10.0, right: 10.0, bottom: 6.0, left: 10.0 }).center_x(Length::Fill);
    widget::column::with_children(vec![strip.into(), kit::divider(look)]).into()
}

fn hex_rgb(c: Color) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (c.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (c.b.clamp(0.0, 1.0) * 255.0).round() as u8
    )
}

/// Renders the battery ring as an inline SVG so it participates natively in
/// `renderer.with_opacity(opacity)` during popover open/close transitions
/// (unlike `iced::widget::Canvas`, whose mesh pipeline ignores group opacity).
fn battery_ring_svg<'a, M: 'a>(level: i32, track_color: Color, arc_color: Color, size: f32) -> Element<'a, M> {
    let lw = 3.5_f32;
    let r = (20.0 - lw / 2.0).max(1.0);
    let circ = TAU * r;
    let track_hex = hex_rgb(track_color);
    let mut doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 40"><circle cx="20" cy="20" r="{r:.2}" fill="none" stroke="{track_hex}" stroke-opacity="{:.3}" stroke-width="{lw:.2}"/>"#,
        track_color.a.clamp(0.0, 1.0),
    );
    if level > 0 {
        let pct = (level as f32).clamp(0.0, 100.0);
        let arc_hex = hex_rgb(arc_color);
        let arc_a = arc_color.a.clamp(0.0, 1.0);
        if pct >= 99.9 {
            let _ = write!(
                doc,
                r#"<circle cx="20" cy="20" r="{r:.2}" fill="none" stroke="{arc_hex}" stroke-opacity="{arc_a:.3}" stroke-width="{lw:.2}"/>"#,
            );
        } else {
            let dash = (pct / 100.0) * circ;
            let _ = write!(
                doc,
                r#"<circle cx="20" cy="20" r="{r:.2}" fill="none" stroke="{arc_hex}" stroke-opacity="{arc_a:.3}" stroke-width="{lw:.2}" stroke-linecap="round" stroke-dasharray="{dash:.2} {circ:.2}" transform="rotate(-90 20 20)"/>"#,
            );
        }
    }
    doc.push_str("</svg>");
    svg(svg::Handle::from_memory(doc.into_bytes()))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

/// 8-spoke macOS-style activity indicator (`Spinner.qml`), rendered via SVG so
/// popover fade transitions apply cleanly to every spoke.
pub fn spinner<'a, M: 'a>(size: f32, color: Color, phase: u8) -> Element<'a, M> {
    const SPOKES: usize = 8;
    let hex = hex_rgb(color);
    let phase = (phase as usize) % SPOKES;
    let bar_w = 3.2_f32;
    let outer_r = 10.0_f32;
    let inner_r = 5.2_f32;
    let mut doc = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">"#);
    for i in 0..SPOKES {
        let angle = (i as f32) * TAU / (SPOKES as f32) - FRAC_PI_2;
        let (sin, cos) = angle.sin_cos();
        let x0 = 12.0 + inner_r * cos;
        let y0 = 12.0 + inner_r * sin;
        let x1 = 12.0 + outer_r * cos;
        let y1 = 12.0 + outer_r * sin;
        let lag = (phase + SPOKES - i) % SPOKES;
        let alpha = (color.a * (1.0 - (lag as f32) * (0.8 / (SPOKES - 1) as f32))).clamp(0.0, 1.0);
        let _ = write!(
            doc,
            r#"<line x1="{x0:.2}" y1="{y0:.2}" x2="{x1:.2}" y2="{y1:.2}" stroke="{hex}" stroke-opacity="{alpha:.3}" stroke-width="{bar_w:.2}" stroke-linecap="round"/>"#,
        );
    }
    doc.push_str("</svg>");
    svg(svg::Handle::from_memory(doc.into_bytes()))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .into()
}

/// Circular icon disc (`MenuIconDisc.qml`): solid accent when `on`, opaque neutral when off.
pub fn menu_icon_disc<'a, M: 'static>(
    look: &Look,
    size: f32,
    on: bool,
    icon_name: &'static str,
    icon_size: f32,
) -> Element<'a, M> {
    let nevoa = kit::nevoa();
    let bg = if on {
        look.accent
    } else if nevoa {
        look.control.fill_2
    } else {
        palette::over(look.card.bg, look.fg, if look.dark { 0.14 } else { 0.10 })
    };
    let fg = match (nevoa, on) {
        (true, _) => kit::disc_ink(look, on),
        (false, true) => Color::WHITE,
        (false, false) => look.fg,
    };
    let radius = size / 2.0;
    container(kit::icon(icon_name, icon_size, fg))
        .width(size)
        .height(size)
        .center_x(size)
        .center_y(size)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(bg.into()),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// Paints a rounded hover veil behind a non-clickable row (`PhoneBtRow.qml`'s
/// `HoverHandler`) without capturing clicks or forcing a pointer cursor.
pub fn hover_veil<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    hover_color: Color,
    radius: f32,
) -> Element<'a, M> {
    Element::new(HoverVeil { content: content.into(), hover_color, radius })
}

struct HoverVeil<'a, M> {
    content: Element<'a, M>,
    hover_color: Color,
    radius: f32,
}

#[derive(Default)]
struct HoverVeilState {
    hovered: bool,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for HoverVeil<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HoverVeilState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HoverVeilState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<HoverVeilState>();
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered = cursor.is_over(layout.bounds());
                if state.hovered != hovered {
                    state.hovered = hovered;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorLeft) => {
                if state.hovered {
                    state.hovered = false;
                    shell.request_redraw();
                }
            }
            _ => {}
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<HoverVeilState>();
        let bounds = layout.bounds();
        if state.hovered || cursor.is_over(bounds) {
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border { radius: self.radius.into(), ..Default::default() },
                    ..renderer::Quad::default()
                },
                Background::Color(self.hover_color),
            );
        }
        self.content
            .as_widget()
            .draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}
