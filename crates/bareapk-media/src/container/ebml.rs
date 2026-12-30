//! The outer form of Matroska files: elements with a number, a length and content.

use super::reader::Reader;
use super::{BadMedia, Result};

/// The length of a live stream, which nobody knows.
pub const UNKNOWN: u64 = u64::MAX;

#[derive(Clone, Copy, Debug)]
pub struct Element {
    pub id: u32,
    pub start: u64,
    pub size: u64,
}

impl Element {
    pub fn end(&self) -> u64 {
        self.start.saturating_add(self.size)
    }
}

/// A number whose first byte tells its length. With `keep` the bit that does so stays in it. Returns the length too.
pub fn number(b: &[u8], keep: bool) -> Option<(u64, usize)> {
    let first = *b.first()?;
    let size = first.leading_zeros() as usize + 1;
    if size > 8 {
        return None;
    }
    let start = if keep { u64::from(first) } else { u64::from(first) & ((0x80 >> (size - 1)) - 1) };
    Some((b.get(1..size)?.iter().fold(start, |n, b| n << 8 | u64::from(*b)), size))
}

/// The element at a place of a file. `None` at the end.
pub fn at(r: &mut Reader, place: u64) -> Result<Option<Element>> {
    let head = r.up_to(place, 12)?;
    Ok(parse(&head).map(|(id, size, used)| Element { id, start: place + used as u64, size }))
}

fn parse(head: &[u8]) -> Option<(u32, u64, usize)> {
    let (id, a) = number(head, true)?;
    let (size, b) = number(head.get(a..)?, false)?;
    let unknown = size == (1u64 << (7 * b)) - 1;
    Some((u32::try_from(id).ok()?, if unknown { UNKNOWN } else { size }, a + b))
}

/// The elements inside of a block that is in memory.
pub fn inside(mut block: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    std::iter::from_fn(move || {
        let (id, size, used) = parse(block)?;
        let body = &block[used..];
        let (content, rest) = body.split_at(usize::try_from(size).unwrap_or(usize::MAX).min(body.len()));
        block = rest;
        Some((id, content))
    })
}

pub fn content(r: &mut Reader, e: &Element) -> Result<Vec<u8>> {
    let size = usize::try_from(e.size).map_err(|_| BadMedia::new("an element without a length"))?;
    r.up_to(e.start, size)
}

pub fn unsigned(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0, |n, b| n << 8 | u64::from(*b))
}

pub fn float(b: &[u8]) -> f64 {
    match b.len() {
        4 => f32::from_bits(unsigned(b) as u32).into(),
        8 => f64::from_bits(unsigned(b)),
        _ => 0.0,
    }
}

pub fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
}
