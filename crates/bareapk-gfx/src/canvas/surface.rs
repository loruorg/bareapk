//! Canvases that draw on a bitmap.

use super::painter::{Painter, Quality};
use crate::bitmap::Bitmap;
use crate::geom::IRect;
use crate::raster::Pool;
use crate::raster::band::{BAND, Target, render};

/// Draws the steps of a painter.
pub struct Renderer {
    pool: &'static Pool,
    /// Rows of one band. Every value gives the same picture.
    pub band: i32,
}

impl Default for Renderer {
    fn default() -> Renderer {
        Renderer { pool: Pool::global(), band: BAND }
    }
}

impl Renderer {
    pub fn new(pool: &'static Pool) -> Renderer {
        Renderer { pool, band: BAND }
    }

    /// Draws the steps on pixels with the format and the size that the painter was made for, and only in the
    /// given parts, which must not overlap.
    pub fn draw(&self, p: &Painter, bytes: &mut [u8], stride: usize, damage: &[IRect]) {
        let bounds = p.scene.bounds;
        let format = p.scene.format;
        let rows = bounds.height().max(0) as usize;
        let row = bounds.width().max(0) as usize * format.bytes();
        assert!(
            rows == 0 || (stride >= row && bytes.len() >= stride * (rows - 1) + row),
            "too few bytes for the picture"
        );
        render(&p.scene, Target { bytes, stride, bounds, format }, damage, self.pool, self.band);
    }
}

/// `Canvas(Bitmap)`: every call is drawn at once.
pub struct Surface {
    bitmap: Bitmap,
    painter: Painter,
    renderer: Renderer,
}

impl Surface {
    pub fn new(bitmap: &Bitmap) -> Surface {
        let mut painter = Painter::new(bitmap.info(), bitmap.info().bounds());
        painter.quality = Quality::Exact;
        painter.target = Some(bitmap.clone());
        Surface { bitmap: bitmap.clone(), painter, renderer: Renderer::default() }
    }

    pub fn bitmap(&self) -> &Bitmap {
        &self.bitmap
    }

    pub fn renderer_mut(&mut self) -> &mut Renderer {
        &mut self.renderer
    }

    /// The canvas without drawing. Call [`Surface::flush`] after calls that paint.
    pub fn painter(&mut self) -> &mut Painter {
        &mut self.painter
    }

    /// Runs drawing calls and draws their result.
    pub fn draw<R>(&mut self, f: impl FnOnce(&mut Painter) -> R) -> R {
        let r = f(&mut self.painter);
        self.flush();
        r
    }

    /// Draws all steps, unless a layer is still open.
    pub fn flush(&mut self) {
        if self.painter.in_layer() || self.painter.scene.items.is_empty() {
            return;
        }
        let stride = self.bitmap.stride();
        let part = self.painter.scene.painted();
        if !part.is_empty() {
            let mut w = self.bitmap.write();
            self.renderer.draw(&self.painter, w.bytes_mut(), stride, &[part]);
        }
        self.painter.forget_steps();
    }
}
