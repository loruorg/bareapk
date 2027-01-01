//! RGBA rows of the app as the rows that hosts want, in the same size or another one.

use std::ops::Range;

use bareapk_control::{Bounds, FrameView};
use bareapk_gfx::scale::Scaler;

use super::super::view::Place;

/// Turns a picture into the rows of its place in the window: `0x00RRGGBB` for each pixel.
pub struct Fit {
    size: (u32, u32),
    /// None for a picture that has the size of its place.
    scaler: Option<Scaler>,
}

impl Fit {
    pub fn new(from: (u32, u32), to: (u32, u32)) -> Self {
        Self { size: from, scaler: (from != to).then(|| Scaler::new(from, to)) }
    }

    pub fn is_for(&self, from: (u32, u32), to: (u32, u32)) -> bool {
        self.scaler.as_ref().map_or(self.size == from && from == to, |s| s.is_for(from, to))
    }

    /// Writes a part of a target row. `frame` has the size that `new` was told.
    pub fn row(&mut self, frame: &FrameView<'_>, y: u32, columns: Range<u32>, out: &mut [u32]) {
        if let Some(scaler) = &mut self.scaler {
            return scaler.row(frame.pixels, frame.stride, y, columns, out);
        }
        let start = y as usize * frame.stride;
        let row = frame.pixels[start..start + frame.width as usize * 4].as_chunks::<4>().0;
        for (to, [r, g, b, _]) in out.iter_mut().zip(&row[columns.start as usize..columns.end as usize]) {
            *to = u32::from_be_bytes([0, *r, *g, *b]);
        }
    }
}

/// The part of a target that a changed part of the picture touches, relative to the place of the picture.
pub fn touched(damage: Bounds, from: (u32, u32), place: Place) -> Bounds {
    let to = (place.width, place.height);
    if from == to {
        return Bounds {
            left: damage.left.clamp(0, to.0 as i32),
            top: damage.top.clamp(0, to.1 as i32),
            right: damage.right.clamp(0, to.0 as i32),
            bottom: damage.bottom.clamp(0, to.1 as i32),
        };
    }
    if damage.is_empty() {
        return Bounds::default();
    }
    // A target pixel also uses the neighbours of its own source pixel.
    let (across, down) = Scaler::reach(from, to);
    let along = |start: i32, end: i32, reach: f64, from: u32, to: u32| {
        let part = f64::from(to) / f64::from(from.max(1));
        let first = ((f64::from(start) - reach) * part - 1.0).floor();
        let last = ((f64::from(end) + reach) * part + 1.0).ceil();
        (first.clamp(0.0, f64::from(to)) as i32, last.clamp(0.0, f64::from(to)) as i32)
    };
    let (left, right) = along(damage.left, damage.right, across, from.0, to.0);
    let (top, bottom) = along(damage.top, damage.bottom, down, from.1, to.1);
    Bounds { left, top, right, bottom }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(fit: &mut Fit, frame: &FrameView<'_>, to: (u32, u32)) -> Vec<u32> {
        let mut out = vec![0; (to.0 * to.1) as usize];
        for (y, row) in out.chunks_mut(to.0 as usize).enumerate() {
            fit.row(frame, y as u32, 0..to.0, row);
        }
        out
    }

    fn picture(width: u32, height: u32) -> Vec<u8> {
        (0..width * height).flat_map(|n| [(n * 37) as u8, (n * 11) as u8, n as u8, 255]).collect()
    }

    #[test]
    fn the_same_size_keeps_each_pixel() {
        let pixels = picture(3, 2);
        let frame = FrameView::new(3, 2, 12, &pixels);
        let mut fit = Fit::new((3, 2), (3, 2));
        assert!(fit.is_for((3, 2), (3, 2)) && !fit.is_for((3, 2), (2, 3)));
        let out = draw(&mut fit, &frame, (3, 2));
        assert_eq!(out[..3], [0x00_0000, 0x25_0b01, 0x4a_1602]);
    }

    #[test]
    fn a_part_of_a_row_is_like_the_whole() {
        let pixels = picture(50, 40);
        let frame = FrameView::new(50, 40, 200, &pixels);
        for to in [(50, 40), (33, 27), (81, 90)] {
            let mut fit = Fit::new((50, 40), to);
            let all = draw(&mut fit, &frame, to);
            let mut part = vec![0; 10];
            fit.row(&frame, 11, 7..17, &mut part);
            assert_eq!(part, all[(11 * to.0 + 7) as usize..][..10]);
        }
    }

    #[test]
    fn a_change_touches_all_pixels_that_it_changes() {
        let mut pixels = picture(50, 40);
        for to in [(50, 40), (33, 27), (81, 90), (200, 160)] {
            let mut fit = Fit::new((50, 40), to);
            let before = draw(&mut fit, &FrameView::new(50, 40, 200, &pixels), to);
            for (x, y) in (20..23).flat_map(|x| (10..12).map(move |y| (x, y))) {
                pixels[(y * 50 + x) * 4] ^= 0xff;
            }
            let after = draw(&mut fit, &FrameView::new(50, 40, 200, &pixels), to);
            let damage = Bounds { left: 20, top: 10, right: 23, bottom: 12 };
            let place = Place { left: 5, top: 5, width: to.0, height: to.1 };
            let part = touched(damage, (50, 40), place);
            for (n, (before, after)) in before.iter().zip(&after).enumerate() {
                let (x, y) = ((n as u32 % to.0) as i32, (n as u32 / to.0) as i32);
                let inside = (part.left..part.right).contains(&x) && (part.top..part.bottom).contains(&y);
                assert!(inside || before == after, "{to:?}: {x},{y} is not in {part:?}");
            }
        }
    }
}
