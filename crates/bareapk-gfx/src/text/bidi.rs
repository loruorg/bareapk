//! Text that runs in two directions.

use std::ops::Range;

use unicode_bidi::{Level, utf16::BidiInfo};

/// `Paint.BIDI_*`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Bidi {
    #[default]
    Ltr,
    Rtl,
    /// The first strong letter decides. Without one it is left to right.
    DefaultLtr,
    DefaultRtl,
    /// Everything runs one way, whatever the letters are.
    ForceLtr,
    ForceRtl,
}

impl Bidi {
    pub fn from_index(i: u32) -> Option<Bidi> {
        use Bidi::*;
        [Ltr, Rtl, DefaultLtr, DefaultRtl, ForceLtr, ForceRtl].get(i as usize).copied()
    }
}

/// A part that runs one way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectionRun {
    pub range: Range<usize>,
    pub rtl: bool,
}

/// Units that can only be in text without letters from right to left.
fn is_plain(text: &[u16]) -> bool {
    text.iter().all(|c| {
        !matches!(
            c,
            0x590..=0x8ff | 0x200f | 0x202a..=0x202e | 0x2066..=0x2069 | 0xfb1d..=0xfdff | 0xfe70..=0xfeff
                | 0xd802 | 0xd803 | 0xd83a | 0xd83b
        )
    })
}

/// The runs of `range` from left to right on the screen. All of `text` decides on the directions.
pub fn runs(text: &[u16], range: Range<usize>, bidi: Bidi) -> Vec<DirectionRun> {
    let one = |rtl| vec![DirectionRun { range: range.clone(), rtl }];
    let base = match bidi {
        Bidi::ForceLtr => return one(false),
        Bidi::ForceRtl => return one(true),
        Bidi::Ltr => Some(Level::ltr()),
        Bidi::Rtl => Some(Level::rtl()),
        Bidi::DefaultLtr | Bidi::DefaultRtl => None,
    };
    if matches!(bidi, Bidi::Ltr | Bidi::DefaultLtr) && is_plain(text) {
        return one(false);
    }
    if text.is_empty() {
        return one(matches!(bidi, Bidi::Rtl | Bidi::DefaultRtl));
    }
    let mut base = base;
    if bidi == Bidi::DefaultRtl && !has_strong(text) {
        base = Some(Level::rtl());
    }
    let info = BidiInfo::new(text, base);
    let mut levels: Vec<Level> = Vec::with_capacity(text.len());
    for p in &info.paragraphs {
        levels.extend_from_slice(&info.reordered_levels(p, p.range.clone())[p.range.clone()]);
    }
    levels.resize(text.len(), info.paragraphs.last().map_or(Level::ltr(), |p| p.level));
    // Runs in the order of the text, then turned around from the highest level down.
    let mut list: Vec<(Range<usize>, u8)> = Vec::new();
    for (i, l) in levels.iter().enumerate() {
        match list.last_mut() {
            Some((r, level)) if *level == l.number() => r.end = i + 1,
            _ => list.push((i..i + 1, l.number())),
        }
    }
    let highest = list.iter().map(|r| r.1).max().unwrap_or(0);
    let lowest_odd = list.iter().map(|r| r.1).filter(|l| l % 2 == 1).min().unwrap_or(u8::MAX);
    for level in (lowest_odd..=highest).rev() {
        let mut i = 0;
        while i < list.len() {
            let n = list[i..].iter().take_while(|r| r.1 >= level).count();
            list[i..i + n].reverse();
            i += n.max(1);
        }
    }
    if let [(_, level)] = list[..] {
        return one(level % 2 == 1);
    }
    list.into_iter()
        .map(|(r, level)| DirectionRun {
            range: r.start.max(range.start)..r.end.min(range.end),
            rtl: level % 2 == 1,
        })
        .filter(|r| r.range.start < r.range.end)
        .collect()
}

fn has_strong(text: &[u16]) -> bool {
    use unicode_bidi::BidiClass;
    let mut i = 0;
    while i < text.len() {
        let (c, n) = super::unicode::char_at(text, i);
        let class = char::from_u32(c).map(unicode_bidi::bidi_class);
        if matches!(class, Some(BidiClass::L | BidiClass::R | BidiClass::AL)) {
            return true;
        }
        i += n;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(text: &str, bidi: Bidi) -> Vec<(Range<usize>, bool)> {
        let t: Vec<u16> = text.encode_utf16().collect();
        runs(&t, 0..t.len(), bidi).into_iter().map(|r| (r.range, r.rtl)).collect()
    }

    #[test]
    fn mixed_text() {
        assert_eq!(show("abc", Bidi::DefaultLtr), [(0..3, false)]);
        assert_eq!(show("ab גד ef", Bidi::Ltr), [(0..3, false), (3..5, true), (5..8, false)]);
        assert_eq!(show("ab גד ef", Bidi::Rtl), [(6..8, false), (2..6, true), (0..2, false)]);
        assert_eq!(show("גד 12", Bidi::DefaultLtr), [(3..5, false), (0..3, true)]);
        assert_eq!(show("ab גד", Bidi::ForceRtl), [(0..5, true)]);
        assert_eq!(show("..", Bidi::DefaultRtl), [(0..2, true)]);
        assert_eq!(show("", Bidi::Rtl), [(0..0, true)]);
    }

    #[test]
    fn a_part_keeps_its_directions() {
        let t: Vec<u16> = "ab גד ef".encode_utf16().collect();
        let r = runs(&t, 4..7, Bidi::Ltr);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], DirectionRun { range: 4..5, rtl: true });
        assert_eq!(r[1], DirectionRun { range: 5..7, rtl: false });
    }
}
