//! Where the compressed parts of a file are.
//!
//! A file is cut into logical clusters of equal size. Each has an index entry: either the start of an extent (a run of
//! bytes that was compressed as one piece), or the distance to that start. The entries come in two forms, one of eight
//! bytes and a packed one of two or four bytes for each cluster.

use super::{Erofs, Inode, Layout, WHAT};
use crate::{Error, Result, le};

const ADVISE_COMPACT_2B: u16 = 1;
const ADVISE_BIG_1: u16 = 2;
const ADVISE_BIG_2: u16 = 4;
const ADVISE_INLINE: u16 = 8;
const ADVISE_INTERLACED: u16 = 0x10;
const ADVISE_FRAGMENT: u16 = 0x20;

/// Marks a distance field that holds the number of compressed blocks instead.
const COUNT_FLAG: u32 = 1 << 11;

#[derive(Clone, Copy, Debug)]
pub(super) enum Format {
    /// Stored as it is, from the first byte of the block.
    Shifted,
    /// Stored as it is, each byte at its own offset in the block.
    Interlaced,
    Lz4,
    Deflate,
}

#[derive(Clone, Copy)]
pub(super) enum Place {
    Disk {
        at: u64,
        len: u64,
    },
    /// In the node that collects the tails of files.
    Packed {
        at: u64,
    },
}

pub(super) struct Extent {
    pub at: u64,
    pub len: u64,
    pub format: Format,
    pub place: Place,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Type {
    Plain,
    Head1,
    Inner,
    Head2,
}

impl Type {
    fn new(bits: u32) -> Self {
        [Self::Plain, Self::Head1, Self::Inner, Self::Head2][bits as usize & 3]
    }
}

/// One entry of the index.
struct Cluster {
    kind: Type,
    /// Where the extent starts in this cluster.
    offset: u32,
    /// First compressed block, for the start of an extent.
    block: u32,
    /// Number of compressed blocks, if this entry has it.
    blocks: Option<u32>,
}

struct Map<'a> {
    fs: &'a Erofs,
    id: u64,
    cluster_bits: u32,
    advise: u16,
    /// Raw entries of the whole file.
    index: Vec<u8>,
    compact: bool,
    /// Clusters at the start with 4-byte entries, then clusters with 2-byte entries. The rest has 4 bytes again.
    before: u64,
    small: u64,
}

pub(super) fn read(fs: &Erofs, id: u64, inode: &Inode) -> Result<Vec<Extent>> {
    if inode.len == 0 {
        return Ok(Vec::new());
    }
    let bad = |detail: String| Error::malformed(WHAT, format!("inode {id}: {detail}"));
    let header_at = inode.end.next_multiple_of(8);
    let header = fs.disk.read_vec(header_at, 8)?;
    let (advise, algorithms, bits) = (le::u16(&header, 4), header[6], header[7]);
    if bits & 0x80 != 0 {
        // The whole file lies in the packed node.
        let at = le::u64(&header, 0) & !(1 << 63);
        return Ok(vec![Extent {
            at: 0,
            len: inode.len,
            format: Format::Shifted,
            place: Place::Packed { at },
        }]);
    }
    let cluster_bits = u32::from(fs.block_bits) + u32::from(bits & 7);
    let count = inode.len.div_ceil(1 << cluster_bits);
    let compact = inode.layout == Layout::Compact;
    let base = header_at + 8;
    let (mut before, mut small) = (0, 0);
    let (index_at, index_len);
    if compact {
        before = (((32 - base % 32) / 4) & 7).min(count);
        if advise & ADVISE_COMPACT_2B != 0 {
            small = (count - before) / 16 * 16;
        }
        // Entries stand in pairs of 8 bytes with a block number, so an odd number at the end takes a whole pair.
        index_at = base;
        index_len = (before * 4 + small * 2 + (count - before - small) * 4).next_multiple_of(8);
    } else {
        index_at = base + 8;
        index_len = count * 8;
    }
    // The start of the first pack may lie before the first entry.
    let index_len = usize::try_from(index_len).map_err(|_| bad(format!("{} bytes", inode.len)))?;
    let index = fs.disk.read_vec(index_at, index_len)?;
    let map = Map { fs, id, cluster_bits, advise, index, compact, before, small };
    let mut extents = map.extents(inode, count, algorithms)?;

    if advise & (ADVISE_INLINE | ADVISE_FRAGMENT) != 0
        && let Some(tail) = extents.last_mut()
    {
        if advise & ADVISE_FRAGMENT != 0 {
            let high = match (compact, tail.place) {
                (false, Place::Disk { at, .. }) => (at >> fs.block_bits) << 32,
                _ => 0,
            };
            tail.place = Place::Packed { at: high | u64::from(le::u32(&header, 0)) };
        } else {
            let len = le::u16(&header, 2).into();
            tail.place = Place::Disk { at: index_at + map.index.len() as u64, len };
        }
    }
    Ok(extents)
}

impl Map<'_> {
    fn bad(&self, detail: impl std::fmt::Display) -> Error {
        Error::malformed(WHAT, format!("inode {}: {detail}", self.id))
    }

    fn extents(&self, inode: &Inode, count: u64, algorithms: u8) -> Result<Vec<Extent>> {
        let mut out: Vec<Extent> = Vec::new();
        for n in 0..count {
            let cluster = self.cluster(n)?;
            if cluster.kind == Type::Inner {
                continue;
            }
            let at = (n << self.cluster_bits) + u64::from(cluster.offset);
            if at >= inode.len {
                break;
            }
            match out.last_mut() {
                Some(last) if at > last.at => last.len = at - last.at,
                Some(_) => return Err(self.bad("extents are not in order")),
                None if at > 0 => return Err(self.bad(format!("the first extent starts at {at}"))),
                None => {}
            }
            let big = match cluster.kind {
                Type::Head2 => self.advise & ADVISE_BIG_2 != 0,
                _ => self.advise & ADVISE_BIG_1 != 0,
            };
            let mut len = 1u64 << self.cluster_bits;
            if big && n + 1 < count {
                let next = self.cluster(n + 1)?;
                if let Some(blocks) = next.blocks {
                    len = u64::from(blocks) << self.fs.block_bits;
                }
            }
            let format = match cluster.kind {
                Type::Plain if self.advise & ADVISE_INTERLACED != 0 => Format::Interlaced,
                Type::Plain => Format::Shifted,
                Type::Head2 => self.format(algorithms >> 4)?,
                _ => self.format(algorithms & 15)?,
            };
            let start = u64::from(cluster.block) << self.fs.block_bits;
            out.push(Extent { at, len: inode.len - at, format, place: Place::Disk { at: start, len } });
        }
        if out.is_empty() {
            return Err(self.bad("no extents"));
        }
        Ok(out)
    }

    fn format(&self, algorithm: u8) -> Result<Format> {
        match algorithm {
            0 => Ok(Format::Lz4),
            2 => Ok(Format::Deflate),
            1 => Err(Error::unsupported(WHAT, "files compressed with MicroLZMA")),
            3 => Err(Error::unsupported(WHAT, "files compressed with Zstandard")),
            other => Err(self.bad(format!("compression {other}"))),
        }
    }

    fn cluster(&self, n: u64) -> Result<Cluster> {
        if self.compact { self.compact(n) } else { self.full(n) }
    }

    fn full(&self, n: u64) -> Result<Cluster> {
        let entry = &self.index[n as usize * 8..][..8];
        let (kind, offset) = (Type::new(le::u16(entry, 0).into()), le::u16(entry, 2).into());
        if kind == Type::Inner {
            let distance = u32::from(le::u16(entry, 4));
            let blocks = (distance & COUNT_FLAG != 0).then_some(distance & !COUNT_FLAG);
            return Ok(Cluster { kind, offset, block: 0, blocks });
        }
        if offset >= 1 << self.cluster_bits {
            return Err(self.bad(format!("cluster {n} starts at {offset}")));
        }
        Ok(Cluster { kind, offset, block: le::u32(entry, 4), blocks: None })
    }

    fn compact(&self, n: u64) -> Result<Cluster> {
        // A pack has 2 entries of 4 bytes or 16 entries of 2 bytes. Its last 4 bytes are the block number.
        let (at, size, count) = if n < self.before {
            (n * 4, 4, 2)
        } else if n < self.before + self.small {
            (self.before * 4 + (n - self.before) * 2, 2, 16)
        } else {
            (self.before * 4 + self.small * 2 + (n - self.before - self.small) * 4, 4, 2)
        };
        let largest = if size == 4 { 14 } else { 12 };
        if self.cluster_bits > largest {
            return Err(self.bad(format!("packed index for clusters of 1 << {} bytes", self.cluster_bits)));
        }
        let pack_len = size * count;
        // Packs are aligned on the disk. The index starts at a multiple of 8 and 2-byte packs at one of 32.
        let start = if size == 4 { at / 8 * 8 } else { at - (at - self.before * 4) % pack_len };
        let pack = self
            .index
            .get(start as usize..(start + pack_len) as usize)
            .ok_or_else(|| self.bad("its index is cut off"))?;
        let low_bits = self.cluster_bits.max(12);
        let entry_bits = (pack_len - 4) * 8 / count;
        let entry = |i: i64| -> (u32, Type) {
            let at = i as u64 * entry_bits;
            let value = le::u32(pack, (at / 8) as usize) >> (at % 8);
            (value & ((1 << low_bits) - 1), Type::new(value >> low_bits))
        };
        let mut i = ((at - start) / size) as i64;
        let (low, kind) = entry(i);
        if kind == Type::Inner {
            let blocks = (low & COUNT_FLAG != 0).then_some(low & !COUNT_FLAG);
            return Ok(Cluster { kind, offset: 0, block: 0, blocks });
        }
        // The block number belongs to the start of the pack, so the blocks of the entries before this one are added.
        let big = self.advise & (ADVISE_BIG_1 | ADVISE_BIG_2) != 0;
        let mut blocks = u32::from(!big);
        while i > 0 {
            i -= 1;
            let (low, kind) = entry(i);
            if !big {
                if kind == Type::Inner {
                    i -= i64::from(low);
                }
                if i >= 0 {
                    blocks += 1;
                }
            } else if kind != Type::Inner {
                blocks += 1;
            } else if low & COUNT_FLAG != 0 {
                i -= 1;
                blocks += low & !COUNT_FLAG;
            } else if low <= 1 {
                return Err(self.bad(format!("cluster {n} follows a distance of {low}")));
            } else {
                i -= i64::from(low) - 2;
            }
        }
        let block = le::u32(pack, pack_len as usize - 4).wrapping_add(blocks);
        if low >= 1 << self.cluster_bits {
            return Err(self.bad(format!("cluster {n} starts at {low}")));
        }
        Ok(Cluster { kind, offset: low, block, blocks: None })
    }
}
