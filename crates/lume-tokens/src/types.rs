//! What a value of `tokens.toml` is, in Rust. `build.rs` reads it too.

/// A colour, straight alpha, `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Color {
        Color { r, g, b, a }
    }

    /// `#rrggbb` or `#rgb`.
    pub fn parse(hex: &str) -> Option<Color> {
        let h = hex.trim().strip_prefix('#').filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))?;
        let n = u32::from_str_radix(h, 16).ok()?;
        let of = |r: u32, g: u32, b: u32| Color::new((r & 0xff) as f32 / 255.0, (g & 0xff) as f32 / 255.0, (b & 0xff) as f32 / 255.0, 1.0);
        match h.len() {
            6 => Some(of(n >> 16, n >> 8, n)),
            3 => Some(of((n >> 8) * 17, ((n >> 4) & 15) * 17, (n & 15) * 17)),
            _ => None,
        }
    }

    /// `#RRGGBB`, without the alpha.
    pub fn hex(self) -> String {
        let part = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02X}{:02X}{:02X}", part(self.r), part(self.g), part(self.b))
    }
}

/// One value for the dark theme and one for the light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pair<T> {
    pub dark: T,
    pub light: T,
}

impl<T: Copy> Pair<T> {
    pub const fn get(&self, dark: bool) -> T {
        if dark { self.dark } else { self.light }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

/// A text style: its size and its line's height in px, its weight and the
/// one it takes when emphasized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub line: f32,
    pub weight: Weight,
    pub emphasized: Weight,
}

/// What a colour of the palette is made of. The opacity of the panels, the
/// cards and the plates is the Settings', and comes later.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Paint {
    /// Itself, with an alpha of its own while the blur is on.
    Color { opaque: Color, blurred: Color },
    /// `amount` of `ink` over `ground`, as opaque as it unless `alpha` says.
    Over { ground: Ground, ink: Ink, amount: f32, alpha: Option<f32> },
    /// The accent, brighter or darker by `scale`.
    Accent { scale: f32, alpha: Option<f32> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ground {
    Panel,
    Pill,
    Card,
    /// The accent made opaque.
    Accent,
    White,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink {
    Color(Color),
    Accent,
}
