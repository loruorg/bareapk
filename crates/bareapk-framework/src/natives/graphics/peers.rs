//! The Rust values behind the numbers that graphics objects of Java keep, and conversions that several natives need.

use std::sync::Arc;

use bareapk_gfx::color::{Color, ColorFilter, ColorSpace};
use bareapk_gfx::filter::{ImageFilter, MaskFilter};
use bareapk_gfx::geom::{IRect, Matrix, Point, Rect, pt};
use bareapk_gfx::path::{Path, PathEffect, Region};
use bareapk_gfx::raster::{BlendMode, f16_to_f32};
use bareapk_gfx::shader::{Shader, TileMode};
use bareapk_vm::{Env, Peer, Ref, Thrown};
use parking_lot::{Mutex, MutexGuard};

/// `Shader`. Java makes a new one for each change.
pub(crate) struct ShaderPeer(pub Arc<Shader>);
/// `ColorFilter`.
pub(crate) struct ColorFilterPeer(pub Arc<ColorFilter>);
/// `MaskFilter`. None is a filter that changes nothing.
pub(crate) struct MaskFilterPeer(pub Option<MaskFilter>);
/// `PathEffect`. None is an effect that changes nothing.
pub(crate) struct PathEffectPeer(pub Option<Arc<PathEffect>>);
/// `RenderEffect`.
pub(crate) struct EffectPeer(pub Arc<ImageFilter>);
/// `ColorSpace.Rgb`.
pub(crate) struct SpacePeer(pub ColorSpace);
/// `Matrix`.
pub(crate) struct MatrixPeer(Mutex<Matrix>);
/// `Region`.
pub(crate) struct RegionPeer(pub Mutex<Region>);

/// `Path`. Drawing calls share the shape, and a change after that makes a copy.
pub(crate) struct PathPeer(Mutex<Shape>);

pub(crate) struct Shape {
    path: Arc<Path>,
    generation: u32,
}

impl MatrixPeer {
    pub fn new(matrix: Matrix) -> Self {
        Self(Mutex::new(matrix))
    }

    pub fn get(&self) -> Matrix {
        *self.0.lock()
    }

    pub fn set(&self, matrix: Matrix) {
        *self.0.lock() = matrix;
    }

    pub fn change(&self, f: impl FnOnce(Matrix) -> Matrix) {
        let mut own = self.0.lock();
        *own = f(*own);
    }
}

impl PathPeer {
    pub fn new(path: Arc<Path>) -> Self {
        Self(Mutex::new(Shape { path, generation: 1 }))
    }

    pub fn get(&self) -> Arc<Path> {
        self.0.lock().path.clone()
    }

    pub fn set(&self, path: Arc<Path>) {
        let mut own = self.0.lock();
        own.path = path;
        own.generation += 1;
    }

    pub fn change<R>(&self, f: impl FnOnce(&mut Path) -> R) -> R {
        let mut own: MutexGuard<'_, Shape> = self.0.lock();
        own.generation += 1;
        f(Arc::make_mut(&mut own.path))
    }

    pub fn generation(&self) -> u32 {
        self.0.lock().generation
    }
}

/// The matrix behind an optional number.
pub(crate) fn matrix(peer: Option<Peer<MatrixPeer>>) -> Option<Matrix> {
    peer.map(|m| m.get())
}

/// The blend mode with a number of `android.graphics.BlendMode`. Unknown numbers are `SRC_OVER`.
pub(crate) fn blend_mode(number: i32) -> BlendMode {
    u32::try_from(number).ok().and_then(BlendMode::from_index).unwrap_or(BlendMode::SrcOver)
}

pub(crate) fn tile_mode(number: i32) -> TileMode {
    match number {
        1 => TileMode::Repeat,
        2 => TileMode::Mirror,
        3 => TileMode::Decal,
        _ => TileMode::Clamp,
    }
}

fn half(bits: i64) -> f32 {
    f16_to_f32(bits as u16)
}

/// A packed color of `android.graphics.Color`. Its color space is not part of the answer.
pub(crate) fn color(long: i64) -> Color {
    if long & 0x3f == 0 {
        return Color::from_argb((long >> 32) as u32);
    }
    let alpha = (long >> 6 & 0x3ff) as f32 / 1023.0;
    Color::new(half(long >> 48), half(long >> 32), half(long >> 16), alpha)
}

/// The same color in sRGB. Colors outside of its gamut have parts below 0 or above 1.
pub(crate) fn color_in_srgb(long: i64, space: Option<Peer<SpacePeer>>) -> Color {
    let color = color(long);
    match space {
        Some(space) if !space.0.is_srgb() => {
            bareapk_gfx::color::Xform::new(&space.0, &ColorSpace::SRGB).color(color)
        }
        _ => color,
    }
}

/// Reads an `android.graphics.Rect`.
pub(crate) fn read_rect(env: &Env, rect: Ref) -> Result<IRect, Thrown> {
    Ok(IRect::new(
        env.field(rect, "left")?,
        env.field(rect, "top")?,
        env.field(rect, "right")?,
        env.field(rect, "bottom")?,
    ))
}

pub(crate) fn write_rect(env: &Env, rect: Ref, value: IRect) -> Result<(), Thrown> {
    env.set_field(rect, "left", value.left)?;
    env.set_field(rect, "top", value.top)?;
    env.set_field(rect, "right", value.right)?;
    env.set_field(rect, "bottom", value.bottom)
}

/// Reads an `android.graphics.RectF`.
pub(crate) fn read_rect_f(env: &Env, rect: Ref) -> Result<Rect, Thrown> {
    Ok(Rect::new(
        env.field(rect, "left")?,
        env.field(rect, "top")?,
        env.field(rect, "right")?,
        env.field(rect, "bottom")?,
    ))
}

pub(crate) fn write_rect_f(env: &Env, rect: Ref, value: Rect) -> Result<(), Thrown> {
    env.set_field(rect, "left", value.left)?;
    env.set_field(rect, "top", value.top)?;
    env.set_field(rect, "right", value.right)?;
    env.set_field(rect, "bottom", value.bottom)
}

/// `count` numbers of an array from `start`. A part outside of the array throws.
pub(crate) fn floats_at(env: &Env, array: Ref, start: i32, count: i32) -> Result<Vec<f32>, Thrown> {
    let mut out = vec![0.0; count.max(0) as usize];
    env.array_range::<f32>(array, start, count)?.read(0, &mut out);
    Ok(out)
}

/// Pairs of numbers as points. A single number at the end is left out.
pub(crate) fn points(numbers: &[f32]) -> Vec<Point> {
    numbers.as_chunks::<2>().0.iter().map(|p| pt(p[0], p[1])).collect()
}
