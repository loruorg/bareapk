//! GUID partition tables.

use super::Source;
use crate::{Error, Result, le};

const SECTOR: u64 = 512;

pub(crate) struct Partition {
    pub name: String,
    pub at: u64,
    pub len: u64,
}

/// The partitions of a disk, or `None` when it has no table.
pub(crate) fn read(disk: &dyn Source) -> Result<Option<Vec<Partition>>> {
    if disk.len() < SECTOR * 2 {
        return Ok(None);
    }
    let header = disk.read_vec(SECTOR, 92)?;
    if !header.starts_with(b"EFI PART") {
        return Ok(None);
    }
    let bad = |detail: String| Error::malformed("partition table", detail);
    let (table, count, size) = (le::u64(&header, 72), le::u32(&header, 80), le::u32(&header, 84));
    if !(128..=4096).contains(&size) || count > 1024 {
        return Err(bad(format!("{count} entries of {size} bytes")));
    }
    let table_at =
        table.checked_mul(SECTOR).ok_or_else(|| bad(format!("entries start in sector {table}")))?;
    let entries = disk.read_vec(table_at, count as usize * size as usize)?;
    let mut out = Vec::new();
    for entry in entries.chunks_exact(size as usize) {
        if entry[..16].iter().all(|b| *b == 0) {
            continue;
        }
        let (first, last) = (le::u64(entry, 32), le::u64(entry, 40));
        let name = entry[56..128].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c));
        let name =
            char::decode_utf16(name.take_while(|c| *c != 0)).map(|c| c.unwrap_or('\u{fffd}')).collect();
        let sectors = last.checked_sub(first).and_then(|n| n.checked_add(1));
        let (Some(at), Some(len)) = (first.checked_mul(SECTOR), sectors.and_then(|n| n.checked_mul(SECTOR)))
        else {
            return Err(bad(format!("partition {name} goes from sector {first} to {last}")));
        };
        out.push(Partition { name, at, len });
    }
    Ok(Some(out))
}
