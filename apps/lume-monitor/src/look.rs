//! The window's colours, on light and on dark: the approved design's (F81).

use cosmic::iced::{Color, Shadow, Vector};
use lume_ui::relief::Relief;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub fg: Color,
    pub sub: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub bg: Color,
    pub zebra: Color,
    pub hover: Color,
    pub line: Color,
    pub track: Color,
    pub grid: Color,
    /// Menus and dialogs.
    pub plate: Color,
    pub button: Color,
    pub button_hover: Color,
    pub danger: Color,
    pub good: Color,
    /// User and system, read and written, received and sent.
    pub first: Color,
    pub second: Color,
    /// The memory's parts: apps, shared, system, compressed, cached.
    pub parts: [Color; 5],
}

const fn hex(v: u32) -> Color {
    Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const fn white(a: f32) -> Color {
    Color::from_rgba(1.0, 1.0, 1.0, a)
}

const fn black(a: f32) -> Color {
    Color::from_rgba(0.0, 0.0, 0.0, a)
}

impl Look {
    pub fn new(dark: bool, accent: Color) -> Look {
        if dark {
            Look {
                dark,
                fg: hex(0xf5_f7_fc),
                sub: hex(0x98_a0_b0),
                accent,
                on_accent: Color::WHITE,
                bg: hex(0x17_18_1c),
                zebra: white(0.028),
                hover: white(0.05),
                line: white(0.075),
                track: white(0.06),
                grid: white(0.06),
                plate: hex(0x25_28_2f),
                button: white(0.15),
                button_hover: white(0.21),
                danger: hex(0xff_5a_4f),
                good: hex(0x3f_bf_66),
                first: hex(0x2b_93_f0),
                second: hex(0xe5_53_3f),
                parts: [hex(0x2b_93_f0), hex(0xd0_70_2a), hex(0x8f_72_e0), hex(0x1f_9d_78), hex(0x6d_75_85)],
            }
        } else {
            Look {
                dark,
                fg: hex(0x1d_1d_1f),
                sub: hex(0x63_67_70),
                accent,
                on_accent: Color::WHITE,
                bg: hex(0xf7_f9_fc),
                zebra: Color::from_rgba8(16, 28, 56, 0.035),
                hover: Color::from_rgba8(16, 28, 56, 0.06),
                line: black(0.09),
                track: black(0.055),
                grid: black(0.06),
                plate: hex(0xfb_fc_fe),
                button: black(0.09),
                button_hover: black(0.14),
                danger: hex(0xe0_35_2b),
                good: hex(0x2e_9e_4f),
                first: hex(0x07_7e_e4),
                second: hex(0xeb_55_45),
                parts: [hex(0x07_7e_e4), hex(0xe0_70_1a), hex(0x81_63_d9), hex(0x1e_9e_78), hex(0x9a_a1_ad)],
            }
        }
    }

    /// A card of the foot, with the widgets' rim.
    pub fn card(&self) -> Relief {
        let shadow = |y: f32, blur: f32, a: f32| Shadow { color: black(a), offset: Vector::new(0.0, y), blur_radius: blur };
        let (fill, ring, top, bottom, wire) = if self.dark {
            (hex(0x20_23_29), white(0.035), white(0.13), white(0.03), black(0.35))
        } else {
            (Color::WHITE, Color::TRANSPARENT, Color::WHITE, Color::TRANSPARENT, black(0.075))
        };
        Relief {
            fill: [fill; 3],
            mid: 0.5,
            ring,
            top,
            bottom,
            wire,
            shadows: [shadow(1.0, 4.0, 0.05), shadow(0.0, 0.0, 0.0)],
            lens: None,
        }
    }

    /// A menu, a dialog: over the window.
    pub fn floating(&self) -> Relief {
        let shadow = |y: f32, blur: f32, a: f32| Shadow { color: black(a), offset: Vector::new(0.0, y), blur_radius: blur };
        Relief {
            fill: [self.plate; 3],
            wire: if self.dark { black(0.45) } else { black(0.10) },
            shadows: [shadow(10.0, 30.0, if self.dark { 0.36 } else { 0.24 }), shadow(1.0, 3.0, 0.08)],
            ..self.card()
        }
    }
}
