//! Draws a drawable from the resources of an APK, without the app and without the platform files.
//!
//! It knows the kinds that icons are made of. For anything else, such as a class of the app or a color of a theme, there is
//! no picture, because a wrong one is worse than none.

mod attr;
mod color;
mod draw;
mod load;
mod shape;
#[cfg(test)]
mod tests;
mod vector;

use std::sync::Arc;

use bareapk_apk::res::AssetManager;
use bareapk_gfx::{
    bitmap::{AlphaType, Bitmap, ImageInfo},
    canvas::Surface,
    color::ColorFilter,
    geom::Rect,
    vector::Vector,
};

use self::{load::Resources, shape::Shape};

/// Pixels per inch at which an icon with this size in `dp` has `size` pixels.
fn density(size: u32, dp: u32) -> u16 {
    u16::try_from(size * 160 / dp).unwrap_or(u16::MAX).max(1)
}

/// A drawable with all that it needs. Sizes are in pixels.
enum Drawable {
    Color(u32),
    Bitmap {
        bitmap: Bitmap,
        /// Size on the screen, before anything stretches it.
        size: (f32, f32),
        gravity: Gravity,
        tint: Option<Arc<ColorFilter>>,
        alpha: f32,
    },
    Vector {
        vector: Arc<Vector>,
        size: (f32, f32),
        tint: Option<Arc<ColorFilter>>,
    },
    Shape(Shape),
    /// The last one is on top.
    Layers(Vec<Layer>),
    /// Two layers behind a mask.
    Adaptive {
        background: Option<Box<Drawable>>,
        foreground: Option<Box<Drawable>>,
    },
    Inset {
        /// Left, top, right, bottom.
        insets: [Length; 4],
        inner: Box<Drawable>,
    },
    Rotate {
        degrees: f32,
        pivot: (Length, Length),
        inner: Box<Drawable>,
    },
}

struct Layer {
    /// Left, top, right, bottom.
    insets: [f32; 4],
    size: (Option<f32>, Option<f32>),
    gravity: Gravity,
    inner: Drawable,
}

/// Pixels, or a part of the size of the whole.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Length {
    pixels: f32,
    part: f32,
}

impl Length {
    fn of(self, whole: f32) -> f32 {
        // The platform rounds a part down, and adds pixels to it.
        (whole * self.part).trunc() + self.pixels
    }
}

/// The bits of `android.view.Gravity`. Zero is none.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Gravity(u32);

/// Draws a drawable as an icon, with RGBA pixels that are not multiplied with their alpha.
pub fn icon(assets: &mut AssetManager, id: u32, size: u32) -> Option<Vec<u8>> {
    // An icon has 48 dp, and an adaptive one has 72 dp of which a launcher shows all.
    let mut drawable = Resources::new(assets, density(size, 48)).load(id)?;
    if matches!(drawable, Drawable::Adaptive { .. }) {
        drawable = Resources::new(assets, density(size, 72)).load(id)?;
    }
    pixels(&drawable, size)
}

fn pixels(drawable: &Drawable, size: u32) -> Option<Vec<u8>> {
    let bitmap = Bitmap::new(ImageInfo::rgba(size, size))?;
    let bounds = Rect::new(0.0, 0.0, size as f32, size as f32);
    Surface::new(&bitmap).draw(|painter| draw::draw(drawable, painter, &bounds))?;
    let plain = bitmap.converted(ImageInfo { alpha: AlphaType::Unpremultiplied, ..*bitmap.info() })?;
    let pixels = plain.read().bytes()[..plain.byte_count()].to_vec();
    Some(pixels)
}
