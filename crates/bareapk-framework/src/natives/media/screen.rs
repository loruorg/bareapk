//! Decoded pictures on a surface.

use std::sync::Arc;

use bareapk_media::codec::Picture as Decoded;
use bareapk_media::player::Show;

use crate::natives::view::surface::{Frame, Target};
use crate::screen::Picture;

/// Turns a picture to the right by quarters.
fn turn(from: Picture, degrees: u32) -> Picture {
    let (w, h) = (from.width as usize, from.height as usize);
    let (width, height) = if degrees % 180 == 90 { (h, w) } else { (w, h) };
    let pixels = from.pixels.as_chunks::<4>().0;
    let place = |x: usize, y: usize| match degrees {
        90 => (y, h - 1 - x),
        180 => (w - 1 - x, h - 1 - y),
        270 => (w - 1 - y, x),
        _ => (x, y),
    };
    let mut out = Vec::with_capacity(from.pixels.len());
    for y in 0..height {
        for x in 0..width {
            let (a, b) = place(x, y);
            out.extend(pixels[b * w + a]);
        }
    }
    Picture { width: width as u32, height: height as u32, pixels: out }
}

pub(crate) fn to_picture(p: &Decoded, degrees: u32) -> Picture {
    let mut pixels = vec![0; p.width * p.height * 4];
    p.to_rgba(&mut pixels, p.width * 4);
    let picture = Picture { width: p.width as u32, height: p.height as u32, pixels };
    if degrees == 0 { picture } else { turn(picture, degrees) }
}

/// A function that shows pictures on a surface, over its whole size.
pub(crate) fn show_on(target: Target, degrees: u32) -> Show {
    let target = target.for_film();
    Arc::new(move |p, time| match target.taker() {
        Some(taker) => taker(Frame::Decoded(p, time)),
        None if degrees == 0 => target.at(time).present_rows(p),
        None => target.at(time).present_scaled(to_picture(&p, degrees)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarters_go_to_the_right() {
        let pixel = |n: u8| [n, 0, 0, 255];
        let from = || Picture { width: 3, height: 2, pixels: (1..=6).flat_map(pixel).collect() };
        let red = |p: Picture| (p.width, p.height, p.pixels.chunks(4).map(|c| c[0]).collect::<Vec<_>>());
        assert_eq!(red(turn(from(), 90)), (2, 3, vec![4, 1, 5, 2, 6, 3]));
        assert_eq!(red(turn(from(), 180)), (3, 2, vec![6, 5, 4, 3, 2, 1]));
        assert_eq!(red(turn(from(), 270)), (2, 3, vec![3, 6, 2, 5, 1, 4]));
    }
}
