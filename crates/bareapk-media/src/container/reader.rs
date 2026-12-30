//! Reading parts of a file or a download, with a memory for the last part.

use std::io;
use std::sync::Arc;

use super::{BadMedia, Result};

/// Something with bytes at places. It can be a file, a part of one, or a download.
pub trait Source: Send + Sync {
    /// Reads up to the length of `out`. Zero is the end.
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize>;
    /// `None` when nobody knows it, as with a live stream.
    fn size(&self) -> Option<u64>;
    /// Opens another file by its address, which can be relative to this one. An empty address is this file as it is now.
    fn other(&self, address: &str) -> io::Result<Arc<dyn Source>> {
        Err(io::Error::other(format!("{address} cannot be opened from here")))
    }
}

impl Source for Vec<u8> {
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        let rest = usize::try_from(at).ok().and_then(|at| self.get(at..)).unwrap_or_default();
        let count = rest.len().min(out.len());
        out[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }

    fn size(&self) -> Option<u64> {
        Some(self.len() as u64)
    }
}

/// Bytes that are read at once.
const BLOCK: usize = 32 << 10;
/// The same for a live stream, whose bytes come only as fast as they are played.
const LIVE_BLOCK: usize = 2 << 10;
/// No packet and no table is longer.
const MOST: usize = 256 << 20;

pub struct Reader {
    source: Arc<dyn Source>,
    block: Vec<u8>,
    at: u64,
}

impl Reader {
    pub fn new(source: Arc<dyn Source>) -> Reader {
        Reader { source, block: Vec::new(), at: 0 }
    }

    pub fn size(&self) -> Option<u64> {
        self.source.size()
    }

    fn fill(&self, at: u64, out: &mut [u8]) -> Result<usize> {
        let mut done = 0;
        while done < out.len() {
            match self.source.read_at(at + done as u64, &mut out[done..]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(BadMedia(format!("the file cannot be read: {e}"))),
            }
        }
        Ok(done)
    }

    /// Up to `count` bytes. There are fewer only at the end of the file.
    pub fn up_to(&mut self, at: u64, count: usize) -> Result<Vec<u8>> {
        if count > MOST {
            return Err(BadMedia::new("a part of the file claims to be larger than any real one"));
        }
        let inside = |r: &Reader| at >= r.at && at + count as u64 <= r.at + r.block.len() as u64;
        if !inside(self) {
            let size = if self.size().is_some() { BLOCK } else { LIVE_BLOCK };
            if count > size / 2 {
                // Memory grows with what is there, not with what the file claims.
                let mut out = Vec::new();
                while out.len() < count {
                    let start = out.len();
                    out.resize((start + (1 << 20)).min(count), 0);
                    let done = self.fill(at + start as u64, &mut out[start..])?;
                    if start + done < out.len() {
                        out.truncate(start + done);
                        break;
                    }
                }
                return Ok(out);
            }
            let mut block = std::mem::take(&mut self.block);
            block.resize(size, 0);
            let done = self.fill(at, &mut block)?;
            block.truncate(done);
            (self.block, self.at) = (block, at);
        }
        let start = (at - self.at) as usize;
        let end = (start + count).min(self.block.len());
        Ok(self.block[start..end].to_vec())
    }

    /// Exactly `count` bytes.
    pub fn exactly(&mut self, at: u64, count: usize) -> Result<Vec<u8>> {
        let out = self.up_to(at, count)?;
        if out.len() == count { Ok(out) } else { Err(BadMedia::new("the file is cut off")) }
    }
}

/// Reads numbers with the highest byte first out of a part of a file. Behind the end everything is zero.
pub struct Bytes<'a>(pub &'a [u8]);

impl<'a> Bytes<'a> {
    pub fn take(&mut self, count: usize) -> &'a [u8] {
        let (first, rest) = self.0.split_at(count.min(self.0.len()));
        self.0 = rest;
        first
    }

    pub fn number(&mut self, count: usize) -> u64 {
        let bytes = self.take(count);
        let value = bytes.iter().fold(0u64, |n, b| n << 8 | u64::from(*b));
        value << (8 * (count - bytes.len()).min(7))
    }

    pub fn u8(&mut self) -> u8 {
        self.number(1) as u8
    }

    pub fn u16(&mut self) -> u16 {
        self.number(2) as u16
    }

    pub fn u32(&mut self) -> u32 {
        self.number(4) as u32
    }

    pub fn u64(&mut self) -> u64 {
        self.number(8)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_come_from_everywhere() {
        let data: Vec<u8> = (0..200_000u32).map(|n| (n * 7) as u8).collect();
        let mut r = Reader::new(Arc::new(data.clone()));
        for (at, count) in [(0, 10), (31_000, 5000), (5, 100_000), (199_990, 10), (100, 1)] {
            assert_eq!(r.exactly(at, count).unwrap(), data[at as usize..][..count]);
        }
        assert_eq!(r.up_to(199_995, 100).unwrap().len(), 5);
        assert!(r.exactly(199_995, 6).is_err());
        assert!(r.up_to(1 << 40, 6).unwrap().is_empty());
        assert!(r.up_to(0, usize::MAX).is_err());
    }

    #[test]
    fn numbers_end_with_the_data() {
        let mut b = Bytes(&[1, 2, 3]);
        assert_eq!((b.u16(), b.u16(), b.u32(), b.is_empty()), (0x102, 0x300, 0, true));
    }
}
