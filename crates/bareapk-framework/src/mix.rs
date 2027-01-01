//! Puts pictures on top of each other. Most of a screen has one picture that hides all others, or a window with a hole in it,
//! so rows are copied or left out where that gives the same.

use std::sync::Arc;

use bareapk_gfx::geom::IRect;
use bareapk_gfx::raster::rows::{Cover, Px, fill_row, over_color, over_row, over_row_alpha, scale_row};

use crate::screen::Picture;
use crate::sheet::{self, Look, Sheet};

const BLACK: Px = [0, 0, 0, 255];
const CLEAR: Px = [0; 4];

/// One picture and its place.
pub(crate) struct Piece {
    pub picture: Arc<Sheet>,
    pub x: i32,
    pub y: i32,
    pub alpha: f32,
    /// How dark everything behind it gets, from 0 to 1.
    pub dim: f32,
    /// The size of a hole in the place of a picture. What the host has behind the screen is seen there.
    pub hole: Option<(u32, u32)>,
}

impl Piece {
    /// `alpha` is how much the picture of the host hides of what lies behind it.
    pub fn hole(x: i32, y: i32, size: (u32, u32), alpha: f32, dim: f32) -> Self {
        Self { picture: Arc::new(Sheet::new(1, 1)), x, y, alpha, dim, hole: Some(size) }
    }

    /// Black in the place of a picture that nobody may take.
    pub fn black(x: i32, y: i32, (width, height): (u32, u32), dim: f32) -> Self {
        let pixels = BLACK.repeat(width as usize * height as usize);
        let picture = sheet::finished(Picture { width, height, pixels });
        Self { picture, x, y, alpha: 1.0, dim, hole: None }
    }

    /// Whether it has exactly the place of the screen.
    pub fn fits(&self, width: u32, height: u32) -> bool {
        self.hole.is_none()
            && (self.x, self.y, self.picture.width, self.picture.height) == (0, 0, width, height)
    }
}

/// Several pictures while nobody draws into them, the lowest first.
pub(crate) struct Stack<'a> {
    layers: Vec<Layer<'a>>,
    width: u32,
    height: u32,
}

struct Layer<'a> {
    piece: &'a Piece,
    look: Look<'a>,
    rows: Arc<Vec<Cover>>,
}

impl Layer<'_> {
    /// What the row `y` of the screen shows, with its first and last column on the screen.
    fn row(&self, y: i32) -> Option<(i32, i32, bool)> {
        if let Some((width, height)) = self.piece.hole {
            let is_there = (self.piece.y..self.piece.y.saturating_add(height as i32)).contains(&y);
            return is_there.then(|| (self.piece.x, self.piece.x.saturating_add(width as i32), true));
        }
        let row = self.rows.get(usize::try_from(y.checked_sub(self.piece.y)?).ok()?)?;
        let at = |x: u32| self.piece.x.saturating_add(x as i32);
        (row.from < row.to && self.piece.alpha > 0.0).then(|| (at(row.from), at(row.to), row.opaque))
    }

    /// Whether nothing behind it can be seen in a part of a row.
    fn hides(&self, y: i32, left: i32, right: i32) -> bool {
        self.piece.alpha >= 1.0
            && self.row(y).is_some_and(|(from, to, opaque)| opaque && from <= left && to >= right)
    }

    /// Puts a part of a row that nothing shines through into a row of the screen.
    fn copy(&self, to: &mut [Px], y: i32, from: i32, end: i32) {
        match self.piece.hole {
            Some(_) => fill_row(to, CLEAR),
            None => to.copy_from_slice(self.pixels(y, from, end)),
        }
    }

    /// The pixels of a row of the screen from one column on to another one, both inside of the picture.
    fn pixels(&self, y: i32, from: i32, to: i32) -> &[Px] {
        let width = self.piece.picture.width as usize;
        let row = &self.look.as_chunks::<4>().0[(y - self.piece.y) as usize * width..][..width];
        &row[(from - self.piece.x) as usize..(to - self.piece.x) as usize]
    }
}

impl<'a> Stack<'a> {
    pub fn new(pieces: &'a [Piece], width: u32, height: u32) -> Stack<'a> {
        let layer = |piece: &'a Piece| {
            let look = piece.picture.look();
            let rows = piece.picture.covers(&look);
            Layer { piece, look, rows }
        };
        Stack { layers: pieces.iter().map(layer).collect(), width, height }
    }

    /// The pixels of the one picture that the screen shows, when it has the size of the screen and nothing is mixed with it.
    pub fn alone(&self) -> Option<&[u8]> {
        let (width, height) = (self.width as i32, self.height as i32);
        for layer in self.layers.iter().rev() {
            if (0..height).all(|y| layer.hides(y, 0, width)) {
                return layer.piece.fits(self.width, self.height).then_some(&*layer.look);
            }
            if layer.piece.dim > 0.0 || (0..height).any(|y| layer.row(y).is_some()) {
                return None;
            }
        }
        None
    }

    /// Mixes the pictures inside of a part of the screen, which has to lie on it. `to` has the pixels of the whole screen.
    pub fn mix(&self, to: &mut [u8], part: IRect) {
        if part.is_empty() {
            return;
        }
        let columns = part.left as usize..part.right as usize;
        let rows = to.as_chunks_mut::<4>().0.chunks_exact_mut(self.width as usize);
        for (y, row) in (0..).zip(rows).take(part.bottom as usize).skip(part.top as usize) {
            self.mix_row(&mut row[columns.clone()], y, part.left);
        }
    }

    /// Mixes the pixels of a row from the column `left` on.
    fn mix_row(&self, to: &mut [Px], y: i32, left: i32) {
        let right = left + to.len() as i32;
        let mut above = &self.layers[..];
        if let Some(lowest) = above.iter().rposition(|l| l.hides(y, left, right)) {
            above[lowest].copy(to, y, left, right);
            above = &above[lowest + 1..];
        } else {
            // Black, as a screen without a picture.
            fill_row(to, BLACK);
        }
        for layer in above {
            let part = |of: f32| (of.clamp(0.0, 1.0) * 255.0).round() as u8;
            let Piece { alpha, dim, .. } = *layer.piece;
            if dim > 0.0 {
                over_color(to, [0, 0, 0, part(dim)]);
            }
            let Some((from, end, opaque)) = layer.row(y) else { continue };
            let (from, end) = (from.max(left), end.min(right));
            if from >= end {
                continue;
            }
            let to = &mut to[(from - left) as usize..(end - left) as usize];
            if opaque && alpha >= 1.0 {
                layer.copy(to, y, from, end);
                continue;
            }
            if layer.piece.hole.is_some() {
                // The host lies below everything, so it shines through as much as is taken away here.
                scale_row(to, 255 - part(alpha));
                continue;
            }
            let pixels = layer.pixels(y, from, end);
            if alpha < 1.0 {
                over_row_alpha(to, pixels, part(alpha));
            } else {
                over_row(to, pixels);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Picture;
    use crate::sheet::finished;

    fn piece(size: (u32, u32), pixels: Vec<Px>, at: (i32, i32), alpha: f32, dim: f32) -> Piece {
        let picture = Picture { width: size.0, height: size.1, pixels: pixels.into_flattened() };
        Piece { picture: finished(picture), x: at.0, y: at.1, alpha, dim, hole: None }
    }

    fn block(width: u32, color: Px, at: (i32, i32), alpha: f32, dim: f32) -> Piece {
        piece((width, width), vec![color; (width * width) as usize], at, alpha, dim)
    }

    #[test]
    fn puts_pictures_on_top_of_each_other() {
        let white = block(4, [255; 4], (0, 0), 1.0, 0.0);
        let red = block(2, [255, 0, 0, 255], (3, -1), 1.0, 0.5);
        let half = block(1, [0, 0, 128, 128], (0, 3), 1.0, 0.0);
        let pieces = [white, red, half];
        let stack = Stack::new(&pieces, 4, 4);
        let mut whole = vec![0; 4 * 4 * 4];
        stack.mix(&mut whole, IRect::new(0, 0, 4, 4));
        let at = |x: usize, y: usize| <[u8; 4]>::try_from(&whole[(y * 4 + x) * 4..][..4]).unwrap();
        assert_eq!(at(0, 0), [127, 127, 127, 255]);
        assert_eq!(at(3, 0), [255, 0, 0, 255]);
        assert_eq!(at(3, 1), [127, 127, 127, 255]);
        let mixed = at(0, 3);
        assert!(mixed[0].abs_diff(63) < 3 && mixed[2].abs_diff(191) < 3 && mixed[3] > 252, "{mixed:?}");
        // A part comes out the same, and nothing else changes.
        let mut to = vec![7; 4 * 4 * 4];
        stack.mix(&mut to, IRect::new(1, 1, 4, 3));
        for (n, (new, all)) in to.as_chunks::<4>().0.iter().zip(whole.as_chunks::<4>().0).enumerate() {
            let inside = (1..4).contains(&(n % 4)) && (1..3).contains(&(n / 4));
            assert_eq!(new, if inside { all } else { &[7; 4] }, "pixel {n}");
        }
    }

    #[test]
    fn rows_are_mixed_like_single_pixels() {
        const SIDE: u32 = 90;
        let mut state = 1u32;
        let mut next = move |most: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 16) % most
        };
        for round in 0..60 {
            let mut pieces = Vec::new();
            for _ in 0..1 + next(4) {
                // Runs of opaque, empty and mixed pixels, and some rows of one kind.
                let (width, height) = (1 + next(120), 1 + next(120));
                let mut pixels: Vec<Px> = Vec::new();
                while pixels.len() < (width * height) as usize {
                    let (kind, run) =
                        (next(3), if next(2) == 0 { 1 + next(60) } else { width * (1 + next(9)) });
                    for _ in 0..run {
                        let alpha = [0, 255, next(256)][kind as usize];
                        let mut color = || (next(256) * alpha / 255) as u8;
                        pixels.push([color(), color(), color(), alpha as u8]);
                    }
                }
                pixels.truncate((width * height) as usize);
                let place = (next(80) as i32 - 40, next(80) as i32 - 40);
                let (alpha, dim) =
                    ([1.0, 1.0, 0.4, 0.0][next(4) as usize], [0.0, 0.0, 0.3][next(3) as usize]);
                pieces.push(piece((width, height), pixels, place, alpha, dim));
            }
            let mut to = vec![0u8; (SIDE * SIDE * 4) as usize];
            Stack::new(&pieces, SIDE, SIDE).mix(&mut to, IRect::new(0, 0, SIDE as i32, SIDE as i32));
            for (n, got) in to.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (n as i32 % SIDE as i32, n as i32 / SIDE as i32);
                let mut one = [BLACK];
                for p in &pieces {
                    over_color(&mut one, [0, 0, 0, (p.dim * 255.0).round() as u8]);
                    let (px, py) = (x - p.x, y - p.y);
                    let (width, height) = (p.picture.width as i32, p.picture.height as i32);
                    if (0..width).contains(&px) && (0..height).contains(&py) {
                        let at = (py * width + px) as usize;
                        let pixel = p.picture.look().as_chunks::<4>().0[at];
                        over_row_alpha(&mut one, &[pixel], (p.alpha * 255.0).round() as u8);
                    }
                }
                assert_eq!(*got, one[0], "round {round}, {x},{y}");
            }
        }
    }

    #[test]
    fn a_picture_outside_changes_nothing() {
        let pieces = [block(2, [9; 4], (5, 5), 1.0, 0.0), block(2, [9; 4], (-7, 0), 1.0, 0.0)];
        let mut to = vec![3; 16];
        let stack = Stack::new(&pieces, 2, 2);
        stack.mix(&mut to, IRect::new(0, 0, 2, 2));
        assert_eq!(to, BLACK.repeat(4));
        assert!(stack.alone().is_none());
    }

    #[test]
    fn one_picture_that_hides_all_others_needs_no_mixture() {
        let alone = |pieces: &[Piece]| Stack::new(pieces, 4, 4).alone().map(<[u8]>::to_vec);
        let below = || block(4, [5, 5, 5, 255], (0, 0), 1.0, 0.0);
        let window = |color: Px, alpha: f32, dim: f32| block(4, color, (0, 0), alpha, dim);
        let clear = [0; 4];
        let game = [5, 5, 5, 255].repeat(16);
        // A window with a hole for the picture of a game, and one that has gone.
        assert_eq!(alone(&[below(), window(clear, 1.0, 0.0)]), Some(game.clone()));
        assert_eq!(alone(&[below(), window([9; 4], 0.0, 0.0)]), Some(game.clone()));
        // Nobody sees what lies behind it, also when it makes that darker.
        assert_eq!(alone(&[window([9; 4], 1.0, 0.0), window([5, 5, 5, 255], 1.0, 0.7)]), Some(game));
        assert_eq!(alone(&[below(), window(clear, 1.0, 0.2)]), None);
        assert_eq!(alone(&[below(), window([0, 0, 0, 9], 1.0, 0.0)]), None);
        assert_eq!(alone(&[below(), block(1, [255; 4], (3, 3), 1.0, 0.0)]), None);
        // The right pixels, but rows of another length.
        assert_eq!(alone(&[block(6, [5, 5, 5, 255], (-1, -1), 1.0, 0.0)]), None);
    }

    #[test]
    fn a_hole_lets_through_what_the_host_has() {
        const WHITE: Px = [255; 4];
        // A window over the whole row with a hole of its own, and a button above it.
        let window = piece((6, 1), vec![WHITE, CLEAR, CLEAR, CLEAR, CLEAR, WHITE], (0, 0), 1.0, 0.0);
        let pieces = [
            block(6, [9, 9, 9, 255], (0, 0), 1.0, 0.0),
            Piece::hole(1, 0, (4, 1), 1.0, 0.0),
            window,
            block(1, [7, 7, 7, 255], (2, 0), 1.0, 0.0),
        ];
        let stack = Stack::new(&pieces, 6, 1);
        assert!(stack.alone().is_none());
        let mut row = vec![1; 24];
        stack.mix(&mut row, IRect::new(0, 0, 6, 1));
        assert_eq!(row.as_chunks::<4>().0, [WHITE, CLEAR, [7, 7, 7, 255], CLEAR, CLEAR, WHITE]);
        // A picture that fades lets what is behind it stay as much as it goes.
        let pieces = [block(2, [200, 100, 0, 255], (0, 0), 1.0, 0.0), Piece::hole(0, 0, (1, 2), 0.6, 0.0)];
        let mut row = vec![1; 8];
        Stack::new(&pieces, 2, 1).mix(&mut row, IRect::new(0, 0, 2, 1));
        assert_eq!(row.as_chunks::<4>().0, [[80, 40, 0, 102], [200, 100, 0, 255]]);
    }
}
