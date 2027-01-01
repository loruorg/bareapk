//! What is behind the handle of a phone that is used with swipes. The handle is dark on a light app and light on a dark one.

use super::{Content, Part};
use crate::device::Frame;

/// So many places along the handle are looked at. The middle one in the order of their brightness decides.
const PLACES: usize = 9;

/// Whether the app is light in the middle of a frame. None when a picture of the card is there, because to fetch it takes longer
/// than a picture may take.
pub(super) fn is_light(parts: &[Part], (left, top, right, bottom): Frame) -> Option<bool> {
    let (y, quarter) = ((top + bottom) / 2, (right - left) / 4);
    let first = (left + right - quarter) / 2;
    let places: [i32; PLACES] = std::array::from_fn(|i| first + quarter * i as i32 / (PLACES as i32 - 1));
    // The brightness of each place, and how much of it comes from what is further below.
    let (mut light, mut open) = ([0.0; PLACES], [1.0; PLACES]);
    for part in parts.iter().rev() {
        let (width, height) = (part.size.0 as i32, part.size.1 as i32);
        let covers = |x: i32| (part.x..part.x + width).contains(&x) && (part.y..part.y + height).contains(&y);
        if places.iter().any(|x| covers(*x)) {
            let Content::Memory(picture) = &part.content else { return None };
            let all = picture.look();
            let row =
                (y - part.y) as usize * picture.height as usize / height as usize * picture.width as usize;
            for (i, x) in places.iter().enumerate().filter(|(_, x)| covers(**x)) {
                let at = (row + (x - part.x) as usize * picture.width as usize / width as usize) * 4;
                let Some(&[red, green, blue, alpha]) = all.get(at..at + 4) else { continue };
                // The colors have their alpha in them already.
                let own = 0.2126 * f32::from(red) + 0.7152 * f32::from(green) + 0.0722 * f32::from(blue);
                light[i] += open[i] * part.alpha * own / 255.0;
                open[i] *= 1.0 - part.alpha * f32::from(alpha) / 255.0;
            }
        }
        open.iter_mut().for_each(|open| *open *= 1.0 - part.dim);
    }
    light.sort_unstable_by(f32::total_cmp);
    Some(light[PLACES / 2] > 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::Picture;
    use crate::sheet;

    const FRAME: Frame = (0, 180, 100, 200);

    /// A window of one color over the whole screen of 100 x 200.
    fn window(color: [u8; 4], dim: f32) -> Part {
        let (width, height) = (100, 200);
        let pixels = color.repeat(width as usize * height as usize);
        Part {
            x: 0,
            y: 0,
            size: (width, height),
            alpha: 1.0,
            dim,
            is_secure: false,
            mark: (0, 0),
            content: Content::Memory(sheet::finished(Picture { width, height, pixels })),
        }
    }

    #[test]
    fn the_middle_of_what_is_seen_decides() {
        let (white, black) = ([255; 4], [0, 0, 0, 255]);
        let is_light = |parts: &[Part]| is_light(parts, FRAME);
        assert_eq!(
            (is_light(&[window(white, 0.0)]), is_light(&[window(black, 0.0)])),
            (Some(true), Some(false))
        );
        // Nothing is black, and an empty window shows the one below.
        assert_eq!(
            (is_light(&[]), is_light(&[window(white, 0.0), window([0; 4], 0.0)])),
            (Some(false), Some(true))
        );
        // A dialog darkens what is behind it.
        assert_eq!(is_light(&[window(white, 0.0), window([0; 4], 0.6)]), Some(false));
        // A small window beside the handle changes nothing, and one over most of it does.
        let small = |x: i32| Part { x, size: (40, 200), ..window(black, 0.0) };
        assert_eq!(is_light(&[window(white, 0.0), small(0)]), Some(true));
        assert_eq!(is_light(&[window(white, 0.0), small(30)]), Some(false));
    }
}
