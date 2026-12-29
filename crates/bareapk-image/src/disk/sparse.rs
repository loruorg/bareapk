//! Android's sparse image files: a list of chunks, so that empty parts of a disk take no space.

use super::{Disk, From, Pieces, Source};
use crate::{Error, Result, le};

const MAGIC: u32 = 0xed26_ff3a;
const RAW: u16 = 0xcac1;
const FILL: u16 = 0xcac2;
const SKIP: u16 = 0xcac3;
const CRC: u16 = 0xcac4;

pub(crate) fn is_sparse(source: &dyn Source) -> Result<bool> {
    Ok(source.len() >= 28 && le::u32(&source.read_vec(0, 4)?, 0) == MAGIC)
}

pub(crate) fn open(source: Disk) -> Result<Pieces> {
    let bad = |detail: String| Error::malformed("sparse image", detail);
    let header = source.read_vec(0, 28)?;
    let (file_header, chunk_header) = (le::u16(&header, 8), le::u16(&header, 10));
    let (block, blocks, chunks) = (le::u32(&header, 12), le::u32(&header, 16), le::u32(&header, 20));
    if le::u16(&header, 4) != 1 || file_header < 28 || chunk_header < 12 || block == 0 || block % 4 != 0 {
        return Err(bad(format!("version {}, blocks of {block} bytes", le::u16(&header, 4))));
    }
    let mut at = u64::from(file_header);
    let mut pieces = Pieces::new(source.clone());
    for n in 0..chunks {
        let chunk = source.read_vec(at, usize::from(chunk_header))?;
        let (kind, len, total) = (le::u16(&chunk, 0), le::u32(&chunk, 4), le::u32(&chunk, 8));
        let len = u64::from(len) * u64::from(block);
        let body = at + u64::from(chunk_header);
        let from = match kind {
            RAW => From::Offset(body),
            FILL => From::Fill(le::u32(&source.read_vec(body, 4)?, 0).to_le_bytes()),
            SKIP => From::Fill([0; 4]),
            CRC => From::Fill([0; 4]),
            _ => return Err(bad(format!("chunk {n} has type {kind:#x}"))),
        };
        if kind != CRC {
            pieces.push(len, from)?;
        }
        if total < u32::from(chunk_header) {
            return Err(bad(format!("chunk {n} has {total} bytes")));
        }
        at += u64::from(total);
    }
    if pieces.len() != u64::from(blocks) * u64::from(block) {
        return Err(bad(format!("holds {} bytes instead of {blocks} blocks", pieces.len())));
    }
    Ok(pieces)
}
