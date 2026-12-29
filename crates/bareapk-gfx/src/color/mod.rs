//! Colours, colour spaces and colour filters.

mod filter;
mod space;

pub use filter::ColorFilter;
pub use space::{ColorSpace, Transfer, Xform};

/// A colour without premultiplied alpha. Values outside of 0 to 1 are allowed (wide gamut, HDR).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color::new(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Color = Color::new(0.0, 0.0, 0.0, 1.0);
    pub const WHITE: Color = Color::new(1.0, 1.0, 1.0, 1.0);

    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Color {
        Color { r, g, b, a }
    }

    /// From Android's `0xAARRGGBB`.
    pub fn from_argb(c: u32) -> Color {
        let f = |shift: u32| ((c >> shift) & 0xff) as f32 * (1.0 / 255.0);
        Color::new(f(16), f(8), f(0), f(24))
    }

    pub fn to_argb(self) -> u32 {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        q(self.a) << 24 | q(self.r) << 16 | q(self.g) << 8 | q(self.b)
    }

    pub fn with_alpha(self, a: f32) -> Color {
        Color { a, ..self }
    }

    pub fn is_opaque(self) -> bool {
        self.a >= 1.0
    }

    pub fn premultiplied(self) -> [f32; 4] {
        [self.r * self.a, self.g * self.a, self.b * self.a, self.a]
    }

    pub fn from_premultiplied(p: [f32; 4]) -> Color {
        let k = if p[3] != 0.0 { 1.0 / p[3] } else { 0.0 };
        Color::new(p[0] * k, p[1] * k, p[2] * k, p[3])
    }

    pub fn lerp(self, o: Color, t: f32) -> Color {
        let f = |a: f32, b: f32| a + (b - a) * t;
        Color::new(f(self.r, o.r), f(self.g, o.g), f(self.b, o.b), f(self.a, o.a))
    }
}
