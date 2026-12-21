// SPDX-License-Identifier: GPL-3.0-only

//! Indicator of free mode (keys move the pointer, driven by the compositor).
//!
//! The compositor tells us on `lume-hints-ui.sock` when free mode starts, when the speed band, the
//! held buttons or the output under the pointer change (`free <band> <output> <buttons>`), and when
//! it ends (`free off`). We show a small capsule above the dock of that output. The surface takes
//! no input and draws only the capsule, so the compositor's glass covers exactly that (namespace
//! `lume_*`); nothing here is redrawn while the pointer moves.

use cosmic::iced::alignment::Vertical;
use cosmic::iced::core::text::Alignment as TextAlign;
use cosmic::iced::widget::canvas::{self, Frame, Geometry, Path, Stroke, Text};
use cosmic::iced::{Point, Rectangle, mouse};
use lume_ui::palette::Palette;

/// Layer-shell namespace; `lume_` gives it the compositor's real glass.
pub const NAMESPACE: &str = "lume_hints_free";
/// Wide enough for the longest text (every button held): the glass follows the card, not this.
pub const SURFACE_W: u32 = 480;
pub const SURFACE_H: u32 = 40;
/// Same height as the HUD of the labels and the grid: above the dock.
pub const BOTTOM_MARGIN: i32 = 82;
const CARD_H: f32 = 30.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreeCommand {
    Off,
    Show {
        band: String,
        output: String,
        buttons: Vec<String>,
    },
}

/// Parses a `free …` line of the control socket.
pub fn parse_command(line: &str) -> Option<FreeCommand> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "free" {
        return None;
    }
    let band = parts.next()?;
    if band == "off" {
        return Some(FreeCommand::Off);
    }
    let output = parts.next().unwrap_or_default().to_string();
    let buttons = parts
        .next()
        .filter(|b| *b != "-")
        .map(|b| b.split(',').map(str::to_string).collect())
        .unwrap_or_default();
    Some(FreeCommand::Show {
        band: band.to_string(),
        output,
        buttons,
    })
}

fn band_label(band: &str) -> &'static str {
    match band {
        "slow" => "Slow",
        "fast" => "Fast",
        "faster" => "Faster",
        "fastest" => "Fastest",
        _ => "Normal",
    }
}

fn button_label(button: &str) -> &'static str {
    match button {
        "left" => "Left",
        "right" => "Right",
        "middle" => "Middle",
        "back" => "Back",
        _ => "Forward",
    }
}

/// The text next to the badge: the speed band, and the buttons held down (a drag).
pub fn status_text(band: &str, buttons: &[String]) -> String {
    let mut text = band_label(band).to_string();
    if !buttons.is_empty() {
        let held: Vec<&str> = buttons.iter().map(|b| button_label(b)).collect();
        text.push_str(" · holding ");
        text.push_str(&held.join("+"));
    }
    text
}

const BADGE_W: f32 = 46.0;
/// A little more than the widest average glyph of the 12 px text: the card holds the text with
/// room to spare rather than clip it.
const CHAR_W: f32 = 7.2;

/// Width of the card for `text`.
pub fn card_width(text: &str) -> f32 {
    8.0 + BADGE_W + 10.0 + CHAR_W * text.chars().count() as f32 + 14.0
}

pub struct FreeIndicator<'a> {
    pub palette: Palette,
    pub band: &'a str,
    pub buttons: &'a [String],
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    Path::new(|b| {
        b.move_to(Point::new(x + r, y));
        b.line_to(Point::new(x + w - r, y));
        b.quadratic_curve_to(Point::new(x + w, y), Point::new(x + w, y + r));
        b.line_to(Point::new(x + w, y + h - r));
        b.quadratic_curve_to(Point::new(x + w, y + h), Point::new(x + w - r, y + h));
        b.line_to(Point::new(x + r, y + h));
        b.quadratic_curve_to(Point::new(x, y + h), Point::new(x, y + h - r));
        b.line_to(Point::new(x, y + r));
        b.quadratic_curve_to(Point::new(x, y), Point::new(x + r, y));
        b.close();
    })
}

impl<Msg> canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for FreeIndicator<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let p = self.palette;
        let mut frame = Frame::new(renderer, bounds.size());
        let size = bounds.size();
        let text = status_text(self.band, self.buttons);

        let badge_w = BADGE_W;
        let badge_h = 20.0;
        let card_w = card_width(&text).min(size.width - 4.0);
        let cx = (size.width - card_w) * 0.5;
        let cy = (size.height - CARD_H) * 0.5;

        let shadow = rounded_rect(cx, cy + 2.0, card_w, CARD_H, 10.0);
        frame.fill(&shadow, p.card.shadow);
        let card = rounded_rect(cx, cy, card_w, CARD_H, 10.0);
        frame.fill(&card, p.card.bg);
        frame.stroke(&card, Stroke::default().with_color(p.card.edge).with_width(1.0));

        let bx = cx + 6.0;
        let by = cy + (CARD_H - badge_h) * 0.5;
        let badge = rounded_rect(bx, by, badge_w, badge_h, 6.0);
        frame.fill(&badge, p.accent);
        frame.fill_text(Text {
            content: "FREE".to_string(),
            position: Point::new(bx + badge_w * 0.5, by + badge_h * 0.5),
            color: p.fg_on_accent,
            size: 11.0.into(),
            font: cosmic::font::semibold(),
            align_x: TextAlign::Center,
            align_y: Vertical::Center,
            ..Text::default()
        });
        frame.fill_text(Text {
            content: text,
            position: Point::new(bx + badge_w + 10.0, cy + CARD_H * 0.5),
            color: p.fg,
            size: 12.0.into(),
            font: cosmic::font::default(),
            align_x: TextAlign::Left,
            align_y: Vertical::Center,
            ..Text::default()
        });

        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_what_the_compositor_sends() {
        assert_eq!(parse_command("free off"), Some(FreeCommand::Off));
        assert_eq!(
            parse_command("free fast HDMI-A-1 -"),
            Some(FreeCommand::Show {
                band: "fast".into(),
                output: "HDMI-A-1".into(),
                buttons: vec![],
            })
        );
        assert_eq!(
            parse_command("free slow DP-2 left,right"),
            Some(FreeCommand::Show {
                band: "slow".into(),
                output: "DP-2".into(),
                buttons: vec!["left".into(), "right".into()],
            })
        );
        assert_eq!(parse_command("open"), None);
        assert_eq!(parse_command("freeze"), None);
    }

    #[test]
    fn status_names_the_band_and_a_drag() {
        assert_eq!(status_text("normal", &[]), "Normal");
        assert_eq!(status_text("slow", &[]), "Slow");
        assert_eq!(status_text("fastest", &["left".into()]), "Fastest · holding Left");
    }

    #[test]
    fn the_longest_text_fits_on_the_surface() {
        let all: Vec<String> = ["left", "right", "middle", "back", "forward"]
            .iter()
            .map(|b| b.to_string())
            .collect();
        let text = status_text("fastest", &all);
        assert!(card_width(&text) <= SURFACE_W as f32 - 4.0, "{text}");
    }
}
