//! RGBA rows of the app as the rows that hosts want, in the same size or another one.

use std::ops::Range;

use bareapk_control::{Bounds, FrameView};

use super::super::view::Place;

/// Fractions of a pixel in weights.
const ONE: u32 = 1 << 8;

/// Source pixels of one target pixel along one axis: the first one, and the weight of each. The weights add up to
/// [`ONE`].
struct Span {
    first: usize,
    weights: Range<usize>,
}

struct Axis {
    spans: Vec<Span>,
    weights: Vec<u32>,
}

/// Turns a picture into the rows of its place in the window: `0x00RRGGBB` for each pixel.
pub struct Fit {
    from: (u32, u32),
    to: (u32, u32),
    axes: Option<(Axis, Axis)>,
    /// Sums of the source rows of one target row.
    sums: Vec<[u32; 3]>,
}

impl Axis {
    /// Smaller pictures take the mean of all pixels below a target pixel, larger ones mix the two nearest.
    fn new(from: u32, to: u32) -> Self {
        let ratio = f64::from(from) / f64::from(to);
        let mut axis = Self { spans: Vec::with_capacity(to as usize), weights: Vec::new() };
        for n in 0..to {
            let middle = (f64::from(n) + 0.5) * ratio;
            let reach = ratio.max(1.0) / 2.0;
            let (start, end) = (middle - reach, middle + reach);
            let first = start.floor().max(0.0) as usize;
            let last = (end.ceil() as usize).clamp(first + 1, (from as usize).max(first + 1));
            let begin = axis.weights.len();
            let mut left = ONE;
            for pixel in first..last {
                let pixel = pixel as f64;
                let covered = (end.min(pixel + 1.0) - start.max(pixel)).max(0.0) / (2.0 * reach);
                let weight = ((covered * f64::from(ONE)).round() as u32).min(left);
                axis.weights.push(weight);
                left -= weight;
            }
            // What rounding and the edge of the picture leave goes to the pixel in the middle.
            let middle = (middle.floor() as usize).clamp(first, last - 1) - first;
            axis.weights[begin + middle] += left;
            axis.spans.push(Span { first, weights: begin..axis.weights.len() });
        }
        axis
    }

    fn at(&self, n: usize) -> (usize, &[u32]) {
        let span = &self.spans[n];
        (span.first, &self.weights[span.weights.clone()])
    }
}

impl Fit {
    pub fn new(from: (u32, u32), to: (u32, u32)) -> Self {
        let axes = (from != to).then(|| (Axis::new(from.0, to.0), Axis::new(from.1, to.1)));
        Self { from, to, axes, sums: Vec::new() }
    }

    pub fn is_for(&self, from: (u32, u32), to: (u32, u32)) -> bool {
        (self.from, self.to) == (from, to)
    }

    /// Writes a part of a target row. `frame` has the size that `new` was told.
    pub fn row(&mut self, frame: &FrameView<'_>, y: u32, columns: Range<u32>, out: &mut [u32]) {
        let source = |y: usize| {
            let start = y * frame.stride;
            frame.pixels[start..start + frame.width as usize * 4].as_chunks::<4>().0
        };
        let columns = columns.start as usize..columns.end as usize;
        let Some((across, down)) = &self.axes else {
            for (to, [r, g, b, _]) in out.iter_mut().zip(&source(y as usize)[columns]) {
                *to = u32::from_be_bytes([0, *r, *g, *b]);
            }
            return;
        };
        let needed = match (columns.start, columns.end.checked_sub(1)) {
            (first, Some(last)) if last >= first => {
                let (end, weights) = across.at(last);
                across.at(first).0..end + weights.len()
            }
            _ => return,
        };
        self.sums.clear();
        self.sums.resize(needed.len(), [0; 3]);
        let (first, weights) = down.at(y as usize);
        for (n, weight) in weights.iter().enumerate().filter(|(_, w)| **w > 0) {
            for (sum, pixel) in self.sums.iter_mut().zip(&source(first + n)[needed.clone()]) {
                sum.iter_mut().zip(pixel).for_each(|(sum, value)| *sum += u32::from(*value) * weight);
            }
        }
        for (to, x) in out.iter_mut().zip(columns) {
            let (first, weights) = across.at(x);
            let mut color = [0; 3];
            for (sum, weight) in self.sums[first - needed.start..].iter().zip(weights) {
                color.iter_mut().zip(sum).for_each(|(color, sum)| *color += sum * weight);
            }
            let [r, g, b] = color.map(|c| ((c + ONE * ONE / 2) / (ONE * ONE)).min(255));
            *to = r << 16 | g << 8 | b;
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
    let along = |at: i32, from: u32, to: u32| f64::from(at) * f64::from(to) / f64::from(from.max(1));
    // A target pixel can also use the neighbours of its own source pixel.
    let near = |at: i32, by: f64, from: u32, to: u32| {
        (along(at, from, to) + by * (along(1, from, to).max(1.0) + 1.0)).clamp(0.0, f64::from(to)) as i32
    };
    Bounds {
        left: near(damage.left, -1.0, from.0, to.0),
        top: near(damage.top, -1.0, from.1, to.1),
        right: near(damage.right, 1.0, from.0, to.0),
        bottom: near(damage.bottom, 1.0, from.1, to.1),
    }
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
    fn one_colour_stays_one_colour() {
        let pixels = [200, 100, 50, 255].repeat(7 * 9);
        let frame = FrameView::new(7, 9, 28, &pixels);
        for to in [(1, 1), (3, 4), (7, 10), (20, 31), (6, 40)] {
            let out = draw(&mut Fit::new((7, 9), to), &frame, to);
            assert!(out.iter().all(|p| *p == 0xc8_6432), "{to:?}: {out:x?}");
        }
    }

    #[test]
    fn half_the_size_takes_the_mean() {
        let pixels: Vec<u8> = [0u8, 100, 200, 100].iter().flat_map(|v| [*v, *v, *v, 255]).collect();
        let frame = FrameView::new(4, 1, 16, &pixels);
        assert_eq!(draw(&mut Fit::new((4, 1), (2, 1)), &frame, (2, 1)), [0x32_3232, 0x96_9696]);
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
