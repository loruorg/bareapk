//! The file format: pages, journals, b-trees and records.

pub(crate) mod alloc;
pub(crate) mod btree;
pub(crate) mod check;
pub(crate) mod cursor;
pub(crate) mod journal;
pub(crate) mod node;
pub(crate) mod pager;
pub(crate) mod record;
pub(crate) mod shared;
pub(crate) mod vacuum;
pub(crate) mod wal;

#[cfg(test)]
#[path = "tests.rs"]
mod store_tests;

pub(crate) fn u16_at(data: &[u8], at: usize) -> usize {
    data.get(at..at + 2).map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])))
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

pub(crate) fn put_u16(data: &mut [u8], at: usize, value: usize) {
    data[at..at + 2].copy_from_slice(&(value as u16).to_be_bytes());
}

pub(crate) fn put_u32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_be_bytes());
}

/// Reads a number of 1 to 9 bytes. Gives the number and its length, or zero bytes if the data ends in it.
pub(crate) fn varint(data: &[u8]) -> (u64, usize) {
    if let Some(first) = data.first()
        && *first < 0x80
    {
        return (u64::from(*first), 1);
    }
    let mut out = 0u64;
    for (i, byte) in data.iter().take(9).enumerate() {
        if i == 8 {
            return (out << 8 | u64::from(*byte), 9);
        }
        out = out << 7 | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return (out, i + 1);
        }
    }
    (0, 0)
}

pub(crate) fn varint_len(v: u64) -> usize {
    let bits = 64 - v.leading_zeros() as usize;
    if bits > 56 { 9 } else { bits.div_ceil(7).max(1) }
}

pub(crate) fn put_varint(out: &mut Vec<u8>, v: u64) {
    if v < 0x80 {
        out.push(v as u8);
        return;
    }
    let len = varint_len(v);
    if len == 9 {
        let high = v >> 8;
        (0..8).rev().for_each(|i| out.push((high >> (i * 7)) as u8 | 0x80));
        out.push(v as u8);
        return;
    }
    (0..len).rev().for_each(|i| out.push((v >> (i * 7)) as u8 & 0x7f | if i > 0 { 0x80 } else { 0 }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_come_back() {
        for v in [0, 1, 127, 128, 16383, 16384, 1 << 28, (1 << 56) - 1, 1 << 56, u64::MAX, i64::MIN as u64] {
            let mut out = Vec::new();
            put_varint(&mut out, v);
            assert_eq!(out.len(), varint_len(v), "{v}");
            assert_eq!(varint(&out), (v, out.len()), "{v}");
        }
        assert_eq!(varint(&[0x80]), (0, 0));
    }
}
