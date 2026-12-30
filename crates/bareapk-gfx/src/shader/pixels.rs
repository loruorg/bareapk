//! A shader in the place of a picture, for a program that reads it pixel by pixel.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Coords, Prepared};
use crate::raster::blit::Px;
use crate::raster::format::{self, PixelFormat};
use crate::raster::lanes::{N, Quad};

/// Programs inside of programs that have a row at the same time.
const MOST_ROWS: usize = 3;

/// Gives the colours that the picture would have. Bytes come faster for many pixels at once, so a thread computes a row and
/// keeps it for the next blocks.
#[derive(Debug)]
pub(crate) struct AsPixels {
    shader: Prepared,
    /// Pixels that a row of the picture has.
    width: usize,
    /// Tells the rows of different pictures apart.
    number: u64,
}

struct Row {
    number: u64,
    x: i32,
    y: i32,
    /// Empty when the shader does not give bytes.
    pixels: Vec<Px>,
}

thread_local! {
    static ROWS: RefCell<Vec<Row>> = const { RefCell::new(Vec::new()) };
}

/// Frees the rows of the calling thread.
pub(crate) fn forget_buffers() {
    ROWS.take();
}

impl Row {
    /// The pixels from a place on, if the row has as many.
    fn part(&self, x: i32, y: i32, n: usize) -> Option<&[Px]> {
        let from = usize::try_from(x.checked_sub(self.x)?).ok()?;
        self.pixels.get(from..from + n).filter(|_| self.y == y)
    }
}

impl AsPixels {
    pub fn new(shader: Prepared, width: usize) -> AsPixels {
        static NUMBERS: AtomicU64 = AtomicU64::new(0);
        AsPixels { shader, width, number: NUMBERS.fetch_add(1, Ordering::Relaxed) }
    }

    pub fn read_anywhere(&mut self) {
        self.shader.read_anywhere();
    }

    pub fn has_bytes(&self) -> bool {
        self.shader.has_bytes()
    }

    /// See [`Prepared::bytes`].
    pub fn bytes(&self, x: i32, y: i32, out: &mut [Px]) -> bool {
        self.shader.bytes(x, y, out)
    }

    pub fn eval(&self, at: &Coords, n: usize, out: &mut Quad) {
        if !self.shader.has_bytes() || !self.from_row(at, n, out) {
            self.shader.eval(at, n, out);
            out.clamp01(n);
        }
    }

    fn from_row(&self, at: &Coords, n: usize, out: &mut Quad) -> bool {
        let Some((x, y)) = at.pixel() else { return false };
        // The shader can have another one inside, which needs the list too.
        let mut rows = ROWS.take();
        let mut row = match rows.iter().position(|r| r.number == self.number) {
            Some(at) => rows.swap_remove(at),
            None if rows.len() == MOST_ROWS => rows.remove(0),
            None => Row { number: 0, x: 0, y: 0, pixels: Vec::new() },
        };
        let is_hopeless = row.pixels.is_empty() && row.y == y;
        if row.number != self.number || (row.part(x, y, n).is_none() && !is_hopeless) {
            row.pixels.resize(self.width.max(n), [0; 4]);
            (row.number, row.x, row.y) = (self.number, x, y);
            ROWS.replace(rows);
            let has_bytes = self.shader.bytes(x, y, &mut row.pixels);
            rows = ROWS.take();
            if !has_bytes {
                row.pixels.clear();
            }
        }
        let part = row.part(x, y, n);
        if let Some(part) = part {
            format::load(PixelFormat::Rgba8888, part.as_flattened(), n, out);
        }
        let found = part.is_some();
        rows.push(row);
        ROWS.replace(rows);
        found
    }
}
