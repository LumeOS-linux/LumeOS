// SPDX-License-Identifier: GPL-3.0-only

//! The materials of the approved drawing (F80): the card is of the popups'
//! glass, the keys are plates on it, more opaque than the popups' bubbles so
//! that a letter is read over anything. What covers other keys (the accents)
//! and what is under a finger is opaque.

use cosmic::iced::{Color, Font, Shadow, Vector};
use lume_ui::palette::{Palette, LIGHT_VEIL, atop, mix, popup_shadow_ceiling};
use lume_ui::relief::{Lens, Relief};
use lume_ui::smooth::Plate;

/// Another tone's plate is drawn over this one's while it turns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tones {
    pub light: Plate,
    pub dark: Plate,
    /// Opaque: the two over each other never let anything through.
    pub opaque: bool,
}

impl Tones {
    /// The plates to draw at `tone`, in order, and how opaque each is.
    pub fn at(&self, tone: f32) -> impl Iterator<Item = (&Plate, f32)> {
        let under = if self.opaque && tone < 1.0 { 1.0 } else { 1.0 - tone };
        [(&self.light, under), (&self.dark, tone)].into_iter().filter(|(_, o)| *o > 0.0)
    }

    fn map(self, f: impl Fn(Plate) -> Plate) -> Tones {
        Tones { light: f(self.light), dark: f(self.dark), ..self }
    }
}

/// How the keyboard looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// 0 light, 1 dark; between while it turns.
    pub tone: f32,
    pub accent: Color,
    /// The interface's.
    pub font: Font,
    pub ink: Color,
    pub subtle: Color,
    /// On a key that is on, and on one of the accent's colour.
    pub ink_on: Color,
    pub ink_lit: Color,
    pub card: Tones,
    pub letter: Tones,
    pub function: Tones,
    pub on: Tones,
    pub lit: Tones,
    pub popover: Tones,
    /// What a popover's shadow may be out of the card.
    pub popover_out: Tones,
    /// Under a finger.
    pub letter_down: Tones,
    pub function_down: Tones,
    pub on_down: Tones,
    pub lit_down: Tones,
    pub handle: Tones,
    /// Behind an emoji under a finger, and the category that is open.
    pub veil: Tones,
}

fn white(a: f32) -> Color {
    Color { a, ..Color::WHITE }
}

fn black(a: f32) -> Color {
    Color { a, ..Color::BLACK }
}

fn shadow(y: f32, blur: f32, a: f32) -> Shadow {
    Shadow { color: black(a), offset: Vector::new(0.0, y), blur_radius: blur }
}

const NONE: Shadow = Shadow { color: Color::TRANSPARENT, offset: Vector::new(0.0, 0.0), blur_radius: 0.0 };

struct Of {
    fill: [Color; 3],
    mid: f32,
    top: Color,
    bottom: Color,
    shadows: [Shadow; 2],
    rim: f32,
    tone: f32,
}

fn plate(o: Of) -> Plate {
    let mut p = Plate::new(Relief {
        fill: o.fill,
        mid: o.mid,
        ring: Color::TRANSPARENT,
        top: o.top,
        bottom: o.bottom,
        wire: Color::TRANSPARENT,
        shadows: o.shadows,
        lens: Some(Lens::raised(o.tone)),
    });
    p.rim = o.rim;
    p
}

/// `c` as bright as so many times it.
fn times(c: Color, by: f32) -> Color {
    let ch = |v: f32| (v * by).clamp(0.0, 1.0);
    Color { r: ch(c.r), g: ch(c.g), b: ch(c.b), a: c.a }
}

fn filled(mut p: Plate, fill: [Color; 3]) -> Plate {
    p.relief.fill = fill;
    p
}

/// How much darker a key is under a finger, and lighter on the dark tone.
const DOWN: f32 = 0.82;
const DOWN_DARK: f32 = 1.5;

impl Look {
    /// The keyboard on `palette`: a popup's look (`tone::look_for`) where
    /// lume-comp has the popups' material, the shell's otherwise.
    pub fn new(palette: &Palette) -> Look {
        let glass = palette.glass;
        let tone = glass.map_or(palette.popup_tone(), |g| g.tone);
        let ceiling = glass.map_or(1.0, |g| popup_shadow_ceiling(g.opacity));
        let gray = |v: u8| Color { a: glass.map_or(1.0, |g| g.opacity), ..Color::from_rgb8(v, v, v) };
        let card = |fill: Color, contact: [f32; 2], wire: f32, tone: f32| {
            let mut p = plate(Of {
                fill: [fill; 3],
                mid: 0.5,
                top: Color::TRANSPARENT,
                bottom: Color::TRANSPARENT,
                shadows: [shadow(1.0, 1.5, contact[0]), shadow(2.0, 5.0, contact[1])],
                rim: 1.0,
                tone,
            });
            p.also = shadow(6.0, 18.0, 0.16);
            p.relief.wire = black(wire);
            p.ceiling = ceiling;
            p
        };
        let veiled = |fill: [Color; 3]| fill.map(|c| atop(c, LIGHT_VEIL));
        let cool = |a: f32| Color { a, ..Color::from_rgb(0.38, 0.40, 0.45) };
        let letter = Tones {
            light: plate(Of {
                fill: veiled([white(0.62), white(0.50), white(0.44)]),
                mid: 0.55,
                top: white(0.85),
                bottom: white(0.22),
                shadows: [shadow(1.0, 1.5, 0.10), shadow(2.5, 6.0, 0.06)],
                rim: 1.0,
                tone: 0.0,
            }),
            dark: plate(Of {
                fill: [white(0.23), white(0.18), white(0.14)],
                mid: 0.5,
                top: white(0.22),
                bottom: Color::TRANSPARENT,
                shadows: [shadow(0.625, 1.5, 0.24), NONE],
                rim: 1.0,
                tone: 1.0,
            }),
            opaque: false,
        };
        let function = Tones {
            light: plate(Of {
                fill: [cool(0.20), cool(0.23), cool(0.26)],
                mid: 0.5,
                top: white(0.55),
                bottom: black(0.05),
                shadows: [shadow(0.625, 1.5, 0.10), NONE],
                rim: 0.8,
                tone: 0.0,
            }),
            dark: plate(Of {
                fill: [white(0.10), white(0.075), white(0.055)],
                mid: 0.5,
                top: white(0.15),
                bottom: Color::TRANSPARENT,
                shadows: [shadow(0.625, 1.5, 0.16), NONE],
                rim: 0.8,
                tone: 1.0,
            }),
            opaque: false,
        };
        let on = Tones {
            light: plate(Of {
                fill: [white(0.96), white(0.95), white(0.93)],
                mid: 0.5,
                top: white(1.0),
                bottom: Color::TRANSPARENT,
                shadows: [shadow(1.0, 1.5, 0.14), shadow(2.5, 6.0, 0.08)],
                rim: 1.0,
                tone: 0.0,
            }),
            dark: plate(Of {
                fill: [white(0.92), white(0.90), white(0.86)],
                mid: 0.5,
                top: white(1.0),
                bottom: Color::TRANSPARENT,
                shadows: [shadow(0.625, 1.5, 0.30), NONE],
                rim: 1.0,
                tone: 1.0,
            }),
            opaque: false,
        };
        let popover = Tones {
            light: plate(Of {
                fill: [Color::from_rgb(0.992, 0.992, 0.996), Color::from_rgb(0.992, 0.992, 0.996), Color::from_rgb(0.965, 0.967, 0.975)],
                mid: 0.5,
                top: white(1.0),
                bottom: Color::TRANSPARENT,
                shadows: [shadow(1.0, 2.0, 0.16), shadow(8.0, 22.0, 0.24)],
                rim: 1.0,
                tone: 0.0,
            }),
            dark: plate(Of {
                fill: [Color::from_rgb(0.285, 0.295, 0.325), Color::from_rgb(0.255, 0.265, 0.29), Color::from_rgb(0.235, 0.243, 0.268)],
                mid: 0.5,
                top: white(0.22),
                bottom: Color::TRANSPARENT,
                shadows: [shadow(1.0, 2.0, 0.30), shadow(8.0, 22.0, 0.45)],
                rim: 1.0,
                tone: 1.0,
            }),
            opaque: true,
        };
        let accent = Color { a: 1.0, ..palette.accent };
        let up = |v: f32| (v * 1.1 + 0.03).min(1.0);
        let lit = [Color { r: up(accent.r), g: up(accent.g), b: up(accent.b), a: 1.0 }, accent, times(accent, 0.9)];
        let lit = {
            let of = |tone: f32| {
                plate(Of {
                    fill: lit,
                    mid: 0.5,
                    top: white(0.40),
                    bottom: black(0.10),
                    shadows: [shadow(0.625, 2.0, 0.16), NONE],
                    rim: 0.7,
                    tone,
                })
            };
            Tones { light: of(0.0), dark: of(1.0), opaque: true }
        };
        // Under a finger: what the key looks like on the glass, darker (or
        // lighter), and nothing through it.
        let down = |t: Tones, light: [Color; 3], dark: [Color; 3]| Tones {
            light: filled(t.light, light.map(|c| times(c, DOWN))),
            dark: filled(t.dark, dark.map(|c| times(c, DOWN_DARK))),
            opaque: true,
        };
        let solid = |v: f32| Color::from_rgb(v, v, v);
        let popped = popover.light.relief.fill;
        let sunk = |light: f32, dark: f32| Tones { light: Plate::flat(black(light)), dark: Plate::flat(white(dark)), opaque: false };
        Look {
            tone,
            accent,
            font: cosmic::font::default(),
            ink: mix(black(0.86), white(0.94), tone),
            subtle: mix(black(0.56), white(0.62), tone),
            ink_on: black(0.86),
            ink_lit: Color::WHITE,
            card: Tones {
                light: card(gray(246), [0.08, 0.06], 0.08, 0.0),
                dark: card(gray(34), [0.10, 0.08], 0.30, 1.0),
                opaque: false,
            },
            letter,
            function,
            on,
            lit,
            popover,
            popover_out: popover.map(|mut p| {
                p.ceiling = ceiling;
                p
            }),
            letter_down: down(letter, popped, popover.dark.relief.fill),
            function_down: down(function, [solid(0.79), solid(0.77), solid(0.75)], [solid(0.21), solid(0.195), solid(0.18)]),
            on_down: down(on, popped, [solid(0.62); 3]),
            lit_down: down(lit, lit.light.relief.fill, lit.dark.relief.fill.map(|c| times(c, 0.8))),
            handle: sunk(0.30, 0.42),
            veil: sunk(0.09, 0.16),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn palette(dark: bool) -> Palette {
        Palette::new_with_blur(dark, Color::from_rgb8(0x3E, 0x86, 0xBE), 1.0, true).with_popup_material(Some(0.335))
    }

    #[test]
    fn the_card_is_the_one_lume_comp_counts_on() {
        let p = palette(false);
        let l = Look::new(&p.popup_look(0.0));
        let light = l.card.light.relief.fill[1];
        assert_eq!((light.a, light.r), (0.335, 246.0 / 255.0));
        assert_eq!(l.card.dark.relief.fill[1].r, 34.0 / 255.0);
        assert!(l.card.light.ceiling < 0.228);
        // Without the material there is no glass under it: opaque.
        assert_eq!(Look::new(&palette(false).with_popup_material(None)).card.light.relief.fill[0].a, 1.0);
    }

    #[test]
    fn what_covers_a_key_or_is_under_a_finger_is_opaque() {
        for tone in [0.0, 0.4, 1.0] {
            let l = Look::new(&palette(false).popup_look(tone));
            for t in [l.popover, l.letter_down, l.function_down, l.on_down, l.lit_down, l.lit] {
                assert!(t.opaque);
                let (first, opacity) = t.at(tone).next().unwrap();
                assert_eq!(opacity, 1.0);
                assert!(first.relief.fill.iter().all(|c| c.a == 1.0));
            }
        }
    }

    #[test]
    fn at_rest_one_tone_is_drawn() {
        let l = Look::new(&palette(false).popup_look(0.0));
        assert_eq!(l.letter.at(0.0).count(), 1);
        assert_eq!(l.popover.at(1.0).count(), 1);
        assert_eq!(l.popover.at(0.5).count(), 2);
    }
}
