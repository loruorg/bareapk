//! EROFS, read-only: plain, inline, chunked and compressed files (LZ4, deflate), big clusters, inlined tails,
//! fragments and shared clusters.

mod zmap;

use std::sync::Arc;

use bytes::Bytes;

use super::{FileSystem, Kind, Node, lz4, read_all};
use crate::disk::{Disk, From, Pieces, Source};
use crate::{Error, Result, le};
use zmap::{Extent, Format, Place};

pub(super) const MAGIC: u32 = 0xe0f5_e1e2;
const WHAT: &str = "EROFS file system";

const ZERO_PADDING: u32 = 1;
const DEVICE_TABLE: u32 = 8;
const FRAGMENTS: u32 = 0x20;
/// Everything up to long attribute prefixes. Later features change the layout of inodes and block numbers.
const KNOWN: u32 = 0x7f;

pub(super) struct Erofs {
    disk: Disk,
    block_bits: u8,
    root: u64,
    meta_at: u64,
    features: u32,
    /// The node that holds the tails of many files.
    packed: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Plain,
    Full,
    Inline,
    Compact,
    Chunks,
}

struct Inode {
    layout: Layout,
    mode: u16,
    len: u64,
    /// Block number, chunk format or number of compressed blocks.
    data: u32,
    /// Position behind the inode and its attributes.
    end: u64,
}

impl Erofs {
    pub fn new(disk: Disk) -> Result<Self> {
        let sb = disk.read_vec(1024, 128)?;
        let (block_bits, features) = (sb[12], le::u32(&sb, 80));
        if features & !KNOWN != 0 {
            return Err(Error::unsupported(WHAT, format!("features {:#x}", features & !KNOWN)));
        }
        if !(9..=16).contains(&block_bits) || sb[90] != 0 {
            return Err(Error::malformed(WHAT, format!("blocks of 1 << {block_bits} bytes")));
        }
        if features & DEVICE_TABLE != 0 && le::u16(&sb, 86) != 0 {
            return Err(Error::unsupported(WHAT, "its data lies on several devices"));
        }
        Ok(Self {
            disk,
            block_bits,
            root: le::u16(&sb, 14).into(),
            meta_at: u64::from(le::u32(&sb, 40)) << block_bits,
            features,
            packed: Some(le::u64(&sb, 96)).filter(|id| features & FRAGMENTS != 0 && *id != 0),
        })
    }

    fn block(&self) -> u64 {
        1 << self.block_bits
    }

    fn inode(&self, id: u64) -> Result<Inode> {
        let bad = |detail: String| Error::malformed(WHAT, format!("inode {id}: {detail}"));
        let at = id.checked_mul(32).and_then(|n| n.checked_add(self.meta_at));
        let at = at.ok_or_else(|| bad("its number is too large".into()))?;
        let mut raw = self.disk.read_vec(at, 32)?;
        let format = le::u16(&raw, 0);
        let extended = format & 1 == 1;
        if extended {
            raw = self.disk.read_vec(at, 64)?;
        }
        let layout = match format >> 1 & 7 {
            0 => Layout::Plain,
            1 => Layout::Full,
            2 => Layout::Inline,
            3 => Layout::Compact,
            4 => Layout::Chunks,
            other => return Err(bad(format!("data layout {other}"))),
        };
        let attributes = match le::u16(&raw, 2) {
            0 => 0,
            count => 12 + 4 * (u64::from(count) - 1),
        };
        Ok(Inode {
            layout,
            mode: le::u16(&raw, 4),
            len: if extended { le::u64(&raw, 8) } else { le::u32(&raw, 8).into() },
            data: le::u32(&raw, 16),
            end: at + raw.len() as u64 + attributes,
        })
    }

    fn plain(&self, inode: &Inode, inline_tail: bool) -> Result<Pieces> {
        let mut pieces = Pieces::new(self.disk.clone());
        let tail = if inline_tail && inode.len > 0 { (inode.len - 1) % self.block() + 1 } else { 0 };
        pieces.push(inode.len - tail, From::Offset(u64::from(inode.data) << self.block_bits))?;
        pieces.push(tail, From::Offset(inode.end))?;
        Ok(pieces)
    }

    fn chunks(&self, inode: &Inode) -> Result<Pieces> {
        let indexes = inode.data & 0x20 != 0;
        if inode.data & 0xffc0 != 0 {
            return Err(Error::unsupported(WHAT, format!("chunk format {:#x}", inode.data)));
        }
        let size = 1u64
            .checked_shl(u32::from(self.block_bits) + (inode.data & 0x1f))
            .ok_or_else(|| Error::malformed(WHAT, "chunk size"))?;
        let (unit, low) = if indexes { (8, 4) } else { (4, 0) };
        let count = inode.len.div_ceil(size);
        let table_len = count.checked_mul(unit).and_then(|n| usize::try_from(n).ok()).unwrap_or(usize::MAX);
        let table = self.disk.read_vec(inode.end.next_multiple_of(unit), table_len)?;
        let mut pieces = Pieces::new(self.disk.clone());
        for entry in table.chunks_exact(unit as usize) {
            let len = size.min(inode.len - pieces.len());
            pieces.push(
                len,
                match le::u32(entry, low) {
                    u32::MAX => From::Fill([0; 4]),
                    block => From::Offset(u64::from(block) << self.block_bits),
                },
            )?;
        }
        Ok(pieces)
    }

    fn compressed(&self, id: u64, inode: &Inode) -> Result<Vec<u8>> {
        let map = zmap::read(self, id, inode)?;
        let len = usize::try_from(inode.len)
            .ok()
            .filter(|_| inode.len <= super::MEMORY_LIMIT)
            .ok_or_else(|| Error::unsupported(WHAT, format!("inode {id} has {} bytes", inode.len)))?;
        let mut out = vec![0; len];
        for extent in &map {
            let part = &mut out[extent.at as usize..(extent.at + extent.len) as usize];
            self.unpack(id, extent, part)?;
        }
        Ok(out)
    }

    fn unpack(&self, id: u64, extent: &Extent, out: &mut [u8]) -> Result<()> {
        let bad = |detail: &str| Error::malformed(WHAT, format!("inode {id} at {}: {detail}", extent.at));
        let (at, len) = match extent.place {
            Place::Disk { at, len } => (at, len),
            Place::Packed { at } => {
                let packed =
                    self.packed.filter(|packed| *packed != id).ok_or_else(|| bad("no packed inode"))?;
                return self.open(&self.node(packed)?)?.read_at(at, out);
            }
        };
        let data = self.disk.read_vec(at, usize::try_from(len).map_err(|_| bad("length"))?)?;
        // Packed data stands at the end of its blocks. The space before it is filled with zeros.
        let start = if self.features & ZERO_PADDING != 0 {
            data.iter().position(|b| *b != 0).unwrap_or_default()
        } else {
            0
        };
        match extent.format {
            Format::Shifted => out.copy_from_slice(data.get(..out.len()).ok_or_else(|| bad("too short"))?),
            Format::Interlaced => {
                let turn = (extent.at % self.block()) as usize;
                if out.len() > data.len() || data.len() as u64 != self.block() {
                    return Err(bad("too short"));
                }
                let first = out.len().min(data.len() - turn);
                out[..first].copy_from_slice(&data[turn..turn + first]);
                let rest = out.len() - first;
                out[first..].copy_from_slice(&data[..rest]);
            }
            Format::Lz4 => lz4::unpack(&data[start..], out).ok_or_else(|| bad("LZ4 data"))?,
            Format::Deflate => {
                use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
                let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
                let (_, _, wrote) = decompress(&mut DecompressorOxide::new(), &data[start..], out, 0, flags);
                if wrote != out.len() {
                    return Err(bad("deflate data"));
                }
            }
        }
        Ok(())
    }
}

impl FileSystem for Erofs {
    fn root(&self) -> Result<Node> {
        self.node(self.root)
    }

    fn node(&self, id: u64) -> Result<Node> {
        let inode = self.inode(id)?;
        Ok(Node { id, kind: Kind::of_mode(inode.mode), len: inode.len })
    }

    fn list(&self, dir: &Node) -> Result<Vec<(String, u64)>> {
        let data = read_all(&*self.open(dir)?)?;
        let mut out = Vec::new();
        for block in data.chunks(self.block() as usize) {
            let first = usize::from(le::u16(block, 8));
            let bad = || Error::malformed(WHAT, format!("folder {} has names at {first}", dir.id));
            if first < 12 || first % 12 != 0 || first > block.len() {
                return Err(bad());
            }
            let entries = block[..first].as_chunks::<12>().0;
            for (n, entry) in entries.iter().enumerate() {
                let start = usize::from(le::u16(entry, 8));
                let end = entries.get(n + 1).map_or(block.len(), |next| usize::from(le::u16(next, 8)));
                let name = block.get(start..end).ok_or_else(bad)?;
                let name = name.split(|b| *b == 0).next().unwrap_or_default();
                if name != b"." && name != b".." {
                    out.push((String::from_utf8_lossy(name).into_owned(), le::u64(entry, 0)));
                }
            }
        }
        Ok(out)
    }

    fn open(&self, node: &Node) -> Result<Disk> {
        let inode = self.inode(node.id)?;
        Ok(match inode.layout {
            Layout::Plain => Arc::new(self.plain(&inode, false)?),
            Layout::Inline => Arc::new(self.plain(&inode, true)?),
            Layout::Chunks => Arc::new(self.chunks(&inode)?),
            Layout::Full | Layout::Compact => Arc::new(Bytes::from(self.compressed(node.id, &inode)?)),
        })
    }

    fn position(&self, node: &Node) -> Result<u64> {
        let inode = self.inode(node.id)?;
        Ok(match inode.layout {
            Layout::Plain => u64::from(inode.data) << self.block_bits,
            Layout::Inline if inode.len > self.block() => u64::from(inode.data) << self.block_bits,
            _ => inode.end,
        })
    }
}
