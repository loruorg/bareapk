//! DEX files whose code lies in other files.
//!
//! A platform for a slow connection leaves out the code that hardly any app runs. The file has zeros at the place of such a code
//! item, so all offsets stay, and a method without instructions says that its code is elsewhere. The items lie in parts, one for
//! each block of the file in which a part of them starts. A part is a row of items: the offset in the DEX file, the length, the
//! bytes, and zeros up to a multiple of 4. The numbers have 32 bits, the lowest byte first.

use std::collections::BTreeMap;

use crate::{Code, Dex, Result};

/// The bytes of a DEX file whose items lie in one part.
const BLOCK: u32 = 256 << 10;
const HEAD: usize = 8;

/// The number of the part for the code item at an offset.
pub fn part_of(off: u32) -> u32 {
    off / BLOCK
}

/// Where the code item for an offset of the DEX file starts in its part.
pub fn find(part: &[u8], off: u32) -> Option<u32> {
    let mut at = 0;
    loop {
        let (offset, rest) = part.get(at..)?.split_first_chunk()?;
        let length = u32::from_le_bytes(*rest.first_chunk()?) as usize;
        if u32::from_le_bytes(*offset) == off {
            let start = at + HEAD;
            return (length <= part.len() - start).then_some(start as u32);
        }
        at = length.checked_next_multiple_of(4)?.checked_add(at + HEAD)?;
    }
}

/// Takes the code out of a file, except the items whose offset is to be kept. The result has the parts by their number.
pub fn cut(file: &mut [u8], keep: impl Fn(u32) -> bool) -> Result<BTreeMap<u32, Vec<u8>>> {
    // Methods can share an item.
    let mut items = BTreeMap::new();
    for dex in Dex::parse_all(file)? {
        for class in dex.class_defs() {
            for method in dex.class_data(&class)?.methods()? {
                let off = method?.code_off;
                if off != 0 && !keep(off) {
                    items.insert(off, dex.code(off)?.item_end()?);
                }
            }
        }
    }
    let mut parts = BTreeMap::<u32, Vec<u8>>::new();
    for (off, end) in items {
        let item = &mut file[off as usize..end];
        let part = parts.entry(part_of(off)).or_default();
        part.extend(off.to_le_bytes());
        part.extend((item.len() as u32).to_le_bytes());
        part.extend(&*item);
        part.resize(part.len().next_multiple_of(4), 0);
        item.fill(0);
    }
    Ok(parts)
}

/// The code of a method, from a part.
pub fn code(part: &[u8], off: u32) -> Result<Option<Code<'_>>> {
    find(part, off).map(|at| Code::read(part, at)).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(items: &[(u32, &[u8])]) -> Vec<u8> {
        let mut part = Vec::new();
        for (offset, bytes) in items {
            part.extend(offset.to_le_bytes());
            part.extend((bytes.len() as u32).to_le_bytes());
            part.extend(*bytes);
            part.resize(part.len().next_multiple_of(4), 0);
        }
        part
    }

    #[test]
    fn finds_the_item_of_an_offset() {
        let part = part(&[(400, &[1; 18]), (424, &[2; 16]), (440, &[3; 1])]);
        assert_eq!([400, 424, 440, 408].map(|off| find(&part, off)), [Some(8), Some(36), Some(60), None]);
    }

    #[test]
    fn a_damaged_part_gives_nothing() {
        let whole = part(&[(400, &[1; 18]), (424, &[2; 16])]);
        for len in 0..whole.len() {
            assert_eq!(find(&whole[..len], 424), None, "{len} of {} bytes", whole.len());
        }
        let mut wild = whole;
        wild[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!([400, 424].map(|off| find(&wild, off)), [None, None]);
    }
}
