//! ext4, read-only: extents and block lists, 32 and 64-bit group descriptors, inline data in links and small files.

use std::sync::Arc;

use bytes::Bytes;

use super::{FileSystem, Kind, Node, read_all};
use crate::disk::{Disk, From, Pieces, Source};
use crate::{Error, Result, le};

pub(super) const MAGIC: u16 = 0xef53;
const WHAT: &str = "ext4 file system";
const ROOT: u64 = 2;

const COMPAT_META_BG: u32 = 0x10;
const COMPAT_64BIT: u32 = 0x80;
/// Features that change where data is, and that this reader understands or may ignore: file types, extents, 64-bit,
/// flexible groups, large checksums seeds, large directories, inline data.
const KNOWN: u32 =
    0x2 | 0x40 | COMPAT_64BIT | 0x200 | COMPAT_META_BG | 0x2000 | 0x4000 | 0x8000 | 0x1_0000 | 0x2_0000;
const FLAG_EXTENTS: u32 = 0x8_0000;
const FLAG_INLINE: u32 = 0x1000_0000;
const EXTENT_MAGIC: u16 = 0xf30a;

pub(super) struct Ext4 {
    disk: Disk,
    block: u64,
    inodes_per_group: u32,
    inode_len: u16,
    /// Position of the inode table of each group.
    tables: Vec<u64>,
}

struct Inode {
    mode: u16,
    len: u64,
    flags: u32,
    /// The 60 bytes that hold the extent tree, the block list or inline data.
    map: [u8; 60],
}

impl Ext4 {
    pub fn new(disk: Disk) -> Result<Self> {
        let bad = |detail: String| Error::malformed(WHAT, detail);
        let sb = disk.read_vec(1024, 1024)?;
        let block_shift = le::u32(&sb, 24);
        let incompat = le::u32(&sb, 96);
        if incompat & !KNOWN != 0 {
            return Err(Error::unsupported(WHAT, format!("features {:#x}", incompat & !KNOWN)));
        }
        if block_shift > 6 {
            return Err(bad(format!("block size 1024 << {block_shift}")));
        }
        let block = 1024u64 << block_shift;
        let wide = incompat & COMPAT_64BIT != 0;
        let blocks = u64::from(le::u32(&sb, 4)) | if wide { u64::from(le::u32(&sb, 336)) << 32 } else { 0 };
        let (blocks_per_group, inodes_per_group) = (le::u32(&sb, 32), le::u32(&sb, 40));
        let inode_len = if le::u32(&sb, 76) == 0 { 128 } else { le::u16(&sb, 88) };
        let first = u64::from(le::u32(&sb, 20));
        if blocks_per_group == 0 || inodes_per_group == 0 || inode_len < 128 {
            return Err(bad(format!(
                "{blocks_per_group} blocks and {inodes_per_group} inodes of {inode_len} bytes in a group"
            )));
        }
        let groups = blocks.saturating_sub(first).div_ceil(u64::from(blocks_per_group));
        let descriptor = if wide { le::u16(&sb, 254).max(32) } else { 32 };
        if groups * u64::from(descriptor) > disk.len() {
            return Err(bad(format!("{groups} block groups do not fit on the disk")));
        }
        let per_block = block / u64::from(descriptor);
        let first_meta = u64::from(le::u32(&sb, 260));
        let mut tables = Vec::with_capacity(groups as usize);
        for group in 0..groups {
            let table = group / per_block;
            let at = if incompat & COMPAT_META_BG != 0 && table >= first_meta {
                // The descriptors of each meta group lie in its first group, behind a copy of the superblock if any.
                let start = first + table * per_block * u64::from(blocks_per_group);
                start + u64::from(has_super(table * per_block, le::u32(&sb, 100)))
            } else {
                first + 1 + table
            };
            let entry = disk.read_vec(
                at * block + (group % per_block) * u64::from(descriptor),
                usize::from(descriptor),
            )?;
            let high = if descriptor >= 64 { u64::from(le::u32(&entry, 40)) << 32 } else { 0 };
            let table = (high | u64::from(le::u32(&entry, 8))).checked_mul(block);
            tables.push(table.ok_or_else(|| bad(format!("inode table of group {group}")))?);
        }
        Ok(Self { disk, block, inodes_per_group, inode_len, tables })
    }

    fn inode(&self, id: u64) -> Result<Inode> {
        let bad = || Error::malformed(WHAT, format!("no inode {id}"));
        let n = id.checked_sub(1).ok_or_else(bad)?;
        let per_group = u64::from(self.inodes_per_group);
        let table = *self.tables.get((n / per_group) as usize).ok_or_else(bad)?;
        let raw = self.disk.read_vec(table + n % per_group * u64::from(self.inode_len), 128)?;
        let mut map = [0; 60];
        map.copy_from_slice(&raw[40..100]);
        Ok(Inode {
            mode: le::u16(&raw, 0),
            len: u64::from(le::u32(&raw, 4)) | u64::from(le::u32(&raw, 108)) << 32,
            flags: le::u32(&raw, 32),
            map,
        })
    }

    /// Contents that lie in the inode itself: short links and files with inline data.
    fn inline(&self, id: u64, inode: &Inode) -> Result<Option<Bytes>> {
        let len = inode.len.min(60) as usize;
        if Kind::of_mode(inode.mode) == Kind::Symlink && inode.len < 60 && inode.flags & FLAG_EXTENTS == 0 {
            return Ok(Some(Bytes::copy_from_slice(&inode.map[..len])));
        }
        if inode.flags & FLAG_INLINE == 0 {
            return Ok(None);
        }
        if inode.len > 60 {
            return Err(Error::unsupported(WHAT, format!("inode {id} has inline data in an attribute")));
        }
        Ok(Some(Bytes::copy_from_slice(&inode.map[..len])))
    }

    /// The runs of blocks of a file: first block in the file, number, first block on the disk.
    fn runs(&self, id: u64, inode: &Inode) -> Result<Vec<Run>> {
        let mut runs = Vec::new();
        if inode.flags & FLAG_EXTENTS != 0 {
            self.extents(id, &inode.map, 5, &mut runs)?;
        } else {
            self.block_list(inode, &mut runs)?;
        }
        Ok(runs)
    }

    fn extents(&self, id: u64, node: &[u8], depth_left: u16, out: &mut Vec<Run>) -> Result<()> {
        let bad = |detail: &str| Error::malformed(WHAT, format!("extents of inode {id}: {detail}"));
        let (magic, count, depth) = (le::u16(node, 0), usize::from(le::u16(node, 2)), le::u16(node, 6));
        if magic != EXTENT_MAGIC || depth > depth_left || (count + 1) * 12 > node.len() {
            return Err(bad("wrong header"));
        }
        for entry in node[12..].as_chunks::<12>().0.iter().take(count) {
            if depth == 0 {
                let len = le::u16(entry, 4);
                // Lengths above 32768 mark space that is reserved but not written, so it reads as zeros.
                let (len, written) = if len > 0x8000 { (len - 0x8000, false) } else { (len, true) };
                let disk = u64::from(le::u16(entry, 6)) << 32 | u64::from(le::u32(entry, 8));
                let first = u64::from(le::u32(entry, 0));
                if out.last().is_some_and(|last| last.first + last.len > first) {
                    return Err(bad("they overlap"));
                }
                out.push(Run { first, len: len.into(), disk: written.then_some(disk) });
            } else {
                let child = u64::from(le::u16(entry, 8)) << 32 | u64::from(le::u32(entry, 4));
                let at = child.checked_mul(self.block).ok_or_else(|| bad("block number"))?;
                let child = self.disk.read_vec(at, self.block as usize)?;
                self.extents(id, &child, depth - 1, out)?;
            }
        }
        Ok(())
    }

    fn block_list(&self, inode: &Inode, out: &mut Vec<Run>) -> Result<()> {
        let total = inode.len.div_ceil(self.block);
        let mut next = 0;
        for direct in 0..12 {
            push_block(out, &mut next, total, le::u32(&inode.map, direct * 4));
        }
        for level in 1..=3 {
            self.indirect(le::u32(&inode.map, 44 + level * 4), level, &mut next, total, out)?;
        }
        Ok(())
    }

    fn indirect(&self, at: u32, level: usize, next: &mut u64, total: u64, out: &mut Vec<Run>) -> Result<()> {
        if *next >= total {
            return Ok(());
        }
        let per_block = self.block / 4;
        if at == 0 {
            *next += per_block.pow(level as u32);
            return Ok(());
        }
        let table = self.disk.read_vec(u64::from(at) * self.block, self.block as usize)?;
        for n in 0..per_block as usize {
            let entry = le::u32(&table, n * 4);
            if level == 1 {
                push_block(out, next, total, entry);
            } else {
                self.indirect(entry, level - 1, next, total, out)?;
            }
        }
        Ok(())
    }
}

struct Run {
    first: u64,
    len: u64,
    /// `None` for zeros.
    disk: Option<u64>,
}

fn push_block(out: &mut Vec<Run>, next: &mut u64, total: u64, block: u32) {
    let (first, disk) = (*next, u64::from(block));
    *next += 1;
    if first >= total || block == 0 {
        return;
    }
    match out.last_mut() {
        Some(last) if last.first + last.len == first && last.disk.is_some_and(|d| d + last.len == disk) => {
            last.len += 1;
        }
        _ => out.push(Run { first, len: 1, disk: Some(disk) }),
    }
}

/// Whether a group has a copy of the superblock: all have one, or 0, 1 and the powers of 3, 5 and 7.
fn has_super(group: u64, ro_compat: u32) -> bool {
    let power = |base: u64| {
        let mut n = base;
        while n < group {
            n *= base;
        }
        n == group
    };
    ro_compat & 1 == 0 || group <= 1 || power(3) || power(5) || power(7)
}

impl FileSystem for Ext4 {
    fn root(&self) -> Result<Node> {
        self.node(ROOT)
    }

    fn node(&self, id: u64) -> Result<Node> {
        let inode = self.inode(id)?;
        Ok(Node { id, kind: Kind::of_mode(inode.mode), len: inode.len })
    }

    fn list(&self, dir: &Node) -> Result<Vec<(String, u64)>> {
        let inode = self.inode(dir.id)?;
        if inode.flags & FLAG_INLINE != 0 {
            return Err(Error::unsupported(WHAT, format!("folder {} is stored inline", dir.id)));
        }
        let data = read_all(&*self.open(dir)?)?;
        let mut out = Vec::new();
        for block in data.chunks(self.block as usize) {
            let mut rest = block;
            while rest.len() >= 8 {
                let (id, len) = (le::u32(rest, 0), usize::from(le::u16(rest, 4)));
                let name = rest.get(8..8 + usize::from(rest[6]));
                let (Some(name), true) = (name, len >= 8 && len <= rest.len()) else {
                    return Err(Error::malformed(
                        WHAT,
                        format!("folder {} has an entry of {len} bytes", dir.id),
                    ));
                };
                if id != 0 && !name.is_empty() && name != b"." && name != b".." {
                    out.push((String::from_utf8_lossy(name).into_owned(), id.into()));
                }
                rest = &rest[len..];
            }
        }
        Ok(out)
    }

    fn open(&self, node: &Node) -> Result<Disk> {
        let inode = self.inode(node.id)?;
        if let Some(data) = self.inline(node.id, &inode)? {
            return Ok(Arc::new(data));
        }
        let mut pieces = Pieces::new(self.disk.clone());
        for run in self.runs(node.id, &inode)? {
            let hole = run.first.saturating_mul(self.block).min(inode.len).saturating_sub(pieces.len());
            pieces.push(hole, From::Fill([0; 4]))?;
            let len = (run.len * self.block).min(inode.len - pieces.len());
            let from = match run.disk {
                Some(block) => From::Offset(block.saturating_mul(self.block)),
                None => From::Fill([0; 4]),
            };
            pieces.push(len, from)?;
        }
        let rest = inode.len - pieces.len();
        pieces.push(rest, From::Fill([0; 4]))?;
        Ok(Arc::new(pieces))
    }

    fn position(&self, node: &Node) -> Result<u64> {
        let inode = self.inode(node.id)?;
        if self.inline(node.id, &inode)?.is_some() {
            return Ok(0);
        }
        Ok(self.runs(node.id, &inode)?.iter().find_map(|r| r.disk).unwrap_or_default() * self.block)
    }
}
