//! Rows of premultiplied RGBA bytes, for those who put finished pictures on top of each other.

pub use super::blit::{Px, fill_row, over_color, over_row, over_row_alpha, scale_row};
use super::simd::kernels;

/// The part of a row that shows something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cover {
    /// The first pixel that is not empty, and the one after the last. Both are the same in an empty row.
    pub from: u32,
    pub to: u32,
    /// Nothing shines through between both.
    pub opaque: bool,
}

/// Pixels that are looked at together.
const GROUP: usize = 32;

pub fn cover(row: &[Px]) -> Cover {
    let n = row.len() as u32;
    let is_opaque = |every: u32| every >> 24 == 255;
    let (every, some) = every_and_some(row);
    if some == 0 {
        return Cover::default();
    }
    if is_opaque(every) {
        return Cover { from: 0, to: n, opaque: true };
    }
    let shows = |p: &Px| *p != [0; 4];
    let is_empty = |group: &&[Px]| every_and_some(group).1 == 0;
    let skipped = row.chunks(GROUP).take_while(is_empty).count() * GROUP;
    let from = skipped + row[skipped..].iter().position(shows).unwrap_or(0);
    let behind = row.rchunks(GROUP).take_while(is_empty).count() * GROUP;
    let to = row[..row.len() - behind].iter().rposition(shows).map_or(from, |last| last + 1);
    let opaque = is_opaque(every_and_some(&row[from..to]).0);
    Cover { from: from as u32, to: to as u32, opaque }
}

kernels! {
    /// The bits that all pixels have, and those that at least one has. Alpha is in the highest ones.
    fn every_and_some(row: &[Px]) -> (u32, u32) {
        let (mut every, mut some) = (u32::MAX, 0);
        for p in row {
            let p = u32::from_le_bytes(*p);
            every &= p;
            some |= p;
        }
        (every, some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_know_what_they_show() {
        let (clear, half, full) = ([0u8; 4], [9, 9, 9, 128], [1, 2, 3, 255]);
        let row = |parts: &[(usize, Px)]| -> Vec<Px> {
            parts.iter().flat_map(|(n, p)| std::iter::repeat_n(*p, *n)).collect()
        };
        let of = |parts: &[(usize, Px)]| {
            let c = cover(&row(parts));
            (c.from, c.to, c.opaque)
        };
        assert_eq!(of(&[]), (0, 0, false));
        assert_eq!(of(&[(100, clear)]), (0, 0, false));
        assert_eq!(of(&[(100, full)]), (0, 100, true));
        assert_eq!(of(&[(70, clear), (3, full), (200, clear)]), (70, 73, true));
        assert_eq!(of(&[(1, half), (70, full)]), (0, 71, false));
        assert_eq!(of(&[(33, clear), (1, half), (32, clear), (40, full), (1, clear)]), (33, 106, false));
        // A colour without alpha adds light, so it counts.
        assert_eq!(of(&[(5, clear), (1, [7, 0, 0, 0])]), (5, 6, false));
    }
}
