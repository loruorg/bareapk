//! Disks and what they are made of. Each layer is a [`Source`] over another one, so nothing is unpacked to a file.

pub mod gpt;
pub mod inflate;
pub mod lp;
pub mod sparse;

use std::sync::Arc;

use bytes::Bytes;

use crate::{Error, Result};

/// Bytes with random access: a file, a partition, a compressed disk.
pub trait Source: Send + Sync {
    fn len(&self) -> u64;

    /// Fills `buf` from `offset`. Reading behind the end is an error.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn read_vec(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        // Checked before the allocation, because the length often comes from the data.
        if offset.checked_add(len as u64).is_none_or(|end| end > self.len()) {
            return Err(outside(offset, len, self.len()));
        }
        let mut buf = vec![0; len];
        self.read_at(offset, &mut buf)?;
        Ok(buf)
    }
}

pub type Disk = Arc<dyn Source>;

fn outside(offset: u64, len: usize, size: u64) -> Error {
    Error::malformed("disk", format!("{len} bytes at {offset} lie outside of its {size} bytes"))
}

impl Source for Bytes {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let part = usize::try_from(offset)
            .ok()
            .and_then(|at| self.get(at..at.checked_add(buf.len())?))
            .ok_or_else(|| outside(offset, buf.len(), Source::len(self)))?;
        buf.copy_from_slice(part);
        Ok(())
    }
}

/// Consecutive parts of another source, or zeros. Partitions and sparse files are such lists.
pub struct Pieces {
    source: Disk,
    /// Sorted by `at`, without holes.
    pieces: Vec<Piece>,
    len: u64,
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    at: u64,
    len: u64,
    from: From,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum From {
    Offset(u64),
    /// The same four bytes again and again.
    Fill([u8; 4]),
}

impl Pieces {
    pub(crate) fn new(source: Disk) -> Self {
        Self { source, pieces: Vec::new(), len: 0 }
    }

    pub(crate) fn push(&mut self, len: u64, from: From) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        if let From::Offset(at) = from
            && at.checked_add(len).is_none_or(|end| end > self.source.len())
        {
            return Err(Error::malformed(
                "disk",
                format!("a part of {len} bytes at {at} lies outside of its {} bytes", self.source.len()),
            ));
        }
        let end = self.len.checked_add(len);
        self.pieces.push(Piece { at: self.len, len, from });
        self.len = end.ok_or_else(|| Error::malformed("disk", "its parts are larger than any disk"))?;
        Ok(())
    }
}

impl Source for Pieces {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, mut offset: u64, mut buf: &mut [u8]) -> Result<()> {
        if offset.checked_add(buf.len() as u64).is_none_or(|end| end > self.len) {
            return Err(outside(offset, buf.len(), self.len));
        }
        let mut n = self.pieces.partition_point(|p| p.at + p.len <= offset);
        while !buf.is_empty() {
            let piece = self.pieces[n];
            let inside = offset - piece.at;
            let take = usize::try_from(piece.len - inside).unwrap_or(usize::MAX).min(buf.len());
            let (now, rest) = buf.split_at_mut(take);
            match piece.from {
                From::Offset(at) => self.source.read_at(at + inside, now)?,
                From::Fill(pattern) => {
                    now.iter_mut()
                        .zip(pattern.iter().cycle().skip(inside as usize % 4))
                        .for_each(|(b, p)| *b = *p);
                }
            }
            offset += take as u64;
            buf = rest;
            n += 1;
        }
        Ok(())
    }
}

/// One part of a source.
pub fn slice(source: &Disk, at: u64, len: u64) -> Result<Disk> {
    let mut pieces = Pieces::new(source.clone());
    pieces.push(len, From::Offset(at))?;
    Ok(Arc::new(pieces))
}

/// The plain disk behind the forms that Google's tools write: raw or sparse.
pub fn open(source: Disk) -> Result<Disk> {
    if sparse::is_sparse(&*source)? { Ok(Arc::new(sparse::open(source)?)) } else { Ok(source) }
}

/// A named partition of a disk image. `system.img` of a package is a whole disk with a `super` partition, or in old
/// packages the partition itself.
pub fn partitions(source: Disk) -> Result<Vec<(String, Disk)>> {
    let mut out = Vec::new();
    let mut parts = vec![("super".to_owned(), source.clone())];
    if let Some(table) = gpt::read(&*source)? {
        parts =
            table.into_iter().map(|p| Ok((p.name, slice(&source, p.at, p.len)?))).collect::<Result<_>>()?;
    }
    for (name, part) in parts {
        match lp::read(&part)? {
            Some(logical) => out.extend(logical),
            None => out.push((name, part)),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
