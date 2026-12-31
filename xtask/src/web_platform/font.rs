//! Makes a variable font small: only its weight can change. Its other axes stay in the list and do nothing.

use std::collections::BTreeMap;

use super::Result;

/// The axis that stays.
const WEIGHT: &[u8] = b"wght";

const LONG_OFFSETS: u16 = 1;
const SHARED_POINTS: u16 = 0x8000;
const COUNT: u16 = 0x0fff;
const OWN_PEAK: u16 = 0x8000;
const HAS_REGION: u16 = 0x4000;

fn bytes(data: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    data.get(at..at + len).ok_or_else(|| format!("the font ends before {}", at + len).into())
}

fn u16_at(data: &[u8], at: usize) -> Result<u16> {
    bytes(data, at, 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> Result<usize> {
    bytes(data, at, 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// The length of a packed list of points.
fn points_len(data: &[u8]) -> Result<usize> {
    let first = usize::from(bytes(data, 0, 1)?[0]);
    let (count, mut at) = if first & 0x80 != 0 {
        ((first & 0x7f) << 8 | usize::from(bytes(data, 1, 1)?[0]), 2)
    } else {
        (first, 1)
    };
    let mut seen = 0;
    while seen < count {
        let run = bytes(data, at, 1)?[0];
        let len = usize::from(run & 0x7f) + 1;
        at += 1 + len * if run & 0x80 != 0 { 2 } else { 1 };
        seen += len;
    }
    Ok(at)
}

/// The changes of one glyph, without those that depend on another axis than the one at `weight`.
fn glyph(data: &[u8], shared: &[&[u8]], axes: usize, weight: usize) -> Result<Vec<u8>> {
    let (count, body) = (u16_at(data, 0)?, usize::from(u16_at(data, 2)?));
    let mut from = body;
    if count & SHARED_POINTS != 0 {
        from += points_len(data.get(body..).ok_or("the changes of a glyph are cut off")?)?;
    }
    let (mut heads, mut deltas) = (Vec::<u8>::new(), bytes(data, body, from - body)?.to_vec());
    let (mut at, mut kept) = (4, 0u16);
    for _ in 0..count & COUNT {
        let (size, index) = (usize::from(u16_at(data, at)?), u16_at(data, at + 2)?);
        let mut len = 4;
        let peak = if index & OWN_PEAK != 0 {
            len += axes * 2;
            bytes(data, at + 4, axes * 2)?
        } else {
            shared.get(usize::from(index & COUNT)).ok_or("the font names a place that it does not have")?
        };
        len += if index & HAS_REGION != 0 { axes * 4 } else { 0 };
        // At the usual place of an axis, a change that depends on it does nothing.
        if peak.chunks(2).enumerate().all(|(axis, value)| axis == weight || value == [0, 0]) {
            heads.extend(bytes(data, at, len)?);
            deltas.extend(bytes(data, from, size)?);
            kept += 1;
        }
        at += len;
        from += size;
    }
    if kept == 0 {
        return Ok(Vec::new());
    }
    let mut out = (count & SHARED_POINTS | kept).to_be_bytes().to_vec();
    out.extend((4 + heads.len() as u16).to_be_bytes());
    out.extend(heads);
    out.extend(deltas);
    out.resize(out.len().next_multiple_of(4), 0);
    Ok(out)
}

/// The table with the changes of all glyphs.
fn variations(table: &[u8], weight: usize) -> Result<Vec<u8>> {
    let (axes, places) = (usize::from(u16_at(table, 4)?), usize::from(u16_at(table, 6)?));
    let (shared_at, glyphs) = (u32_at(table, 8)?, usize::from(u16_at(table, 12)?));
    let (is_long, data_at) = (u16_at(table, 14)? & LONG_OFFSETS != 0, u32_at(table, 16)?);
    let place = |n: usize| {
        if is_long { u32_at(table, 20 + n * 4) } else { Ok(usize::from(u16_at(table, 20 + n * 2)?) * 2) }
    };
    let shared = bytes(table, shared_at, places * axes * 2)?;
    let list: Vec<&[u8]> = shared.chunks(axes.max(1) * 2).collect();
    let (mut offsets, mut data) = (vec![0u32], Vec::new());
    for n in 0..glyphs {
        let (from, to) = (place(n)?, place(n + 1)?);
        if from < to {
            data.extend(glyph(bytes(table, data_at + from, to - from)?, &list, axes, weight)?);
        }
        offsets.push(data.len() as u32);
    }
    let shared_at = 20 + offsets.len() * 4;
    let mut out = table[..8].to_vec();
    out.extend((shared_at as u32).to_be_bytes());
    out.extend(&table[12..14]);
    out.extend(LONG_OFFSETS.to_be_bytes());
    out.extend(((shared_at + shared.len()) as u32).to_be_bytes());
    out.extend(offsets.iter().flat_map(|offset| offset.to_be_bytes()));
    out.extend(shared);
    out.extend(data);
    Ok(out)
}

fn sum(data: &[u8]) -> u32 {
    let word = |part: &[u8]| part.iter().zip([24, 16, 8, 0]).map(|(b, by)| u32::from(*b) << by).sum::<u32>();
    data.chunks(4).fold(0, |sum, part| sum.wrapping_add(word(part)))
}

pub fn shrink(font: &[u8]) -> Result<Vec<u8>> {
    /// The sum of a whole font, by the rules of the format.
    const WHOLE: u32 = 0xb1b0_afba;
    /// Places in the table `head`: the number that makes this sum right.
    const FIX: usize = 8;
    let mut tables = BTreeMap::new();
    for n in 0..usize::from(u16_at(font, 4)?) {
        let at = 12 + n * 16;
        let data = bytes(font, u32_at(font, at + 8)?, u32_at(font, at + 12)?)?;
        tables.insert(bytes(font, at, 4)?.to_vec(), data.to_vec());
    }
    let list = tables.get(&b"fvar"[..]).ok_or("the font has no axes")?;
    let (first, count) = (usize::from(u16_at(list, 4)?), usize::from(u16_at(list, 8)?));
    let size = usize::from(u16_at(list, 10)?);
    let weight =
        (0..count).find(|n| list.get(first + n * size..).is_some_and(|axis| axis.starts_with(WEIGHT)));
    let changes = tables.get_mut(&b"gvar"[..]).ok_or("the glyphs of the font do not change")?;
    *changes = variations(changes, weight.ok_or("the font has no weight")?)?;
    let head =
        tables.get_mut(&b"head"[..]).filter(|head| head.len() >= FIX + 4).ok_or("the font has no head")?;
    head[FIX..FIX + 4].fill(0);
    let (mut out, mut body) = (font[..12].to_vec(), Vec::new());
    let (start, mut head_at) = (12 + tables.len() * 16, 0);
    for (tag, data) in &tables {
        if tag == b"head" {
            head_at = start + body.len();
        }
        out.extend(tag);
        out.extend(sum(data).to_be_bytes());
        out.extend(((start + body.len()) as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        body.extend(data);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    out.extend(body);
    let fix = WHOLE.wrapping_sub(sum(&out));
    out[head_at + FIX..head_at + FIX + 4].copy_from_slice(&fix.to_be_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A glyph with a list of points for all, and a change for the weight, the width and both.
    #[test]
    fn only_changes_of_the_weight_stay() {
        let (weight, width, both): (&[u8], &[u8], &[u8]) = (&[64, 0, 0, 0], &[0, 0, 64, 0], &[64, 0, 64, 0]);
        let head = |size: u8, index: u16| [&[0, size][..], &index.to_be_bytes()].concat();
        let points = [2, 1, 3, 4];
        let make = |heads: &[Vec<u8>], deltas: &[&[u8]]| {
            let heads = heads.concat();
            let mut out = (SHARED_POINTS | deltas.len() as u16).to_be_bytes().to_vec();
            out.extend((4 + heads.len() as u16).to_be_bytes());
            out.extend([heads, points.to_vec(), deltas.concat()].concat());
            out.resize(out.len().next_multiple_of(4), 0);
            out
        };
        let own = [head(1, OWN_PEAK), both.to_vec()].concat();
        let all = make(&[head(3, 0), head(2, 1), own], &[&[7, 7, 7], &[8, 8], &[9]]);
        assert_eq!(glyph(&all, &[weight, width], 2, 0).unwrap(), make(&[head(3, 0)], &[&[7, 7, 7]]));
        assert_eq!(glyph(&all, &[weight, width], 2, 1).unwrap(), make(&[head(2, 1)], &[&[8, 8]]));
        assert!(glyph(&all, &[both, both], 2, 0).unwrap().is_empty());
        assert!(glyph(&all[..9], &[weight, width], 2, 0).is_err());
    }

    #[test]
    fn a_list_of_points_has_its_length() {
        // No list, three bytes, and 300 points in runs of 128 words, 128 bytes and 44 bytes.
        assert_eq!(points_len(&[0, 9, 9]).unwrap(), 1);
        assert_eq!(points_len(&[3, 2, 1, 1, 1, 9]).unwrap(), 5);
        let long = [&[0x81, 44, 0xff][..], &[0; 256], &[0x7f], &[0; 128], &[43], &[0; 44], &[5]].concat();
        assert_eq!(points_len(&long).unwrap(), long.len() - 1);
        assert!(points_len(&[3, 2, 1]).is_ok() && points_len(&[3, 0, 1]).is_err());
    }
}
