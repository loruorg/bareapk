//! Places between letters: where a cursor may stand and how far it is from the start.

use icu_properties::props::{CanonicalCombiningClass, GeneralCategory, GraphemeClusterBreak as G};

use super::unicode::{
    category, char_at, char_before, combining_class, grapheme_break, is_high_surrogate, is_low_surrogate,
    is_pictographic,
};

/// `Paint.CURSOR_*`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorMove {
    After,
    AtOrAfter,
    Before,
    AtOrBefore,
    At,
}

/// The property of a character with the changes of Android: signs without a width stay with their neighbour.
fn class(c: u32) -> G {
    match c {
        0xad
        | 0x61c
        | 0x180e
        | 0x200b
        | 0x200e
        | 0x200f
        | 0x202a..=0x202e
        | 0x2060..=0x206f
        | 0xfeff
        | 0xe0000..=0xe007f => G::Extend,
        0xe33 => G::Other,
        _ => grapheme_break(c),
    }
}

/// Signs that remove the vowel of a consonant but do not join it with the next one.
fn is_pure_killer(c: u32) -> bool {
    matches!(
        c,
        0xe3a
            | 0xe4e
            | 0xf84
            | 0x103a
            | 0x1714
            | 0x1734
            | 0x17d1
            | 0x1baa
            | 0x1bf2
            | 0x1bf3
            | 0xa806
            | 0xa953
            | 0xabed
            | 0x11134
            | 0x112ea
            | 0x1172b
    )
}

/// Whether a cursor may stand at `offset`. `advances` belong to `start..start + count`.
pub fn is_break(advances: Option<&[f32]>, text: &[u16], start: usize, count: usize, offset: usize) -> bool {
    let end = start + count;
    if offset <= start || offset >= end {
        return true;
    }
    if is_low_surrogate(text[offset]) {
        return !is_high_surrogate(text[offset - 1]);
    }
    let part = &text[..end];
    let (c1, n1) = char_before(&part[start..], offset - start);
    let (c2, _) = char_at(part, offset);
    let back = offset - n1;
    let (p1, p2) = (class(c1), class(c2));
    if p1 == G::CR && p2 == G::LF {
        return false;
    }
    let control = |p| p == G::Control || p == G::CR || p == G::LF;
    if control(p1) || control(p2) {
        return true;
    }
    // Korean syllables.
    if p1 == G::L && (p2 == G::L || p2 == G::V || p2 == G::LV || p2 == G::LVT) {
        return false;
    }
    if (p1 == G::LV || p1 == G::V) && (p2 == G::V || p2 == G::T) {
        return false;
    }
    if (p1 == G::LVT || p1 == G::T) && p2 == G::T {
        return false;
    }
    // A character that the font gave a width of its own stands alone.
    if advances.is_some_and(|a| a[offset - start] != 0.0) {
        return true;
    }
    if p2 == G::Extend || p2 == G::ZWJ || p2 == G::SpacingMark || p1 == G::Prepend {
        return false;
    }
    if back > start && p1 == G::ZWJ && is_pictographic(c2) {
        let mut at = back;
        let mut c0;
        loop {
            let (c, n) = char_before(&part[start..], at - start);
            c0 = c;
            at -= n;
            if class(c) != G::Extend || at <= start {
                break;
            }
        }
        if is_pictographic(c0) {
            return false;
        }
    }
    if p1 == G::RegionalIndicator && p2 == G::RegionalIndicator {
        if advances.is_some() {
            return false;
        }
        // Flags are pairs, counted from the first one.
        let barrier = start.max(back.saturating_sub(1000));
        let mut at = back;
        while at > barrier {
            let (c, n) = char_before(&part[barrier..], at - barrier);
            if class(c) != G::RegionalIndicator {
                break;
            }
            at -= n;
        }
        return (offset - at).is_multiple_of(4);
    }
    // Joined consonants of Indian scripts.
    !(combining_class(c1) == CanonicalCombiningClass::Virama
        && !is_pure_killer(c1)
        && category(c2) == GeneralCategory::OtherLetter)
}

/// Moves a cursor. `None` when `At` is asked for a place where none may stand.
pub fn move_cursor(
    advances: Option<&[f32]>,
    text: &[u16],
    start: usize,
    count: usize,
    offset: usize,
    how: CursorMove,
) -> Option<usize> {
    let ok = |o: usize| is_break(advances, text, start, count, o);
    let mut o = offset;
    match how {
        CursorMove::At => return ok(o).then_some(o),
        CursorMove::After | CursorMove::AtOrAfter => {
            if how == CursorMove::After && o < start + count {
                o += 1;
            }
            while !ok(o) {
                o += 1;
            }
        }
        CursorMove::Before | CursorMove::AtOrBefore => {
            if how == CursorMove::Before && o > start {
                o -= 1;
            }
            while !ok(o) {
                o -= 1;
            }
        }
    }
    Some(o)
}

fn is_control(c: u16) -> bool {
    matches!(c, 0..=0x1f | 0x61c | 0x200e | 0x200f | 0x202a..=0x202e | 0x2066..=0x2069)
}

/// The width from `start` to `offset`. `advances` belong to the text from `base` on. Inside of a cluster, such as a
/// ligature, the width is divided evenly.
fn advance_from(
    advances: &[f32],
    text: &[u16],
    base: usize,
    start: usize,
    count: usize,
    offset: usize,
) -> f32 {
    let end = start + count;
    let mut sum = 0.0;
    let mut cluster = start;
    let mut width = 0.0;
    for i in start..offset {
        let a = advances[i - base];
        if a != 0.0 {
            sum += a;
            cluster = i;
            width = a;
        }
    }
    if offset < end && !is_control(text[offset]) && advances[offset - base] == 0.0 {
        let next =
            (offset + 1..end).find(|i| advances[*i - base] != 0.0 || is_control(text[*i])).unwrap_or(end);
        let (mut all, mut after) = (0, 0);
        for i in cluster..next {
            if is_break(Some(&advances[start - base..]), text, start, count, i) {
                all += 1;
                after += usize::from(i >= offset);
            }
        }
        if all > 0 {
            sum -= width * after as f32 / all as f32;
        }
    }
    sum
}

/// `Paint.getRunAdvance`: the width from `start` to `offset`.
pub fn advance_to(advances: &[f32], text: &[u16], start: usize, count: usize, offset: usize) -> f32 {
    advance_from(advances, text, start, start, count, offset)
}

/// Divides the width of each cluster between the places where a cursor may stand.
pub fn distribute(advances: &mut [f32], text: &[u16], start: usize, count: usize) {
    let end = start + count;
    let mut first = start;
    while first < end {
        let width = advances[first - start];
        let next =
            (first + 1..end).find(|i| advances[*i - start] != 0.0 || is_control(text[*i])).unwrap_or(end);
        let places = |a: &[f32]| (first..next).filter(|i| is_break(Some(a), text, start, count, *i)).count();
        let n = places(advances);
        if n > 1 {
            for i in first..next {
                if is_break(Some(advances), text, start, count, i) {
                    advances[i - start] = width / n as f32;
                }
            }
        }
        first = next;
    }
}

/// `Paint.getOffsetForAdvance`: the place that is nearest to a distance from the start.
pub fn offset_for(advances: &[f32], text: &[u16], start: usize, count: usize, advance: f32) -> usize {
    let end = start + count;
    let ok = |o: usize| is_break(Some(advances), text, start, count, o);
    let (mut x, mut x_cluster, mut x_search) = (0.0, 0.0, 0.0);
    let (mut cluster, mut search) = (start, start);
    for i in start..end {
        if ok(i) {
            search = cluster;
            x_search = x_cluster;
        }
        let w = advances[i - start];
        if w != 0.0 {
            cluster = i;
            x_cluster = x;
            x += w;
            if x > advance {
                break;
            }
        }
    }
    let mut best = search;
    let mut nearest = f32::MAX;
    // Android counts from the start of the search with the full length, so the sum is the same here.
    let rest = count.saturating_sub(search);
    for i in search..=end {
        if ok(i) {
            let d =
                advance_from(advances, text, start, search, rest.max(end - search), i) + x_search - advance;
            if d.abs() < nearest {
                nearest = d.abs();
                best = i;
            }
            if d >= 0.0 {
                break;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(s: &str) -> Vec<usize> {
        let t: Vec<u16> = s.encode_utf16().collect();
        (0..=t.len()).filter(|i| is_break(None, &t, 0, t.len(), *i)).collect()
    }

    #[test]
    fn clusters_stay_together() {
        assert_eq!(stops("a\u{301}b"), [0, 2, 3]);
        assert_eq!(stops("\r\nx"), [0, 2, 3]);
        assert_eq!(stops("👩\u{200d}👩\u{200d}👧!"), [0, 8, 9]);
        assert_eq!(stops("🇩🇪🇫🇷"), [0, 4, 8]);
        assert_eq!(stops("👍🏽a"), [0, 4, 5]);
        assert_eq!(stops("각ᄀ"), [0, 1, 2]);
        // Two joined consonants, and a vowel sign.
        assert_eq!(stops("क्ष"), [0, 3]);
        assert_eq!(stops("กำ"), [0, 1, 2]);
    }

    #[test]
    fn moves() {
        let t: Vec<u16> = "a\u{301}b".encode_utf16().collect();
        let go = |o, how| move_cursor(None, &t, 0, 3, o, how);
        assert_eq!(go(0, CursorMove::After), Some(2));
        assert_eq!(go(2, CursorMove::Before), Some(0));
        assert_eq!(go(1, CursorMove::AtOrBefore), Some(0));
        assert_eq!(go(1, CursorMove::At), None);
        assert_eq!(go(3, CursorMove::After), Some(3));
    }

    #[test]
    fn ligatures_are_divided() {
        // "ffi" as one glyph.
        let t: Vec<u16> = "offi".encode_utf16().collect();
        let a = [10.0, 30.0, 0.0, 0.0];
        assert_eq!(advance_to(&a, &t, 0, 4, 1), 10.0);
        assert_eq!(advance_to(&a, &t, 0, 4, 2), 20.0);
        assert_eq!(advance_to(&a, &t, 0, 4, 4), 40.0);
        assert_eq!(offset_for(&a, &t, 0, 4, 21.0), 2);
        assert_eq!(offset_for(&a, &t, 0, 4, 100.0), 4);
        let mut b = a;
        distribute(&mut b, &t, 0, 4);
        assert_eq!(b, [10.0, 10.0, 10.0, 10.0]);
    }
}
