//! The chunks that resource tables and binary XML consist of.

use crate::le;

pub(crate) const STRING_POOL: u16 = 0x0001;
pub(crate) const TABLE: u16 = 0x0002;
pub(crate) const XML: u16 = 0x0003;
pub(crate) const XML_FIRST_NODE: u16 = 0x0100;
pub(crate) const XML_LAST_NODE: u16 = 0x017f;
pub(crate) const XML_RESOURCE_MAP: u16 = 0x0180;
pub(crate) const PACKAGE: u16 = 0x0200;
pub(crate) const TYPE: u16 = 0x0201;
pub(crate) const TYPE_SPEC: u16 = 0x0202;
pub(crate) const LIBRARY: u16 = 0x0203;
pub(crate) const STAGED_ALIAS: u16 = 0x0206;

/// Position of a chunk in the data that it was read from.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Chunk {
    pub kind: u16,
    pub at: usize,
    pub header_len: usize,
    pub len: usize,
}

impl Chunk {
    /// Reads the header at `at`. The chunk must end before `end`.
    pub fn read(data: &[u8], at: usize, end: usize) -> Option<Self> {
        let end = end.min(data.len());
        let (kind, header_len, len) = (le::u16(data, at)?, le::u16(data, at + 2)?, le::u32(data, at + 4)?);
        let (header_len, len) = (usize::from(header_len), len as usize);
        let fits = header_len >= 8 && header_len <= len && len % 4 == 0 && at.checked_add(len)? <= end;
        fits.then_some(Self { kind, at, header_len, len })
    }

    pub fn body(&self) -> usize {
        self.at + self.header_len
    }

    pub fn end(&self) -> usize {
        self.at + self.len
    }

    /// The chunks inside of this one. Ends at the first one that is damaged, and then `complete` is false.
    pub fn children<'a>(&self, data: &'a [u8]) -> Children<'a> {
        Children { data, at: self.body(), end: self.end(), complete: true }
    }
}

pub(crate) struct Children<'a> {
    data: &'a [u8],
    at: usize,
    end: usize,
    pub complete: bool,
}

impl Iterator for Children<'_> {
    type Item = Chunk;

    fn next(&mut self) -> Option<Chunk> {
        if self.at >= self.end {
            return None;
        }
        match Chunk::read(self.data, self.at, self.end) {
            Some(chunk) => {
                self.at = chunk.end();
                Some(chunk)
            }
            None => {
                self.complete = false;
                self.at = self.end;
                None
            }
        }
    }
}
