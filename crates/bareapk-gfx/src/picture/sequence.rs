//! The head of an HEVC sequence (`seq_parameter_set_rbsp` of H.265), as far as the numbers that say how light and colours
//! are coded.

use super::isobmff::Coding;

struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<bool> {
        let byte = self.bytes.get(self.at / 8)?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Some(bit == 1)
    }

    fn number(&mut self, bits: usize) -> Option<u32> {
        (0..bits).try_fold(0, |v, _| Some(v << 1 | u32::from(self.bit()?)))
    }

    fn skip(&mut self, bits: usize) {
        self.at += bits;
    }

    /// A number with as many bits as it needs, `ue(v)`. Signed ones have the same length.
    fn long(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.number(zeros)?)
    }

    fn skip_long(&mut self, count: u32) -> Option<()> {
        (0..count).try_for_each(|_| self.long().map(|_| ()))
    }
}

fn skip_profile(r: &mut Bits<'_>, layers: usize) -> Option<()> {
    const PROFILE: usize = 88;
    const LEVEL: usize = 8;
    r.skip(PROFILE + LEVEL);
    let mut sizes = Vec::new();
    for _ in 0..layers {
        sizes.push(if r.bit()? { PROFILE } else { 0 } + if r.bit()? { LEVEL } else { 0 });
    }
    if layers > 0 {
        r.skip(2 * (8 - layers));
    }
    r.skip(sizes.iter().sum());
    Some(())
}

fn skip_scaling(r: &mut Bits<'_>) -> Option<()> {
    for size in 0..4 {
        for _ in 0..if size == 3 { 2 } else { 6 } {
            if r.bit()? {
                let count = 64.min(1 << (4 + (size << 1)));
                r.skip_long(count + u32::from(size > 1))?;
            } else {
                r.long()?;
            }
        }
    }
    Some(())
}

/// Skips the lists of frames that frames refer to.
fn skip_references(r: &mut Bits<'_>) -> Option<()> {
    const MOST: u32 = 64;
    let count = r.long().filter(|n| *n <= MOST)?;
    let mut last = 0;
    for i in 0..count {
        if i > 0 && r.bit()? {
            r.skip(1);
            r.long()?;
            let mut used = 0;
            for _ in 0..=last {
                used += u32::from(r.bit()? || r.bit()?);
            }
            last = used;
        } else {
            last = r.long()?.checked_add(r.long()?).filter(|n| *n <= MOST)?;
            for _ in 0..last {
                r.long()?;
                r.skip(1);
            }
        }
    }
    Some(())
}

/// Reads a unit with the head of a sequence. `None` when it says nothing about colours.
pub(super) fn coding(unit: &[u8]) -> Option<Coding> {
    const HEAD: u8 = 33;
    if unit.first()? >> 1 & 0x3f != HEAD {
        return None;
    }
    // Two zeros in a row are followed by a three that does not count.
    let mut bytes = Vec::with_capacity(unit.len());
    for b in unit.get(2..)? {
        if !(*b == 3 && bytes.ends_with(&[0, 0])) {
            bytes.push(*b);
        }
    }
    let r = &mut Bits { bytes: &bytes, at: 4 };
    let layers = r.number(3)? as usize;
    r.skip(1);
    skip_profile(r, layers)?;
    r.long()?;
    if r.long()? == 3 {
        r.skip(1);
    }
    r.skip_long(2)?;
    if r.bit()? {
        r.skip_long(4)?;
    }
    r.skip_long(2)?;
    let order_bits = r.long()? as usize + 4;
    let each_layer = r.bit()?;
    r.skip_long(3 * if each_layer { layers as u32 + 1 } else { 1 })?;
    r.skip_long(6)?;
    if r.bit()? && r.bit()? {
        skip_scaling(r)?;
    }
    r.skip(2);
    if r.bit()? {
        r.skip(8);
        r.skip_long(2)?;
        r.skip(1);
    }
    skip_references(r)?;
    if r.bit()? {
        let count = r.long()? as usize;
        r.skip(count.min(64) * (order_bits + 1));
    }
    r.skip(2);
    let has_more = r.bit()?;
    if !has_more {
        return None;
    }
    if r.bit()? && r.number(8)? == 255 {
        r.skip(32);
    }
    if r.bit()? {
        r.skip(1);
    }
    if !r.bit()? {
        return None;
    }
    r.skip(3);
    let full = r.bit()?;
    const UNKNOWN: u16 = 2;
    let matrix = if r.bit()? {
        r.skip(16);
        r.number(8)? as u16
    } else {
        UNKNOWN
    };
    Some(Coding { matrix, full })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_numbers() {
        // 1, 010, 011, 00100 and 00111 are 0, 1, 2, 3 and 6.
        let mut r = Bits { bytes: &[0b1010_0110, 0b0100_0011, 0b1000_0000], at: 0 };
        assert_eq!([r.long(), r.long(), r.long(), r.long(), r.long()], [0, 1, 2, 3, 6].map(Some));
        assert_eq!(Bits { bytes: &[0, 0], at: 0 }.long(), None);
        assert_eq!(coding(&[0x42, 1, 1]), None);
    }
}
