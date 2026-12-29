//! Logical partitions: the metadata of a `super` partition.

use std::sync::Arc;

use super::{Disk, From, Pieces};
use crate::{Error, Result, le};

const SECTOR: u64 = 512;
const GEOMETRY_AT: u64 = 4096;
const GEOMETRY_LEN: u64 = 4096;
const GEOMETRY_MAGIC: u32 = 0x616c_4467;
const HEADER_MAGIC: u32 = 0x414c_5030;
const TARGET_LINEAR: u32 = 0;
const TARGET_ZERO: u32 = 1;

struct Table<'a> {
    data: &'a [u8],
    count: usize,
    size: usize,
}

impl<'a> Table<'a> {
    /// Reads the descriptor of a table: offset, number of entries, size of an entry.
    fn new(header: &[u8], at: usize, tables: &'a [u8], least: usize) -> Result<Self> {
        let field = |o| le::u32(header, at + o) as usize;
        let (offset, count, size) = (field(0), field(4), field(8));
        let data = count
            .checked_mul(size)
            .and_then(|len| tables.get(offset..offset.checked_add(len)?))
            .filter(|_| size >= least)
            .ok_or_else(|| {
                Error::malformed(
                    "super partition",
                    format!("table of {count} entries of {size} bytes at {offset}"),
                )
            })?;
        Ok(Self { data, count, size })
    }

    fn row(&self, n: usize) -> Option<&'a [u8]> {
        (n < self.count).then(|| &self.data[n * self.size..(n + 1) * self.size])
    }
}

/// The logical partitions of a `super` partition, or `None` when `disk` is something else. The suffix `_a` of the first
/// slot is removed from names. Partitions of the empty second slot are left out.
pub(crate) fn read(disk: &Disk) -> Result<Option<Vec<(String, Disk)>>> {
    if disk.len() < GEOMETRY_AT + GEOMETRY_LEN * 2 {
        return Ok(None);
    }
    let geometry = disk.read_vec(GEOMETRY_AT, 52)?;
    if le::u32(&geometry, 0) != GEOMETRY_MAGIC {
        return Ok(None);
    }
    let bad = |detail: String| Error::malformed("super partition", detail);
    let metadata_at = GEOMETRY_AT + GEOMETRY_LEN * 2;
    let header = disk.read_vec(metadata_at, 128)?;
    let (magic, major, header_len) = (le::u32(&header, 0), le::u16(&header, 4), le::u32(&header, 8));
    if magic != HEADER_MAGIC || major != 10 {
        return Err(bad(format!("metadata {magic:#x} version {major}")));
    }
    let tables_len = le::u32(&header, 44);
    if tables_len > 1 << 20 || !(128..=4096).contains(&header_len) {
        return Err(bad(format!("a header of {header_len} bytes and tables of {tables_len} bytes")));
    }
    let tables = disk.read_vec(metadata_at + u64::from(header_len), tables_len as usize)?;
    let partitions = Table::new(&header, 80, &tables, 52)?;
    let extents = Table::new(&header, 92, &tables, 24)?;

    let mut out = Vec::new();
    for row in (0..partitions.count).filter_map(|n| partitions.row(n)) {
        let name = row[..36].split(|b| *b == 0).next().unwrap_or_default();
        let name = String::from_utf8_lossy(name).into_owned();
        let (first, count) = (le::u32(row, 40) as usize, le::u32(row, 44) as usize);
        if count == 0 {
            continue;
        }
        let mut pieces = Pieces::new(disk.clone());
        for n in first..first.saturating_add(count) {
            let extent = extents.row(n).ok_or_else(|| bad(format!("{name} uses extent {n}")))?;
            let (sectors, kind) = (le::u64(extent, 0), le::u32(extent, 8));
            let (data, source) = (le::u64(extent, 12), le::u32(extent, 20));
            let bytes = |n: u64| n.checked_mul(SECTOR).ok_or_else(|| bad(format!("{name} has {n} sectors")));
            let from = match kind {
                TARGET_LINEAR if source == 0 => From::Offset(bytes(data)?),
                TARGET_ZERO => From::Fill([0; 4]),
                _ => return Err(bad(format!("{name} uses extent type {kind} on device {source}"))),
            };
            pieces.push(bytes(sectors)?, from)?;
        }
        let name = name.strip_suffix("_a").map(str::to_owned).unwrap_or(name);
        out.push((name, Arc::new(pieces) as Disk));
    }
    Ok(Some(out))
}
