//! Puts drawables on a canvas.

use std::sync::Arc;

use bareapk_gfx::{
    bitmap::{Bitmap, ImageInfo},
    canvas::{Paint, Painter, Surface},
    color::Color,
    geom::{Matrix, Rect},
    path::PathData,
    picture,
    raster::BlendMode,
    shader::{Filter, Shader, TileMode},
};

use super::{Drawable, Gravity, Layer, shape};

/// The mask of an adaptive icon on a device without another one, in a square of 100.
const MASK: &str = "M50,0L92,0C96.42,0 100,4.58 100 8L100,92C100, 96.42 96.42 100 92 100L8 100\
    C4.58, 100 0 96.42 0 92L0 8 C 0 4.42 4.42 0 8 0L50 0Z";
/// A layer of an adaptive icon is larger than what the mask shows, by a quarter on each side.
const LAYER: f32 = 1.5;
/// Pixels of an adaptive icon. One in a layer of another one can be larger than the picture.
const LARGEST: f32 = 4096.0;

impl Gravity {
    pub const FILL: Self = Self(0x77);

    /// Where something with this size goes.
    fn place(self, size: (f32, f32), r: &Rect) -> Rect {
        let x = Self::line(self.0 & 15, size.0, (r.left, r.right));
        let y = Self::line(self.0 >> 4 & 15, size.1, (r.top, r.bottom));
        Rect::new(x.0, y.0, x.1, y.1)
    }

    /// One direction: 2 is at its start, 4 at its end, both fill it, and neither is its middle.
    fn line(bits: u32, size: f32, (start, end): (f32, f32)) -> (f32, f32) {
        match bits & 6 {
            2 => (start, start + size),
            4 => (end - size, end),
            6 => (start, end),
            _ => {
                let from = start + ((end - start - size) / 2.0).trunc();
                (from, from + size)
            }
        }
    }

    /// Fills each direction for which the list has no wish and no size, or for which no size is known at all.
    fn completed(self, wanted: (bool, bool), known: (bool, bool)) -> Self {
        let line = |bits: u32, wanted: bool, known: bool| match (bits, wanted) {
            _ if !known => 7,
            (0, true) => 3,
            (0, false) => 7,
            (bits, _) => bits,
        };
        Self(line(self.0 & 15, wanted.0, known.0) | line(self.0 >> 4 & 15, wanted.1, known.1) << 4)
    }
}

/// The size that a drawable wants to have.
fn size(drawable: &Drawable) -> Option<(f32, f32)> {
    match drawable {
        Drawable::Bitmap { size, .. } | Drawable::Vector { size, .. } => Some(*size),
        Drawable::Shape(shape) => shape.size,
        Drawable::Rotate { inner, .. } => size(inner),
        Drawable::Inset { insets, inner } => {
            let (width, height) = size(inner)?;
            let [left, top, right, bottom] = insets;
            // The parts that the insets have are of the whole.
            let whole = |own: f32, parts: f32, pixels: f32| (own + pixels) / (1.0 - parts).max(0.01);
            Some((
                whole(width, left.part + right.part, left.pixels + right.pixels),
                whole(height, top.part + bottom.part, top.pixels + bottom.pixels),
            ))
        }
        Drawable::Color(_) | Drawable::Layers(_) | Drawable::Adaptive { .. } => None,
    }
}

pub fn draw(drawable: &Drawable, painter: &mut Painter, bounds: &Rect) -> Option<()> {
    match drawable {
        Drawable::Color(color) => painter.draw_rect(bounds, &Paint::fill(Color::from_argb(*color))),
        Drawable::Bitmap { bitmap, size, gravity, tint, alpha } => {
            let to = gravity.place(*size, bounds);
            let bitmap = smaller(bitmap.clone(), &to)?;
            let paint = Paint {
                color: Color::BLACK.with_alpha(*alpha),
                color_filter: tint.clone(),
                anti_alias: true,
                ..Paint::default()
            };
            painter.draw_bitmap_rect(&bitmap, &bitmap.info().bounds().to_rect(), &to, &paint);
        }
        Drawable::Vector { vector, tint, .. } => {
            painter.save();
            painter.translate(bounds.left, bounds.top);
            // Nothing to see is no failure.
            if vector.place(painter.matrix(), bounds, tint.clone()).is_some() {
                vector.draw_staged(painter);
            }
            painter.restore();
        }
        Drawable::Shape(shape) => shape::draw(shape, painter, bounds)?,
        Drawable::Layers(layers) => {
            for layer in layers {
                draw(&layer.inner, painter, &place(layer, bounds))?;
            }
        }
        Drawable::Adaptive { background, foreground } => {
            adaptive([background.as_deref(), foreground.as_deref()], painter, bounds)?;
        }
        Drawable::Inset { insets, inner } => {
            let [left, top, right, bottom] = insets;
            let (width, height) = (bounds.width(), bounds.height());
            let r = Rect::new(
                bounds.left + left.of(width),
                bounds.top + top.of(height),
                bounds.right - right.of(width),
                bounds.bottom - bottom.of(height),
            );
            draw(inner, painter, &r)?;
        }
        Drawable::Rotate { degrees, pivot, inner } => {
            let (x, y) = (pivot.0.of(bounds.width()), pivot.1.of(bounds.height()));
            painter.save();
            painter.concat(&Matrix::rotate(*degrees).around(bounds.left + x, bounds.top + y));
            let drawn = draw(inner, painter, bounds);
            painter.restore();
            drawn?;
        }
    }
    Some(())
}

/// The part of a layer list that a layer has.
fn place(layer: &Layer, bounds: &Rect) -> Rect {
    let [left, top, right, bottom] = layer.insets;
    let own = size(&layer.inner);
    let width = layer.size.0.or(own.map(|(width, _)| width));
    let height = layer.size.1.or(own.map(|(_, height)| height));
    let r = Rect::new(bounds.left + left, bounds.top + top, bounds.right - right, bounds.bottom - bottom);
    let wanted = (layer.size.0.is_some(), layer.size.1.is_some());
    let gravity = layer.gravity.completed(wanted, (width.is_some(), height.is_some()));
    gravity.place((width.unwrap_or(0.0), height.unwrap_or(0.0)), &r)
}

/// Halves a bitmap until it is less than twice as large as its place. A larger step would leave out pixels.
fn smaller(mut bitmap: Bitmap, to: &Rect) -> Option<Bitmap> {
    while bitmap.width() as f32 >= to.width() * 2.0
        && bitmap.height() as f32 >= to.height() * 2.0
        && bitmap.width() > 1
        && bitmap.height() > 1
    {
        bitmap = picture::resize(&bitmap, bitmap.width().div_ceil(2), bitmap.height().div_ceil(2))?;
    }
    Some(bitmap)
}

fn adaptive(layers: [Option<&Drawable>; 2], painter: &mut Painter, bounds: &Rect) -> Option<()> {
    let (width, height) = (bounds.width(), bounds.height());
    if width > LARGEST || height > LARGEST {
        return None;
    }
    let both = Bitmap::new(ImageInfo::rgba(width.ceil() as u32, height.ceil() as u32))?;
    let (x, y) = ((width / 2.0).trunc(), (height / 2.0).trunc());
    let (wide, high) = ((width * LAYER / 2.0).trunc(), (height * LAYER / 2.0).trunc());
    let r = Rect::new(x - wide, y - high, x + wide, y + high);
    Surface::new(&both).draw(|painter| {
        // Both layers together have no holes.
        painter.draw_color(Color::BLACK, BlendMode::Src);
        layers.into_iter().flatten().try_for_each(|layer| draw(layer, painter, &r))
    })?;
    let mask = PathData::parse(MASK).ok()?.to_path();
    let place = Matrix::translate(bounds.left, bounds.top);
    let shader = Shader::Image {
        bitmap: both,
        tile: (TileMode::Clamp, TileMode::Clamp),
        filter: Filter::Linear,
        local: place,
    };
    let paint = Paint { shader: Some(Arc::new(shader)), anti_alias: true, ..Paint::default() };
    painter.draw_path(
        &mask.transformed(&place.concat(&Matrix::scale(width / 100.0, height / 100.0))),
        &paint,
    );
    Some(())
}
