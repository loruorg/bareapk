//! Pictures for hosts that copy pixels into the window at once: a few rows at a time, so no whole picture is in memory for
//! it. Some hosts want all rows together.

use bareapk_control::FrameView;

use super::{
    super::view::Place,
    pixels::{Fit, touched},
};

/// Pixels that are turned into the format of the host at a time.
const STRIP: usize = 64 << 10;

/// The inside of a window. Places are pixels of the window.
pub trait Paint {
    /// Another program puts the window on the screen and can look at it after each copy. All that is new has to come in one.
    const AT_ONCE: bool = false;

    /// Copies rows without gaps: `0x00RRGGBB` for each pixel.
    fn copy(&mut self, at: (u32, u32), size: (u32, u32), pixels: &[u32]) -> Result<(), String>;

    fn black(&mut self, at: (u32, u32), size: (u32, u32)) -> Result<(), String>;
}

pub struct Strips {
    fit: Fit,
    strip: Vec<u32>,
    /// Where the last picture is, and the size of the window then.
    last: Option<(Place, (u32, u32))>,
}

impl Strips {
    pub fn new() -> Self {
        Self { fit: Fit::new((1, 1), (1, 1)), strip: Vec::new(), last: None }
    }

    /// Copies what has changed. After a failure the next picture is copied completely. True when everything in the window is
    /// new.
    pub fn show<P: Paint>(
        &mut self,
        frame: &FrameView<'_>,
        place: Place,
        window: (u32, u32),
        paint: &mut P,
    ) -> Result<bool, String> {
        let (from, to) = ((frame.width, frame.height), (place.width, place.height));
        let same = self.last.take() == Some((place, window)) && self.fit.is_for(from, to);
        let damage = if same {
            frame.damage
        } else {
            self.fit = Fit::new(from, to);
            borders(place, window, paint)?;
            frame.all()
        };
        let part = touched(damage, from, place);
        if !part.is_empty() {
            let columns = part.left as u32..part.right as u32;
            let width = columns.len();
            let all = (part.bottom - part.top) as usize;
            let rows = if P::AT_ONCE { all } else { (STRIP / width).max(1).min(all) };
            self.strip.resize(width * rows, 0);
            for top in (part.top as u32..part.bottom as u32).step_by(rows) {
                let count = rows.min((part.bottom as u32 - top) as usize);
                for (row, y) in self.strip.chunks_exact_mut(width).take(count).zip(top..) {
                    self.fit.row(frame, y, columns.clone(), row);
                }
                let at = (place.left + columns.start, place.top + top);
                paint.copy(at, (width as u32, count as u32), &self.strip[..width * count])?;
            }
        }
        self.last = Some((place, window));
        Ok(!same)
    }

    /// Gives memory back that only the next picture needs.
    pub fn rest(&mut self) {
        self.strip = Vec::new();
    }
}

/// Paints what the picture leaves free.
fn borders(place: Place, (width, height): (u32, u32), paint: &mut impl Paint) -> Result<(), String> {
    let (right, bottom) = (place.left + place.width, place.top + place.height);
    let around = [
        ((0, 0), (width, place.top)),
        ((0, bottom), (width, height.saturating_sub(bottom))),
        ((0, place.top), (place.left, place.height)),
        ((right, place.top), (width.saturating_sub(right), place.height)),
    ];
    around
        .into_iter()
        .filter(|(_, size)| size.0 > 0 && size.1 > 0)
        .try_for_each(|(at, size)| paint.black(at, size))
}

#[cfg(test)]
mod tests {
    use bareapk_control::Bounds;

    use super::*;

    /// A window in memory. Each copy has all rows or only some.
    struct Wall<const AT_ONCE: bool> {
        width: u32,
        pixels: Vec<u32>,
        copied: u32,
        copies: u32,
    }

    impl<const AT_ONCE: bool> Wall<AT_ONCE> {
        fn put(&mut self, at: (u32, u32), size: (u32, u32), color: impl Fn(u32) -> u32) {
            for n in 0..size.0 * size.1 {
                let (x, y) = (at.0 + n % size.0, at.1 + n / size.0);
                assert!(x < self.width);
                self.pixels[(y * self.width + x) as usize] = color(n);
            }
        }
    }

    impl<const AT_ONCE: bool> Paint for Wall<AT_ONCE> {
        const AT_ONCE: bool = AT_ONCE;

        fn copy(&mut self, at: (u32, u32), size: (u32, u32), pixels: &[u32]) -> Result<(), String> {
            self.put(at, size, |n| pixels[n as usize]);
            self.copied += size.0 * size.1;
            self.copies += 1;
            Ok(())
        }

        fn black(&mut self, at: (u32, u32), size: (u32, u32)) -> Result<(), String> {
            self.put(at, size, |_| 0);
            Ok(())
        }
    }

    #[test]
    fn only_changes_are_copied() {
        only_changes::<false>();
        only_changes::<true>();
    }

    fn only_changes<const AT_ONCE: bool>() {
        const LARGE: (u32, u32) = (300, 500);
        let mut wall =
            Wall::<AT_ONCE> { width: 320, pixels: vec![7; 320 * 500], copied: 0, copies: 0 };
        let mut strips = Strips::new();
        let place = Place { left: 10, top: 0, width: LARGE.0, height: LARGE.1 };
        let mut pixels = vec![255; (LARGE.0 * LARGE.1 * 4) as usize];
        let all = FrameView::new(LARGE.0, LARGE.1, LARGE.0 as usize * 4, &pixels);
        strips.show(&all, place, (320, 500), &mut wall).unwrap();
        assert_eq!((wall.copied, wall.pixels[5], wall.pixels[10]), (LARGE.0 * LARGE.1, 0, 0xff_ffff));
        assert!(!wall.pixels.contains(&7));
        assert_eq!(wall.copies == 1, AT_ONCE);
        strips.rest();

        pixels[..4].fill(0);
        let damage = Bounds { left: 0, top: 0, right: 2, bottom: 1 };
        let part = FrameView { damage, ..FrameView::new(LARGE.0, LARGE.1, LARGE.0 as usize * 4, &pixels) };
        wall.copied = 0;
        strips.show(&part, place, (320, 500), &mut wall).unwrap();
        assert_eq!((wall.copied, wall.pixels[10], wall.pixels[11]), (2, 0, 0xff_ffff));

        // The window has changed, so everything is new.
        wall.copied = 0;
        strips.show(&part, Place { left: 0, ..place }, (300, 500), &mut wall).unwrap();
        assert_eq!(wall.copied, LARGE.0 * LARGE.1);
    }
}
